//! Converts a Mechvibes sound pack folder (config.json plus audio) into a `.ktpack`.
//!
//! Handles the classic format ("defines", numbered keys) and the newer one ("definitions", named keys),
//! with one shared audio file or one file per key. Pack folders come from strangers, so file names may
//! not leave the folder and sizes are capped.

use crate::decode::{self, RATE};
use crate::keys;
use crate::pack::{self, Sound};
use crate::slicer;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSArray, NSData, NSDictionary, NSJSONReadingOptions, NSJSONSerialization, NSNumber, NSString};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// Every pack is brought to this loudness (see `slicer::loudness`) at the hardest strike.
pub const LOUDNESS: f32 = 0.12;
pub const CEILING: f32 = 0.97;

pub struct Imported {
    pub name: String,
    pub bytes: Vec<u8>,
}

enum Json {
    Text(String),
    Number(f64),
    List(Vec<Json>),
    Map(Vec<(String, Json)>),
    Other,
}

impl Json {
    fn parse(bytes: &[u8]) -> Result<Json, String> {
        // Some packs start with a byte order mark.
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let data = NSData::with_bytes(bytes);
        let root = NSJSONSerialization::JSONObjectWithData_options_error(&data, NSJSONReadingOptions(0));
        Ok(Self::from(&*root.map_err(|_| "config.json is not valid JSON")?, 0))
    }

    fn from(o: &AnyObject, depth: u8) -> Json {
        if depth > 8 {
            Json::Other
        } else if let Some(s) = o.downcast_ref::<NSString>() {
            Json::Text(s.to_string())
        } else if let Some(n) = o.downcast_ref::<NSNumber>() {
            Json::Number(n.as_f64())
        } else if let Some(a) = o.downcast_ref::<NSArray>() {
            Json::List(a.iter().map(|v| Self::from(&v, depth + 1)).collect())
        } else if let Some(d) = o.downcast_ref::<NSDictionary>() {
            let (keys, values) = d.to_vecs();
            Json::Map(
                keys.iter()
                    .zip(&values)
                    .map(|(k, v)| (k.downcast_ref::<NSString>().map_or(String::new(), |k| k.to_string()), Self::from(v, depth + 1)))
                    .collect(),
            )
        } else {
            Json::Other
        }
    }

    fn get(&self, names: &[&str]) -> Option<&Json> {
        let Json::Map(m) = self else { return None };
        names.iter().find_map(|n| m.iter().find(|(k, _)| k == n).map(|(_, v)| v))
    }

    fn text(&self) -> Option<&str> {
        if let Json::Text(s) = self { Some(s.trim()).filter(|s| !s.is_empty()) } else { None }
    }

    /// `[a, b]` as numbers.
    fn pair(&self) -> Option<(f64, f64)> {
        match self {
            Json::List(l) => match l[..] {
                [Json::Number(a), Json::Number(b)] if a.is_finite() && b.is_finite() && a >= 0.0 => Some((a, b)),
                _ => None,
            },
            _ => None,
        }
    }
}

/// Part of an audio file. Milliseconds; no range means the whole file.
#[derive(Clone, PartialEq, Debug)]
struct Clip {
    file: String,
    range: Option<(f64, f64)>,
}

/// What a key plays when it goes down and, if the pack has it separately, when it comes up.
#[derive(Clone, PartialEq, Debug)]
struct Plays {
    down: Clip,
    up: Option<Clip>,
}

