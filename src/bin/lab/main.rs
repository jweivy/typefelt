//! Developer tool. Builds the sound packs, renders audio to WAV and prints measurements.
//! Never listens to the keyboard and never plays sound.

use std::path::Path;
use std::sync::Arc;
use typefelt::mixer::{self, Hit, Mixer};
use typefelt::pack::{self, Pack, Sound, Span};
use typefelt::voicing::{Shaper, Voicing};
use typefelt::{decode, keys, mechvibes, slicer};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);
    let path = |i: usize| Path::new(arg(i).unwrap_or_default());
    let done = match arg(0) {
        Some("packs") => packs(path(1), path(2)),
        Some("render") => render(path(1), path(2), arg(3).and_then(|v| v.parse().ok()).unwrap_or(1.0)),
        Some("inspect") => args[1..].iter().try_for_each(|p| inspect(Path::new(p))),
        Some("keys") => dump(path(1), path(2)),
        _ => Err("usage: lab packs <Mechvibes soundpacks/keyboard folder> <output folder>
       lab render <folder of .ktpack files> <output folder> [damping, 0 to 1]
       lab inspect <pack folder or .ktpack>...
       lab keys <pack folder or .ktpack> <out.wav>"
            .into()),
    };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn load(path: &Path) -> Result<Pack, String> {
    if path.is_dir() { Pack::from_vec(mechvibes::convert(path)?.bytes) } else { Pack::open(path) }
}

fn samples(p: &Pack, s: Span) -> Vec<f32> {
    p.pcm()[s.start as usize..(s.start + s.len) as usize].iter().map(|&v| v as f32 / 32768.0).collect()
}

fn median(mut v: Vec<f32>) -> f32 {
    v.sort_by(f32::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// One line per pack: how the cuts turned out.
fn inspect(path: &Path) -> Result<(), String> {
    let p = load(path)?;
    let ms = |n: usize| n as f32 * 1000.0 / decode::RATE as f32;
    let (mut len, mut to_peak, mut loud, mut peak, mut rel_len, mut rel_loud) = (vec![], vec![], vec![], vec![], vec![], vec![]);
    for s in 0..p.sounds {
        for l in 0..p.layers {
            let x = samples(&p, p.press(s, l));
            let top = (0..x.len()).max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs())).unwrap_or(0);
            len.push(ms(x.len()));
            to_peak.push(ms(top));
            loud.push(slicer::loudness(&x, p.rate));
            peak.push(slicer::peak(&x));
        }
        let r = samples(&p, p.release(s));
        if !r.is_empty() {
            rel_len.push(ms(r.len()));
            rel_loud.push(slicer::loudness(&r, p.rate));
        }
    }
    let range = |v: &Vec<f32>| {
        let (lo, hi) = v.iter().fold((f32::MAX, 0.0f32), |(a, b), &x| (a.min(x), b.max(x)));
        format!("{:.3} [{:.3} {:.3}]", median(v.clone()), lo, hi)
    };
    println!(
        "{:<34} {:>3} sounds x{}  press ms {}  peak at ms {}  loud {}  peak {}  releases {} ms {} loud {}",
        p.name,
        p.sounds,
        p.layers,
        range(&len),
        range(&to_peak),
        range(&loud),
        range(&peak),
        rel_len.len(),
        range(&rel_len),
        range(&rel_loud)
    );
    Ok(())
}

/// Every key's press and release in key code order, 250 ms apart, for looking at or listening to.
fn dump(path: &Path, out: &Path) -> Result<(), String> {
    let p = load(path)?;
    let mut x = vec![];
    let mut seen = vec![];
    for code in 0..128u8 {
        let Some(s) = p.sound_for(code).filter(|s| !seen.contains(s)) else { continue };
        seen.push(s);
        let spans = (0..p.layers).map(|l| p.press(s, l)).chain([p.release(s)]);
        for span in spans {
            let mut v = samples(&p, span);
            let top = (0..v.len()).max_by(|&a, &b| v[a].abs().total_cmp(&v[b].abs())).unwrap_or(0) as f32 / 48.0;
            println!("{code:>3} at {:>6.2} s  {:>5.1} ms long  peak {:.2} at {top:.1} ms", x.len() as f32 / 48_000.0, v.len() as f32 / 48.0, slicer::peak(&v));
            v.resize(12_000.max(v.len()), 0.0);
            x.extend(v);
        }
    }
    decode::write_wav(out, &[&x], decode::RATE).map_err(|e| e.to_string())
}

