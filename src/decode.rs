//! Reads any audio file macOS can play (WAV, MP3, FLAC, Ogg Vorbis, AIFF, AAC) as mono 48 kHz floats.
//! Only used while importing a pack.

use crate::sys::*;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub const RATE: u32 = 48_000;
/// Longest file accepted. The biggest Mechvibes packs hold about a minute.
const MAX_FRAMES: usize = RATE as usize * 60 * 5;

struct File(*mut std::ffi::c_void);

impl Drop for File {
    fn drop(&mut self) {
        // SAFETY: opened by `mono` and not used again.
        unsafe { ExtAudioFileDispose(self.0) };
    }
}

pub fn mono(path: &Path) -> Result<Vec<f32>, String> {
    let fail = |what: &str, code: i32| format!("{}: {what} (error {code})", path.file_name().unwrap_or_default().to_string_lossy());
    let raw = path.as_os_str().as_bytes();
    // SAFETY: every pointer passed below refers to a live local of the size stated beside it, and the
    // buffer list describes exactly the capacity of `block`.
    unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(std::ptr::null(), raw.as_ptr(), raw.len() as isize, false);
        if url.is_null() {
            return Err(fail("bad path", 0));
        }
        let mut f = std::ptr::null_mut();
        let e = ExtAudioFileOpenURL(url, &mut f);
        CFRelease(url);
        if e != 0 {
            return Err(fail("macOS cannot read this audio file", e));
        }
        let f = File(f);
        let mut from = StreamFormat::default();
        let mut size = size_of::<StreamFormat>() as u32;
        let e = ExtAudioFileGetProperty(f.0, four(b"ffmt"), &mut size, (&raw mut from).cast());
        if e != 0 || from.channels == 0 || from.channels > 8 {
            return Err(fail("unknown audio format", e));
        }
        // Native float, packed, interleaved; keep the channels and average them below.
        let channels = from.channels;
        let to = StreamFormat {
            rate: RATE as f64,
            format: four(b"lpcm"),
            flags: 1 | 8,
            bytes_per_packet: 4 * channels,
            frames_per_packet: 1,
            bytes_per_frame: 4 * channels,
            channels,
            bits: 32,
            reserved: 0,
        };
        let e = ExtAudioFileSetProperty(f.0, four(b"cfmt"), size_of::<StreamFormat>() as u32, (&raw const to).cast());
        if e != 0 {
            return Err(fail("cannot convert this audio format", e));
        }
        let mut out = vec![];
        let mut block = vec![0f32; 4096 * channels as usize];
        loop {
            let mut frames = 4096u32;
            let mut list = AudioBufferList { count: 1, buffers: [AudioBuffer { channels, bytes: 4 * 4096 * channels, data: block.as_mut_ptr() }] };
            let e = ExtAudioFileRead(f.0, &mut frames, &mut list);
            if e != 0 {
                return Err(fail("the audio is damaged", e));
            }
            if frames == 0 {
                return Ok(out);
            }
            out.extend(block[..(frames * channels) as usize].chunks(channels as usize).map(|c| {
                let v = c.iter().sum::<f32>() / channels as f32;
                if v.is_finite() { v } else { 0.0 }
            }));
            if out.len() > MAX_FRAMES {
                return Err(fail("longer than five minutes", 0));
            }
        }
    }
}

/// Writes 16-bit mono or stereo WAV. For the tests and the offline renderer.
pub fn write_wav(path: &Path, channels: &[&[f32]], rate: u32) -> std::io::Result<()> {
    let (n, frames) = (channels.len() as u32, channels[0].len());
    let data = frames as u32 * n * 2;
    let mut b = b"RIFF".to_vec();
    b.extend((36 + data).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend((n as u16).to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * n * 2).to_le_bytes());
    b.extend((n as u16 * 2).to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(data.to_le_bytes());
    for i in 0..frames {
        for c in channels {
            b.extend(((c[i].clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
        }
    }
    std::fs::write(path, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_it_wrote() {
        let path = std::env::temp_dir().join(format!("key-thock-decode-{}.wav", std::process::id()));
        let tone: Vec<f32> = (0..4410).map(|i| 0.5 * (i as f32 * 0.05).sin()).collect();
        let half: Vec<f32> = tone.iter().map(|v| v * 0.5).collect();
        write_wav(&path, &[&tone, &half], 48_000).unwrap();
        let back = mono(&path).unwrap();
        assert_eq!(back.len(), 4410);
        assert!(back.iter().zip(&tone).all(|(a, b)| (a - b * 0.75).abs() < 0.0002), "stereo is averaged");
        // Same samples labelled 24 kHz come out twice as long.
        write_wav(&path, &[&tone], 24_000).unwrap();
        assert!((mono(&path).unwrap().len() as i32 - 8820).abs() < 64);
        std::fs::write(&path, b"this is not audio").unwrap();
        assert!(mono(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(mono(&path).is_err());
    }
}
