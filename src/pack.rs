//! The `.ktpack` file: an index followed by raw 16-bit mono audio.
//!
//! Packs are memory-mapped. Nothing is decoded at load time, and because the pages belong to the file
//! they do not add to the app's own memory. Files may come from anywhere, so every offset is checked
//! once here and the audio thread can trust them.

use std::ffi::c_void;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;

const MAGIC: &[u8; 4] = b"KTP1";
const NAME: usize = 64;
const CREDIT: usize = 160;
const KEYMAP: usize = 16 + NAME + CREDIT;
const INDEX: usize = KEYMAP + 128;
/// Longest sound accepted, in seconds. Key sounds are around a tenth of that.
const MAX_SECONDS: u32 = 2;
/// Marks a key without a sound.
const SILENT: u8 = 0xFF;

unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    fn mlock(addr: *const c_void, len: usize) -> i32;
}

/// Read-only bytes: a mapped file, or memory (used by tests and the offline renderer).
enum Bytes {
    Mapped { at: *const u8, len: usize },
    Owned(Vec<u64>, usize),
}

// SAFETY: the bytes are never written after construction.
unsafe impl Send for Bytes {}
unsafe impl Sync for Bytes {}

impl Bytes {
    fn get(&self) -> &[u8] {
        match self {
            // SAFETY: `at..at+len` was mapped by `Pack::open` and stays mapped until drop.
            Bytes::Mapped { at, len } => unsafe { std::slice::from_raw_parts(*at, *len) },
            // SAFETY: the vector holds at least `len` initialised bytes.
            Bytes::Owned(v, len) => unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), *len) },
        }
    }
}