/// Turns the config into a list of key code and sounds.
fn read_config(c: &Json) -> Result<Vec<(u8, Plays)>, String> {
    let shared = c.get(&["audio_file", "sound"]).and_then(Json::text);
    let shared_up = c.get(&["soundup", "sound_up"]).and_then(Json::text);
    let multi = c.get(&["definition_method", "key_define_type"]).and_then(Json::text) == Some("multi");
    let Some(Json::Map(defs)) = c.get(&["definitions", "defs", "defines"]) else {
        return Err("config.json lists no key sounds".into());
    };
    let named = c.get(&["definitions", "defs"]).is_some();
    let clip = |v: &Json, whole: Option<&str>| -> Option<Clip> {
        if let Some(name) = v.text() {
            return Some(Clip { file: name.into(), range: None });
        }
        // Classic packs give a start and a length.
        let (start, len) = v.pair()?;
        (len > 0.0).then_some(Clip { file: whole?.into(), range: Some((start, start + len)) })
    };
    let newer = |v: &Json| -> Option<Plays> {
        let own = v.get(&["audio_file"]).and_then(Json::text).or(shared)?;
        let whole = Plays { down: Clip { file: own.into(), range: None }, up: None };
        let Some(Json::List(times)) = v.get(&["timing"]) else {
            return multi.then_some(whole);
        };
        let part = |r| Clip { file: own.into(), range: Some(r) };
        match times.iter().map(Json::pair).collect::<Option<Vec<_>>>()?[..] {
            [] => multi.then_some(whole),
            [a] if a.1 > a.0 => Some(Plays { down: part(a), up: None }),
            // Touching halves are one recording cut in the middle; the slicer finds the real release.
            [a, b] if (b.0 - a.1).abs() < 1.0 && b.1 > a.0 => Some(Plays { down: part((a.0, b.1)), up: None }),
            [a, b] if a.1 > a.0 && b.1 > b.0 => Some(Plays { down: part(a), up: Some(part(b)) }),
            _ => None,
        }
    };

    let mut keys: Vec<(u8, Plays)> = vec![];
    for (key, v) in defs {
        let Some(code) = keys::from_mechvibes(key) else { continue };
        let plays = if named { newer(v) } else { clip(v, shared).map(|down| Plays { down, up: None }) };
        if let Some(p) = plays.filter(|_| !keys.iter().any(|(c, _)| *c == code)) {
            keys.push((code, p));
        }
    }
    // Per-key files may leave the ordinary keys to a common sound, often several: "R{0-4}.mp3".
    if multi && !named {
        let variants = shared.map(expand).unwrap_or_default();
        if !variants.is_empty() {
            for code in 0..127u8 {
                if keys::is_real(code) && !keys.iter().any(|(c, _)| *c == code) {
                    let down = Clip { file: variants[code as usize % variants.len()].clone(), range: None };
                    keys.push((code, Plays { down, up: None }));
                }
            }
        }
    }
    // Separate key-up sounds: "30-up" beside "30", or one for every key.
    for (code, p) in &mut keys {
        let own = defs.iter().find(|(k, _)| k.strip_suffix("-up").and_then(keys::from_mechvibes) == Some(*code));
        let own = own.and_then(|(_, v)| clip(v, shared_up.or(shared)));
        if let Some(up) = own.or_else(|| Some(Clip { file: expand(shared_up?).first()?.clone(), range: None })) {
            p.up = Some(up);
        }
    }
    if keys.is_empty() { Err("config.json lists no key sounds this app knows".into()) } else { Ok(keys) }
}

/// "a{0-2}.mp3" becomes a0.mp3, a1.mp3, a2.mp3.
fn expand(name: &str) -> Vec<String> {
    let range = || {
        let (head, rest) = name.split_once('{')?;
        let (range, tail) = rest.split_once('}')?;
        let (a, b) = range.split_once('-')?;
        let (a, b) = (a.parse::<u8>().ok()?, b.parse::<u8>().ok()?);
        Some((a..=b.min(a.saturating_add(31))).map(|i| format!("{head}{i}{tail}")).collect())
    };
    range().unwrap_or_else(|| vec![name.into()])
}

/// Resolves a file name from the config, refusing anything outside the pack's folder.
fn inside(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let bad = || format!("{name}: file is missing or outside the pack's folder");
    let rel = Path::new(name);
    if !rel.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(bad());
    }
    let (root, path) = (folder.canonicalize().map_err(|_| bad())?, folder.join(rel).canonicalize().map_err(|_| bad())?);
    if path.starts_with(&root) && path.is_file() { Ok(path) } else { Err(bad()) }
}

pub fn convert(folder: &Path) -> Result<Imported, String> {
    convert_keys(folder, None, None)
}