/// Recordings that are good enough alone: folder, file name, name in the menu.
const ALONE: [(&str, &str, &str); 2] = [("topre-purple-hybrid-pbt", "topre", "Topre"), ("cherrymx-blue-pbt", "mx-blue", "MX Blue")];

/// Two recordings played as one. Most switches alone sound thin and pitched next to a real keyboard; a second
/// one underneath hides that.
struct Blend {
    folders: [&'static str; 2],
    file: &'static str,
    name: &'static str,
    /// Equalizer for each recording in dB, bands as in `voicing.rs`, on top of the pack's own voicing.
    bands: [[f32; 8]; 2],
    /// Gain of the second recording.
    second: f32,
}

const TOPRE: &str = "topre-purple-hybrid-pbt";
const FLAT: [f32; 8] = [0.0; 8];
const BLENDS: [Blend; 5] = [
    Blend {
        folders: ["cherrymx-black-abs", TOPRE],
        file: "mx-black-topre",
        name: "MX Black + Topre",
        bands: [[2.4, 3.0, 1.7, -3.2, -1.5, -8.0, -11.0, -13.0], FLAT],
        second: 0.518,
    },
    Blend {
        folders: ["cherrymx-brown-pbt", "cherrymx-blue-pbt"],
        file: "mx-brown-mx-blue",
        name: "MX Brown + MX Blue",
        bands: [[1.0, -3.0, 0.0, 0.5, 2.2, -5.0, -8.0, -10.0], FLAT],
        second: 1.0,
    },
    Blend {
        folders: ["cherrymx-red-abs", TOPRE],
        file: "mx-red-topre",
        name: "MX Red + Topre",
        bands: [[2.4, -0.8, 2.8, -1.6, 1.6, -7.4, -11.0, -12.8], FLAT],
        second: 0.981,
    },
    Blend {
        folders: ["eg-crystal-purple", TOPRE],
        file: "crystal-purple-topre",
        name: "Crystal Purple + Topre",
        bands: [[2.2, -0.5, -2.0, -1.1, 3.2, -8.0, -11.0, -13.0], FLAT],
        second: 1.1,
    },
    Blend {
        folders: [TOPRE, "cherrymx-blue-pbt"],
        file: "topre-mx-blue",
        name: "Topre + MX Blue",
        bands: [FLAT, [0.0, 0.0, 0.0, 0.0, 0.0, -6.0, -10.0, -12.0]],
        second: 1.284,
    },
];

const CREDIT: &str = "Keyboard sounds from Mechvibes (https://mechvibes.com), recorded by Hai Nguyen, CC BY 4.0. Trimmed, leveled, some layered.";

/// Keys that keep their own recording. Twelve letters in reach of every other one, plus the odd sizes.
const LETTERS: [u8; 26] = [14, 17, 0, 31, 34, 45, 1, 15, 4, 37, 2, 32, 8, 46, 3, 13, 5, 16, 35, 11, 9, 40, 7, 12, 38, 6];
const OTHERS: [u8; 13] = [49, 36, 51, 48, 57, 56, 60, 59, 55, 53, 123, 126, 21];

/// Which keys to keep. Prefers recordings whose attack is immediate: nothing in them can then sound late.
fn prompt_keys(folder: &Path) -> Result<Vec<u8>, String> {
    let all = Pack::from_vec(mechvibes::convert(folder)?.bytes)?;
    let lag = |code: u8| {
        let x = samples(&all, all.press(all.sound_for(code).unwrap_or(0), 0));
        (0..x.len()).max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs())).unwrap_or(0) / 240
    };
    let mut letters = LETTERS;
    letters.sort_by_key(|&c| lag(c));
    Ok(letters[..12].iter().copied().chain(OTHERS).collect())
}