impl Drop for Bytes {
    fn drop(&mut self) {
        if let Bytes::Mapped { at, len } = self {
            // SAFETY: undoes the mapping made in `Pack::open`; nothing borrows it any more.
            unsafe { munmap(*at as *mut c_void, *len) };
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Span {
    pub start: u32,
    pub len: u32,
}

pub struct Pack {
    bytes: Bytes,
    pcm_at: usize,
    pub name: String,
    pub credit: String,
    pub rate: u32,
    pub sounds: u8,
    /// Recorded strengths per press, softest first. One means the mixer shapes a single recording.
    pub layers: u8,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b.split(|&c| c == 0).next().unwrap_or(&[])).into_owned()
}

impl Pack {
    pub fn open(path: &Path) -> Result<Pack, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let len = file.metadata().map_err(|e| e.to_string())?.len() as usize;
        if !(INDEX..=64 << 20).contains(&len) {
            return Err("not a Soft Keys pack (wrong size)".into());
        }
        // PROT_READ = 1, MAP_PRIVATE = 2. SAFETY: a plain read-only mapping of an open file.
        let at = unsafe { mmap(std::ptr::null_mut(), len, 1, 2, file.as_raw_fd(), 0) };
        if at as isize == -1 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let pack = Self::check(Bytes::Mapped { at: at.cast(), len })?;
        // Bring the audio in now and keep it there, so the audio thread never waits for the disk.
        // SAFETY: locks the range just mapped. Failure only means a page fault later.
        unsafe { mlock(at, len) };
        Ok(pack)
    }

    /// Just the name, for the menu, without mapping the file.
    pub fn name_of(path: &Path) -> Option<String> {
        let mut head = [0u8; KEYMAP];
        std::io::Read::read_exact(&mut File::open(path).ok()?, &mut head).ok()?;
        Some(text(&head[16..16 + NAME])).filter(|n| &head[..4] == MAGIC && !n.is_empty())
    }

    pub fn from_vec(v: Vec<u8>) -> Result<Pack, String> {
        // Copy into u64s so that the audio is aligned.
        let mut words = vec![0u64; v.len().div_ceil(8)];
        for (i, b) in v.iter().enumerate() {
            words[i / 8] |= (*b as u64) << (8 * (i % 8));
        }
        Self::check(Bytes::Owned(words, v.len()))
    }

    fn check(bytes: Bytes) -> Result<Pack, String> {
        let b = bytes.get();
        if b.len() < INDEX || &b[..4] != MAGIC {
            return Err("not a Soft Keys pack".into());
        }
        let (sounds, layers, rate) = (b[4], b[5], u32_at(b, 8));
        if sounds == 0 || sounds > 128 || !(1..=4).contains(&layers) || !(8_000..=192_000).contains(&rate) {
            return Err("the pack's header is damaged".into());
        }
        let pcm_at = INDEX + sounds as usize * (layers as usize + 1) * 8;
        if b.len() < pcm_at || !(b.len() - pcm_at).is_multiple_of(2) {
            return Err("the pack is cut short".into());
        }
        let frames = (b.len() - pcm_at) as u64 / 2;
        for i in 0..sounds as usize * (layers as usize + 1) {
            let (start, len) = (u32_at(b, INDEX + i * 8), u32_at(b, INDEX + i * 8 + 4));
            if start as u64 + len as u64 > frames || len > rate * MAX_SECONDS {
                return Err("the pack points outside its audio".into());
            }
        }
        if b[KEYMAP..KEYMAP + 128].iter().any(|&s| s != SILENT && s >= sounds) {
            return Err("the pack's key map is damaged".into());
        }
        let name = text(&b[16..16 + NAME]);
        let credit = text(&b[16 + NAME..KEYMAP]);
        Ok(Pack { name, credit, rate, sounds, layers, pcm_at, bytes })
    }

    pub fn sound_for(&self, code: u8) -> Option<u8> {
        let s = *self.bytes.get()[KEYMAP..KEYMAP + 128].get(code as usize).unwrap_or(&SILENT);
        // Media and other unusual keys: borrow Escape's sound.
        let s = if s == SILENT && code >= 128 { self.bytes.get()[KEYMAP + 53] } else { s };
        (s != SILENT).then_some(s)
    }

    fn span(&self, i: usize) -> Span {
        let b = self.bytes.get();
        Span { start: u32_at(b, INDEX + i * 8), len: u32_at(b, INDEX + i * 8 + 4) }
    }

    pub fn press(&self, sound: u8, layer: u8) -> Span {
        let (s, l) = (sound.min(self.sounds - 1) as usize, layer.min(self.layers - 1) as usize);
        self.span(s * (self.layers as usize + 1) + l)
    }

    pub fn release(&self, sound: u8) -> Span {
        let s = sound.min(self.sounds - 1) as usize;
        self.span(s * (self.layers as usize + 1) + self.layers as usize)
    }

    /// All the audio. Spans index into this.
    pub fn pcm(&self) -> &[i16] {
        let b = &self.bytes.get()[self.pcm_at..];
        // SAFETY: the start is page or word aligned plus an even offset (INDEX and the index size are
        // even), the length was checked to be even, and any bit pattern is a valid i16.
        unsafe { std::slice::from_raw_parts(b.as_ptr().cast(), b.len() / 2) }
    }
}

/// One sound while a pack is being built: a press at each strength, and a release (may be empty).
#[derive(Default, Clone)]
pub struct Sound {
    pub press: Vec<Vec<f32>>,
    pub release: Vec<f32>,
}

/// Builds the file. `keymap` gives the sound index for each macOS key code.
pub fn write(name: &str, credit: &str, rate: u32, sounds: &[Sound], keymap: &[Option<u8>; 128]) -> Vec<u8> {
    let layers = sounds.first().map_or(1, |s| s.press.len()).max(1);
    assert!(!sounds.is_empty() && sounds.len() <= 128 && layers <= 4);
    let fixed = |s: &str, n: usize| {
        let mut end = s.len().min(n - 1);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        let mut v = s.as_bytes()[..end].to_vec();
        v.resize(n, 0);
        v
    };
    let mut out = MAGIC.to_vec();
    out.extend([sounds.len() as u8, layers as u8, 0, 0]);
    out.extend(rate.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend(fixed(name, NAME));
    out.extend(fixed(credit, CREDIT));
    out.extend(keymap.iter().map(|k| k.unwrap_or(SILENT)));
    let mut pcm: Vec<i16> = vec![];
    for s in sounds {
        assert_eq!(s.press.len(), layers);
        for part in s.press.iter().chain([&s.release]) {
            out.extend((pcm.len() as u32).to_le_bytes());
            out.extend((part.len() as u32).to_le_bytes());
            pcm.extend(part.iter().map(|v| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16));
        }
    }
    out.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Two sounds with one or more layers of constant level, 100 and 40 frames long.
    pub(crate) fn sample(layers: usize) -> Vec<u8> {
        let sound = |v: f32| Sound { press: (0..layers).map(|l| vec![v * (l + 1) as f32 / layers as f32; 100]).collect(), release: vec![v / 2.0; 40] };
        let mut map = [Some(0u8); 128];
        map[49] = Some(1);
        map[10] = None;
        write("Test pack", "Nobody", 48_000, &[sound(0.5), sound(0.25)], &map)
    }

    #[test]
    fn writes_and_reads_back() {
        let p = Pack::from_vec(sample(3)).unwrap();
        assert_eq!((p.name.as_str(), p.credit.as_str(), p.rate, p.sounds, p.layers), ("Test pack", "Nobody", 48_000, 2, 3));
        assert_eq!((p.sound_for(49), p.sound_for(0), p.sound_for(10), p.sound_for(200)), (Some(1), Some(0), None, Some(0)));
        let s = p.press(1, 2);
        assert_eq!(s.len, 100);
        assert_eq!(p.pcm()[s.start as usize], (0.25f32 * 32767.0).round() as i16);
        assert_eq!(p.release(1).len, 40);
    }

    #[test]
    fn opens_from_disk() {
        let path = std::env::temp_dir().join(format!("key-thock-test-{}.ktpack", std::process::id()));
        std::fs::write(&path, sample(1)).unwrap();
        let p = Pack::open(&path).unwrap();
        assert_eq!(Pack::name_of(&path).as_deref(), Some("Test pack"));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(Pack::name_of(&path), None);
        // Still readable after the file is gone: the mapping keeps it alive.
        assert_eq!(p.pcm().len(), 280);
        assert_eq!(p.press(0, 0), Span { start: 0, len: 100 });
    }

    #[test]
    fn rejects_damaged_files() {
        let good = sample(2);
        assert!(Pack::from_vec(good.clone()).is_ok());
        assert!(Pack::from_vec(vec![]).is_err());
        assert!(Pack::from_vec(good[..200].to_vec()).is_err());
        assert!(Pack::from_vec(good[..good.len() - 100].to_vec()).is_err(), "audio cut off");
        let broken = |at: usize, v: u8| {
            let mut b = good.clone();
            b[at] = v;
            Pack::from_vec(b).is_err()
        };
        assert!(broken(0, b'X'), "magic");
        assert!(broken(4, 0) && broken(4, 200), "sound count");
        assert!(broken(5, 9), "layer count");
        assert!(broken(KEYMAP + 3, 77), "key map");
        assert!(broken(INDEX + 3, 0x7F), "offset");
        assert!(broken(INDEX + 7, 0x7F), "length");
    }

    #[test]
    fn random_bytes_never_crash() {
        let good = sample(2);
        let mut seed = 1u32;
        for _ in 0..4000 {
            let mut b = good.clone();
            for _ in 0..6 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = (seed >> 7) as usize % (INDEX + 48);
                b[at] = (seed >> 24) as u8;
            }
            if let Ok(p) = Pack::from_vec(b) {
                for s in 0..p.sounds {
                    for sp in [p.press(s, 0), p.press(s, 3), p.release(s)] {
                        let _ = &p.pcm()[sp.start as usize..(sp.start + sp.len) as usize];
                    }
                }
            }
        }
    }
}