/// As `convert`, but can keep only the recordings of some keys (the others borrow the nearest one) and
/// can replace the name and credit.
pub fn convert_keys(folder: &Path, only: Option<&[u8]>, label: Option<(&str, &str)>) -> Result<Imported, String> {
    let config = folder.join("config.json");
    let size = std::fs::metadata(&config).map_err(|_| "This folder has no config.json, so it is not a Mechvibes pack.")?.len();
    if size > 4 << 20 {
        return Err("config.json is too large".into());
    }
    let json = Json::parse(&std::fs::read(&config).map_err(|e| e.to_string())?)?;
    let folder_name = folder.file_name().map_or("Imported pack".into(), |n| n.to_string_lossy().into_owned());
    let name = json.get(&["name"]).and_then(Json::text).unwrap_or(&folder_name).chars().filter(|c| !c.is_control()).take(48).collect::<String>();
    let author = json.get(&["author", "m_author"]).and_then(Json::text);
    let credit = author.map_or(String::new(), |a| format!("By {}", a.chars().filter(|c| !c.is_control()).take(100).collect::<String>()));
    let (name, credit) = label.map_or((name, credit), |(n, c)| (n.into(), c.into()));
    let mut keys = read_config(&json)?;
    if let Some(only) = only {
        keys.retain(|(c, _)| only.contains(c));
    }

    // Decode each file once.
    let mut audio: HashMap<&str, Vec<f32>> = HashMap::new();
    for clip in keys.iter().flat_map(|(_, p)| [Some(&p.down), p.up.as_ref()]).flatten() {
        if !audio.contains_key(clip.file.as_str()) {
            audio.insert(&clip.file, decode::mono(&inside(folder, &clip.file)?)?);
        }
    }
    let samples = |c: &Clip| -> &[f32] {
        let a = &audio[c.file.as_str()];
        let at = |ms: f64| ((ms * RATE as f64 / 1000.0) as usize).min(a.len());
        c.range.map_or(&a[..], |(s, e)| &a[at(s)..at(e).max(at(s))])
    };

    let mut plays: Vec<&Plays> = vec![];
    let mut recorded = vec![];
    let mut map = [None; 128];
    for (code, p) in &keys {
        let i = plays.iter().position(|q| *q == p).unwrap_or_else(|| {
            plays.push(p);
            recorded.push(keystroke(samples(&p.down), p.up.as_ref().map(samples)));
            plays.len() - 1
        });
        if recorded[i].is_some() && i < 128 {
            map[*code as usize] = Some(i as u8);
        }
    }
    let (sounds, map) = finish(recorded, map)?;
    Ok(Imported { bytes: pack::write(&name, &credit, RATE, &sounds, &map), name })
}

/// Cuts one key's audio into its press and release.
pub fn keystroke(down: &[f32], up: Option<&[f32]>) -> Option<Sound> {
    let longest = 2 * RATE as usize - 1;
    let trim = |x: &[f32], r: std::ops::Range<usize>| {
        let mut v = slicer::piece(x, r.start..r.end.min(r.start + longest), RATE);
        slicer::high_pass(&mut v, 40.0, RATE as f32);
        v
    };
    let c = slicer::cut(down, RATE)?;
    let press = trim(down, c.press);
    let release = match up {
        Some(u) => slicer::cut(u, RATE).map(|c| trim(u, c.press)),
        None => c.release.map(|r| trim(down, r)),
    };
    Some(Sound { press: vec![press], release: release.unwrap_or_default() })
}

type Map = [Option<u8>; 128];

/// Drops empty sounds, fills keys the pack left out, and evens out the levels.
pub fn finish(recorded: Vec<Option<Sound>>, mut map: Map) -> Result<(Vec<Sound>, Map), String> {
    let mut new_index = vec![None; recorded.len()];
    let mut sounds: Vec<Sound> = vec![];
    for (i, s) in recorded.into_iter().enumerate() {
        if let Some(s) = s.filter(|_| sounds.len() < 128) {
            new_index[i] = Some(sounds.len() as u8);
            sounds.push(s);
        }
    }
    if sounds.is_empty() {
        return Err("the pack's audio is silent".into());
    }
    for m in &mut map {
        *m = m.and_then(|i| new_index[i as usize]);
    }
    // PC packs have no Fn key and some leave out others: borrow from the nearest relative.
    let known: Vec<(u8, u8)> = map.iter().enumerate().filter_map(|(c, s)| Some((c as u8, (*s)?))).collect();
    for code in (0..128u8).filter(|&c| keys::is_real(c)) {
        if map[code as usize].is_none() {
            let k = keys::key(code);
            let far = |c: u8| {
                let o = keys::key(c);
                (o.x - k.x).abs() + (o.row as f32 - k.row as f32).abs() * 0.1 + if o.group == k.group { 0.0 } else { 2.0 }
            };
            map[code as usize] = known.iter().min_by(|a, b| far(a.0).total_cmp(&far(b.0))).map(|&(_, s)| s);
        }
    }
    // Where a key's own release was too quiet to find, borrow a neighbour's rather than stay silent.
    let have: Vec<usize> = (0..sounds.len()).filter(|&i| !sounds[i].release.is_empty()).collect();
    if have.len() * 2 >= sounds.len() {
        for i in 0..sounds.len() {
            if sounds[i].release.is_empty() {
                let from = have[i % have.len()];
                sounds[i].release = sounds[from].release.clone();
            }
        }
    }
    even_out(&mut sounds);
    Ok((sounds, map))
}