fn blend(from: &Path, b: &Blend) -> Result<Vec<u8>, String> {
    let keep = prompt_keys(&from.join(b.folders[0]))?;
    let part = |i: usize| Pack::from_vec(mechvibes::convert_keys(&from.join(b.folders[i]), Some(&keep), None)?.bytes);
    let packs = [part(0)?, part(1)?];
    // The app applies the pack's voicing to the mix, so take it out here for the parts that bring their own.
    let own = Voicing::of(b.name).inverse();
    let mix = |code: u8, release: bool| {
        let mut out: Vec<f32> = vec![];
        for (i, p) in packs.iter().enumerate() {
            let s = p.sound_for(code).unwrap_or(0);
            let mut x = samples(p, if release { p.release(s) } else { p.press(s, 0) });
            if x.is_empty() {
                continue;
            }
            if b.bands[i] != FLAT {
                x.resize(x.len() + 480, 0.0);
                for v in [Voicing::new(b.bands[i]), own] {
                    let mut shaper = Shaper::default();
                    shaper.set(v, 1.0, decode::RATE as f32);
                    shaper.run(&mut x, 0);
                }
                let n = x.len();
                x[n - 240..].iter_mut().enumerate().for_each(|(i, v)| *v *= 1.0 - i as f32 / 240.0);
            }
            out.resize(out.len().max(x.len()), 0.0);
            out.iter_mut().zip(x).for_each(|(o, v)| *o += v * [1.0, b.second][i]);
        }
        out
    };
    let mut sounds: Vec<Sound> = keep.iter().map(|&c| Sound { press: vec![mix(c, false)], release: mix(c, true) }).collect();
    // One gain for all: the parts were leveled key by key already.
    let loud = median(sounds.iter().map(|s| slicer::loudness(&s.press[0], decode::RATE)).collect());
    let top = sounds.iter().map(|s| slicer::peak(&s.press[0]).max(slicer::peak(&s.release))).fold(0.0, f32::max);
    let gain = (mechvibes::LOUDNESS / loud).min(mechvibes::CEILING / top);
    sounds.iter_mut().flat_map(|s| s.press.iter_mut().chain([&mut s.release])).flatten().for_each(|v| *v *= gain);
    let mut map = [None; 128];
    for code in 0..128u8 {
        let same = |c: &u8| packs[0].sound_for(*c) == packs[0].sound_for(code);
        map[code as usize] = packs[0].sound_for(code).and_then(|_| keep.iter().position(same)).map(|i| i as u8);
    }
    Ok(pack::write(b.name, CREDIT, decode::RATE, &sounds, &map))
}

fn packs(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let mut total = 0;
    let mut save = |file: &str, bytes: Vec<u8>| {
        let p = Pack::from_vec(bytes.clone())?;
        println!("{:<16} {:>3} sounds, {} layers, {:>7} bytes", p.name, p.sounds, p.layers, bytes.len());
        total += bytes.len();
        std::fs::write(to.join(format!("{file}.ktpack")), bytes).map_err(|e| e.to_string())
    };
    for (folder, file, name) in ALONE {
        let folder = from.join(folder);
        save(file, mechvibes::convert_keys(&folder, Some(&prompt_keys(&folder)?), Some((name, CREDIT)))?.bytes)?;
    }
    for b in &BLENDS {
        save(b.file, blend(from, b)?)?;
    }
    println!("{total} bytes in all");
    Ok(())
}

/// "the quick brown fox..." as key codes.
const PHRASE: &[u8] = &[17, 4, 14, 49, 12, 32, 34, 8, 40, 49, 11, 15, 31, 13, 45, 49, 3, 31, 7, 49, 38, 32, 46, 35, 1, 51, 51, 35, 1, 36];