/// One loudness for all packs, and most of the way to one loudness for all keys: how loud a key sounds
/// should come from how hard it was hit, but a space bar may stay heavier than a letter.
fn even_out(sounds: &mut [Sound]) {
    let loud: Vec<f32> = sounds.iter().map(|s| slicer::loudness(&s.press[0], RATE).max(1e-5)).collect();
    let mut sorted = loud.clone();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    for (s, l) in sounds.iter_mut().zip(loud) {
        let mut gain = LOUDNESS / median * (median / l).powf(0.7);
        gain = gain.min(CEILING / slicer::peak(&s.press[0]).max(1e-5));
        s.press[0].iter_mut().for_each(|v| *v *= gain);
        // Releases keep their place under the press, within reason.
        let r = slicer::loudness(&s.release, RATE) * gain;
        let gain = gain * (0.55 * l * gain / r.max(1e-6)).min(1.0);
        let gain = gain.min(CEILING / slicer::peak(&s.release).max(1e-5));
        s.release.iter_mut().for_each(|v| *v *= gain);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::Pack;

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("key-thock-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn config(&self, text: &str) {
            std::fs::write(self.0.join("config.json"), text).unwrap();
        }
        /// `bursts` are (start in ms, level) of decaying 900 Hz tones in a file of `ms`.
        fn audio(&self, name: &str, ms: usize, bursts: &[(f32, f32)]) {
            let x: Vec<f32> = (0..ms * 48)
                .map(|i| {
                    let t = i as f32 / 48.0;
                    bursts.iter().filter(|b| t >= b.0).map(|b| b.1 * (-(t - b.0) / 6.0).exp() * ((t - b.0) * 5.65).sin()).sum()
                })
                .collect();
            decode::write_wav(&self.0.join(name), &[&x], RATE).unwrap();
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn open(d: &Dir) -> Pack {
        Pack::from_vec(convert(&d.0).unwrap().bytes).unwrap()
    }

    #[test]
    fn classic_single_file() {
        let d = Dir::new("v1");
        // Two keystrokes of 200 ms, each with a press 25 ms in and a release at 120 ms.
        d.audio("sound.wav", 400, &[(25.0, 0.6), (120.0, 0.2), (225.0, 0.3), (320.0, 0.1)]);
        d.config(
            r#"{"id":"x","name":"Classic","key_define_type":"single","sound":"sound.wav","defines":{"30":[0,200],"57":[200,200],"99999":[0,200],"31":null}}"#,
        );
        let p = open(&d);
        assert_eq!((p.name.as_str(), p.sounds, p.layers), ("Classic", 2, 1));
        let (a, space) = (p.sound_for(0).unwrap(), p.sound_for(49).unwrap());
        assert_ne!(a, space);
        for s in [a, space] {
            assert!(p.press(s, 0).len > 500 && p.release(s).len > 500, "both halves found");
            // The leading 25 ms are gone: the peak comes within 2 ms.
            let sp = p.press(s, 0);
            let x = &p.pcm()[sp.start as usize..(sp.start + sp.len) as usize];
            let at = (0..x.len()).max_by_key(|&i| x[i].unsigned_abs()).unwrap();
            assert!(at < 150, "peak at frame {at}");
        }
        // Keys the pack does not define still get a sound: S borrows from A, Fn from something.
        assert_eq!(p.sound_for(1), Some(a));
        assert!(p.sound_for(63).is_some() && p.sound_for(126).is_some());
    }

    #[test]
    fn newer_format_with_touching_and_separate_halves() {
        let d = Dir::new("v2");
        d.audio("s.wav", 600, &[(25.0, 0.6), (130.0, 0.2), (300.0, 0.5), (500.0, 0.2)]);
        d.config(
            r#"{"config_version":"2","name":"New","author":"Someone","definition_method":"single","audio_file":"s.wav",
            "definitions":{"KeyA":{"timing":[[0,100],[100,200]]},"Space":{"timing":[[290,400],[490,600]]},"KeyB":{"timing":[[0,1],[2,3],[4,5]]}}}"#,
        );
        let p = open(&d);
        assert_eq!((p.sounds, p.credit.as_str()), (2, "By Someone"));
        for code in [0, 49] {
            let s = p.sound_for(code).unwrap();
            assert!(p.press(s, 0).len > 500 && p.release(s).len > 500);
        }
    }

    #[test]
    fn one_file_per_key_with_variants_and_key_up() {
        let d = Dir::new("multi");
        std::fs::create_dir(d.0.join("press")).unwrap();
        for i in 0..3 {
            d.audio(&format!("press/r{i}.wav"), 80, &[(2.0, 0.3 + 0.1 * i as f32)]);
        }
        d.audio("press/space.wav", 80, &[(2.0, 0.8)]);
        d.audio("up.wav", 60, &[(2.0, 0.2)]);
        d.config("\u{feff}{\"name\":\"Files\",\"key_define_type\":\"multi\",\"sound\":\"press/r{0-2}.wav\",\"soundup\":\"up.wav\",\"defines\":{\"57\":\"press/space.wav\"}}");
        let p = open(&d);
        assert_eq!(p.sounds, 4);
        assert_ne!(p.sound_for(0), p.sound_for(1));
        assert!((0..4).all(|s| p.release(s).len > 500));
    }

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        let d = Dir::new("escape");
        d.audio("ok.wav", 80, &[(2.0, 0.5)]);
        let inner = d.0.join("pack");
        std::fs::create_dir(&inner).unwrap();
        std::os::unix::fs::symlink(d.0.join("ok.wav"), inner.join("link.wav")).unwrap();
        for name in ["../ok.wav", d.0.join("ok.wav").to_str().unwrap(), "link.wav", "none.wav"] {
            std::fs::write(inner.join("config.json"), format!(r#"{{"key_define_type":"multi","defines":{{"30":"{name}"}}}}"#)).unwrap();
            let e = convert(&inner).err().unwrap_or_else(|| panic!("{name} was accepted"));
            assert!(e.contains("outside"), "{e}");
        }
    }

    #[test]
    fn broken_packs_give_a_reason() {
        let d = Dir::new("broken");
        assert!(convert(&d.0).err().unwrap().contains("config.json"));
        for (text, want) in [
            ("{", "valid JSON"),
            ("[]", "no key sounds"),
            (r#"{"defines":{}}"#, "no key sounds"),
            (r#"{"sound":"a.wav","defines":{"30":[5,-1],"31":["a","b"],"32":[1e999,2]}}"#, ""),
            (r#"{"sound":"a.wav","key_define_type":"single","defines":{"30":[0,100]}}"#, "missing"),
        ] {
            d.config(text);
            let e = convert(&d.0).err().unwrap();
            assert!(e.contains(want), "{text}: {e}");
        }
        std::fs::write(d.0.join("a.wav"), b"junk").unwrap();
        assert!(convert(&d.0).err().unwrap().contains("a.wav"));
        d.audio("a.wav", 100, &[]);
        assert!(convert(&d.0).err().unwrap().contains("silent"));
        // A slice beyond the end of the audio.
        d.audio("a.wav", 100, &[(2.0, 0.5)]);
        d.config(r#"{"sound":"a.wav","key_define_type":"single","defines":{"30":[5000,100],"31":[0,100]}}"#);
        assert_eq!(open(&d).sounds, 1);
    }

    #[test]
    fn levels_are_evened_out() {
        let d = Dir::new("levels");
        d.audio("s.wav", 300, &[(5.0, 0.05), (105.0, 0.1), (205.0, 0.8)]);
        d.config(r#"{"sound":"s.wav","key_define_type":"single","defines":{"30":[0,100],"31":[100,100],"57":[200,100]}}"#);
        let p = open(&d);
        let loud = |code| {
            let s = p.press(p.sound_for(code).unwrap(), 0);
            let x: Vec<f32> = p.pcm()[s.start as usize..(s.start + s.len) as usize].iter().map(|&v| v as f32 / 32768.0).collect();
            slicer::loudness(&x, RATE)
        };
        let (a, s, space) = (loud(0), loud(1), loud(49));
        assert!((s - LOUDNESS).abs() < 0.03, "median key at {s}");
        assert!(a < s && s < space && space / a < 3.0, "{a} {s} {space}: 16 times apart before");
    }
}