/// Types a phrase from the softest to the hardest strike and writes what the speakers would get.
fn render(packs: &Path, out: &Path, damping: f32) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut files: Vec<_> =
        std::fs::read_dir(packs).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "ktpack")).collect();
    files.sort();
    println!("{:<16} {:>30} {:>30} {:>12}", "", "peak at strength 0 .5 1", "20 ms level, dBFS", "10 slams");
    for f in files {
        let pack = Arc::new(Pack::open(&f)?);
        let play = |hits: &[(usize, Hit)], frames: usize| {
            let (mut tx, rx) = mixer::channel();
            let mut m = Mixer::new(rx, 48_000.0);
            m.damping = damping;
            m.set_pack(Some(pack.clone()));
            let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
            let mut next = 0;
            for (i, (a, b)) in l.chunks_mut(128).zip(r.chunks_mut(128)).enumerate() {
                while hits.get(next).is_some_and(|h| h.0 < (i + 1) * 128) {
                    tx.send(hits[next].1);
                    next += 1;
                }
                m.render(a, b, 1.0);
            }
            (l, r)
        };
        let press = |i: usize, code: u8, strength: f32, release: bool| Hit::Start {
            id: i as u32,
            sound: pack.sound_for(code).unwrap_or(0),
            release,
            strength,
            pan: keys::key(code).x * 2.0 - 1.0,
            pitch: 1.0,
            level: if release { 1.6 } else { 1.0 },
            colour: 1.0,
            at: 0,
        };
        let (mut peaks, mut levels) = (String::new(), String::new());
        for s in [0.0, 0.5, 1.0] {
            let v: Vec<(f32, f32)> = PHRASE
                .iter()
                .map(|&c| {
                    let (l, _) = play(&[(0, press(0, c, s, false))], 9600);
                    (slicer::peak(&l), slicer::loudness(&l, 48_000))
                })
                .collect();
            peaks += &format!(" {:>8.3}", v.iter().map(|x| x.0).fold(0.0, f32::max));
            levels += &format!(" {:>8.1}", 20.0 * median(v.iter().map(|x| x.1).collect()).log10());
        }
        let slam: Vec<_> = (0..10).map(|i| (0, press(i, PHRASE[i], 1.0, false))).collect();
        let (l, r) = play(&slam, 9600);
        println!("{:<16} {peaks:>30} {levels:>30} {:>12.3}", pack.name, slicer::peak(&l).max(slicer::peak(&r)));

        // The audible version: nine keys a second, getting harder.
        let mut hits = vec![];
        for (i, &c) in PHRASE.iter().enumerate() {
            let s = i as f32 / (PHRASE.len() - 1) as f32;
            hits.push((i * 5300, press(i, c, s, false)));
            hits.push((i * 5300 + 4100, press(i, c, 0.35 + 0.3 * s, true)));
        }
        // Then the same twice as someone would type it, with uneven gaps and strength.
        let mut random = 7u32;
        let mut vary = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 8) as f32 / 8_388_608.0 - 1.0
        };
        let mut at = PHRASE.len() * 5300 + 14_400;
        for (i, &c) in PHRASE.iter().chain(PHRASE).enumerate() {
            let s = 0.52 + 0.13 * vary();
            for (release, wait, strength) in [(false, 0, s), (true, (4100.0 + 900.0 * vary()) as usize, 0.35 + 0.3 * s)] {
                let mut hit = press(100 + i, c, strength, release);
                if let Hit::Start { pitch, level, colour, .. } = &mut hit {
                    (*pitch, *level, *colour) = (1.0 + 0.012 * vary(), *level * (1.0 + 0.08 * vary()), 1.0 + 0.25 * vary());
                }
                hits.push((at + wait, hit));
            }
            at += (6500.0 + 1900.0 * vary()) as usize;
        }
        hits.sort_by_key(|h| h.0);
        let (l, r) = play(&hits, at + 14_400);
        let name = f.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        decode::write_wav(&out.join(format!("{name}.wav")), &[&l, &r], 48_000).map_err(|e| e.to_string())?;
    }
    Ok(())
}
