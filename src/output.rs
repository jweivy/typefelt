//! Sound output straight through Core Audio's device callback, with no audio unit in between.

use crate::mixer::{Mixer, Receiver};
use crate::pack::Pack;
use crate::sys::*;
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

/// 1.3 ms at 48 kHz. The size is ours alone; other apps keep theirs. Measured on an M6 MacBook Pro: 128
/// adds 2 ms of delay and saves coreaudiod 2 % of a core. Julian asked for tighter timing.
const BUFFER: u32 = 64;
const MOST_FRAMES: usize = 512;

const SYSTEM: u32 = 1;
const fn global(s: &[u8; 4]) -> AudioAddress {
    AudioAddress { selector: four(s), scope: four(b"glob"), element: 0 }
}
const fn output(s: &[u8; 4]) -> AudioAddress {
    AudioAddress { selector: four(s), scope: four(b"outp"), element: 0 }
}
const DEFAULT_DEVICE: AudioAddress = global(b"dOut");
const SERVICE_RESTARTED: AudioAddress = global(b"srst");
const SAMPLE_RATE: AudioAddress = global(b"nsrt");
const MUTE: AudioAddress = output(b"mute");

fn get<T: Copy>(object: u32, a: AudioAddress, zero: T) -> Option<T> {
    let (mut v, mut size) = (zero, size_of::<T>() as u32);
    // SAFETY: at most `size` bytes are written into `v`; T is a plain number or pair of numbers.
    let e = unsafe { AudioObjectGetPropertyData(object, &a, 0, std::ptr::null(), &mut size, (&raw mut v).cast()) };
    (e == 0 && size as usize == size_of::<T>()).then_some(v)
}

fn set(object: u32, a: AudioAddress, v: u32) -> i32 {
    // SAFETY: passes four readable bytes.
    unsafe { AudioObjectSetPropertyData(object, &a, 0, std::ptr::null(), 4, (&raw const v).cast()) }
}

fn is_muted(device: u32) -> bool {
    get(device, MUTE, 0u32) == Some(1)
}

/// Is the current output device muted?
pub fn muted() -> bool {
    get(SYSTEM, DEFAULT_DEVICE, 0u32).is_some_and(is_muted)
}

/// Timings gathered by the audio thread when `--simulate` asks for them.
pub struct Timings {
    pub clock: Clock,
    /// Microseconds from each key press to its first frame reaching the device.
    pub to_device: Vec<u32>,
    /// Nanoseconds spent in each audible callback, and the number of callbacks.
    pub busy: Vec<u32>,
    pub calls: u64,
}

struct Shared {
    /// Held by the callback while it runs and by the control thread while it changes things. The
    /// callback never waits: if it finds the lock taken it leaves that buffer silent.
    lock: AtomicBool,
    mixer: UnsafeCell<Mixer>,
    left: UnsafeCell<[f32; MOST_FRAMES]>,
    right: UnsafeCell<[f32; MOST_FRAMES]>,
    /// The device's preferred left and right channel, counted from 0 across all its streams.
    stereo: UnsafeCell<[u32; 2]>,
    timings: UnsafeCell<Option<Timings>>,
    volume: Arc<AtomicU32>,
    damping: Arc<AtomicU32>,
}

pub struct Output {
    /// Never freed. macOS does not promise that no callback is on its way in after stopping, and there
    /// is only one of these per process.
    shared: &'static Shared,
    device: u32,
    proc_id: *mut c_void,
    running: bool,
    /// The device is muted. Kept up to date by the listener.
    muted: bool,
    listener: (AudioListener, *mut c_void),
}

extern "C" fn callback(
    _: u32,
    _: *const AudioTimeStamp,
    _: *const c_void,
    _: *const AudioTimeStamp,
    out: *mut AudioBufferList,
    when: *const AudioTimeStamp,
    ctx: *mut c_void,
) -> i32 {
    // SAFETY: `ctx` is the Shared, which lives as long as the process. The cells are only touched while
    // holding `lock`. Core Audio provides a valid, zeroed buffer list and timestamp.
    unsafe {
        let s = &*ctx.cast::<Shared>();
        if s.lock.swap(true, Acquire) {
            return 0;
        }
        let began = ticks();
        let (left, right) = (&mut *s.left.get(), &mut *s.right.get());
        let mixer = &mut *s.mixer.get();
        let buffers = std::slice::from_raw_parts_mut((*out).buffers.as_mut_ptr(), (*out).count as usize);
        let frames = buffers.iter().find(|b| b.channels > 0).map_or(0, |b| (b.bytes / 4 / b.channels) as usize);
        let volume = f32::from_bits(s.volume.load(Relaxed));
        mixer.damping = f32::from_bits(s.damping.load(Relaxed)).clamp(0.0, 1.0);
        let (mut done, mut sounding) = (0, false);
        while done < frames {
            let n = (frames - done).min(MOST_FRAMES);
            if mixer.render(&mut left[..n], &mut right[..n], volume) {
                sounding = true;
                write(buffers, done, &left[..n], &right[..n], *s.stereo.get());
            }
            if let Some(t) = &mut *s.timings.get() {
                for &at in &mixer.started[..mixer.started_count] {
                    if at != 0 && t.to_device.len() < t.to_device.capacity() {
                        t.to_device.push((t.clock.ns((*when).host_time.saturating_sub(at)) / 1000) as u32);
                    }
                }
            }
            done += n;
        }
        if let Some(t) = &mut *s.timings.get() {
            t.calls += 1;
            if sounding && t.busy.len() < t.busy.capacity() {
                t.busy.push(t.clock.ns(ticks() - began) as u32);
            }
        }
        s.lock.store(false, Release);
    }
    0
}

/// Copies the two channels to where the device wants them; a single channel gets the average.
///
/// # Safety
/// Each buffer must point at `bytes` writable bytes or be null.
unsafe fn write(buffers: &mut [AudioBuffer], from: usize, left: &[f32], right: &[f32], stereo: [u32; 2]) {
    let total: u32 = buffers.iter().map(|b| b.channels).sum();
    let mut first = 0;
    for b in buffers {
        let range = first..first + b.channels;
        first += b.channels;
        if b.data.is_null() || b.channels == 0 {
            continue;
        }
        // SAFETY: promised by the caller.
        let data = unsafe { std::slice::from_raw_parts_mut(b.data, b.bytes as usize / 4) };
        let mut put = |channel: u32, value: &dyn Fn(usize) -> f32| {
            if range.contains(&channel) {
                let at = (channel - range.start) as usize;
                for (i, frame) in data.chunks_exact_mut(b.channels as usize).skip(from).take(left.len()).enumerate() {
                    frame[at] = value(i);
                }
            }
        };
        if total == 1 {
            put(0, &|i| 0.5 * (left[i] + right[i]));
        } else {
            put(stereo[0], &|i| left[i]);
            put(stereo[1], &|i| right[i]);
        }
    }
}

impl Output {
    /// `changed` is called on another thread when the output device, its sample rate or its muting
    /// changes. Call `follow_default` then.
    pub fn new(hits: Receiver, volume: Arc<AtomicU32>, damping: Arc<AtomicU32>, changed: AudioListener, ctx: *mut c_void) -> Self {
        // Never keep the Mac awake for this.
        set(SYSTEM, global(b"slep"), 1);
        let o = Output {
            shared: Box::leak(Box::new(Shared {
                lock: AtomicBool::new(false),
                mixer: UnsafeCell::new(Mixer::new(hits, 48_000.0)),
                left: UnsafeCell::new([0.0; MOST_FRAMES]),
                right: UnsafeCell::new([0.0; MOST_FRAMES]),
                stereo: UnsafeCell::new([0, 1]),
                timings: UnsafeCell::new(None),
                volume,
                damping,
            })),
            device: 0,
            proc_id: std::ptr::null_mut(),
            running: false,
            muted: false,
            listener: (changed, ctx),
        };
        for a in [DEFAULT_DEVICE, SERVICE_RESTARTED] {
            // SAFETY: removed again in `drop`.
            unsafe { AudioObjectAddPropertyListener(SYSTEM, &a, changed, ctx) };
        }
        o
    }

    /// Runs `f` while the callback is kept out.
    fn with<R>(&mut self, f: impl FnOnce(&Shared) -> R) -> R {
        while self.shared.lock.swap(true, Acquire) {
            std::thread::yield_now();
        }
        let r = f(self.shared);
        self.shared.lock.store(false, Release);
        r
    }

    pub fn set_pack(&mut self, pack: Arc<Pack>) {
        // SAFETY: the lock is held inside `with`.
        let old = self.with(|s| unsafe { (*s.mixer.get()).set_pack(Some(pack)) });
        drop(old);
    }

    /// Would nodamping hear anything? Cheap, because it asks macOS only after a change.
    pub fn muted(&mut self) -> bool {
        if self.device == 0 && self.attach().is_err() {
            return false;
        }
        self.muted
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Starts sound output on the current default device. Takes some tens of milliseconds.
    pub fn start(&mut self) -> Result<(), String> {
        if self.running {
            return Ok(());
        }
        let r = self.try_start();
        self.running = r.is_ok();
        if r.is_err() {
            // Otherwise everything typed until there is an output would burst out at once.
            // SAFETY: the lock is held inside `with`.
            self.with(|s| unsafe { (*s.mixer.get()).discard_queued() });
        }
        r
    }

    fn try_start(&mut self) -> Result<(), String> {
        if self.device == 0 {
            self.attach()?;
        }
        // SAFETY: `proc_id` belongs to `device`.
        let e = unsafe { AudioDeviceStart(self.device, self.proc_id) };
        if e != 0 {
            self.detach();
            return Err(format!("the sound output did not start (error {e})"));
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        if self.running {
            // SAFETY: as in `start`.
            unsafe { AudioDeviceStop(self.device, self.proc_id) };
            self.running = false;
        }
    }

    /// The default device changed: move over, and keep playing if we were and can be heard.
    pub fn follow_default(&mut self) -> Result<(), String> {
        let was_running = self.running;
        self.stop();
        self.detach();
        if was_running && !self.muted() { self.start() } else { Ok(()) }
    }

    fn attach(&mut self) -> Result<(), String> {
        let device = get(SYSTEM, DEFAULT_DEVICE, 0u32).filter(|&d| d != 0).ok_or("there is no sound output")?;
        let rate = get(device, SAMPLE_RATE, 0f64).filter(|r| *r >= 8000.0).unwrap_or(48_000.0);
        let [low, high] = get(device, global(b"fsz#"), [BUFFER as f64; 2]).unwrap_or([BUFFER as f64; 2]);
        // Same duration on a device that runs at a higher rate.
        let frames = (BUFFER as f64 * (rate / 48_000.0).ceil().max(1.0)).clamp(low, high.max(low));
        set(device, global(b"fsiz"), frames as u32);
        let stereo = get(device, output(b"dch2"), [1u32, 2]).unwrap_or([1, 2]).map(|c| c.saturating_sub(1));
        self.with(|s| {
            // SAFETY: the lock is held.
            unsafe {
                (*s.mixer.get()).set_rate(rate as f32);
                *s.stereo.get() = stereo;
            }
        });
        let ctx = std::ptr::from_ref(self.shared).cast_mut().cast();
        let mut id = std::ptr::null_mut();
        // SAFETY: `ctx` is never freed.
        let e = unsafe { AudioDeviceCreateIOProcID(device, callback, ctx, &mut id) };
        if e != 0 {
            return Err(format!("the sound output refused (error {e})"));
        }
        for a in [SAMPLE_RATE, MUTE] {
            // SAFETY: removed in `detach`.
            unsafe { AudioObjectAddPropertyListener(device, &a, self.listener.0, self.listener.1) };
        }
        (self.device, self.proc_id, self.muted) = (device, id, is_muted(device));
        Ok(())
    }

    fn detach(&mut self) {
        if self.device != 0 {
            // SAFETY: undoes `attach`.
            unsafe {
                for a in [SAMPLE_RATE, MUTE] {
                    AudioObjectRemovePropertyListener(self.device, &a, self.listener.0, self.listener.1);
                }
                AudioDeviceDestroyIOProcID(self.device, self.proc_id);
            }
            self.device = 0;
        }
    }

    /// Milliseconds the device itself adds between receiving sound and playing it. Small for built-in
    /// speakers, well over 100 for most Bluetooth headphones.
    pub fn device_delay_ms(&self) -> f32 {
        let frames = |a| get(self.device, a, 0u32).unwrap_or(0);
        let stream = get(self.device, output(b"stm#"), 0u32).map_or(0, |s| get(s, global(b"ltnc"), 0u32).unwrap_or(0));
        let rate = get(self.device, SAMPLE_RATE, 48_000f64).unwrap_or(48_000.0) as f32;
        (frames(output(b"ltnc")) + stream) as f32 * 1000.0 / rate
    }

    pub fn measure(&mut self, on: bool) -> Option<Timings> {
        let fresh = on.then(|| Timings { clock: Clock::new(), to_device: Vec::with_capacity(20_000), busy: Vec::with_capacity(200_000), calls: 0 });
        // SAFETY: the lock is held.
        self.with(|s| unsafe { std::mem::replace(&mut *s.timings.get(), fresh) })
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.stop();
        self.detach();
        for a in [DEFAULT_DEVICE, SERVICE_RESTARTED] {
            // SAFETY: added in `new` with the same arguments.
            unsafe { AudioObjectRemovePropertyListener(SYSTEM, &a, self.listener.0, self.listener.1) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(channels: &[u32], stereo: [u32; 2]) -> Vec<Vec<f32>> {
        let mut store: Vec<Vec<f32>> = channels.iter().map(|&c| vec![0.0; 4 * c as usize]).collect();
        let mut buffers: Vec<AudioBuffer> =
            store.iter_mut().zip(channels).map(|(s, &c)| AudioBuffer { channels: c, bytes: 16 * c, data: s.as_mut_ptr() }).collect();
        // SAFETY: the buffers describe `store`.
        unsafe { write(&mut buffers, 2, &[0.1, 0.2], &[0.5, 0.6], stereo) };
        store
    }

    /// Silent. Uses the current output device: `cargo test --release real_output -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_output_plays_on_after_a_device_change() {
        extern "C" fn nothing(_: u32, _: u32, _: *const AudioAddress, _: *mut c_void) -> i32 {
            0
        }
        let (mut tx, rx) = crate::mixer::channel();
        let mut o = Output::new(rx, Arc::new(AtomicU32::new(0f32.to_bits())), Arc::default(), nothing, std::ptr::null_mut());
        o.set_pack(Arc::new(Pack::from_vec(crate::pack::tests::sample(1)).unwrap()));
        let mut plays = |o: &mut Output, id: u32| {
            o.measure(true);
            tx.send(crate::mixer::Hit::Start { id, sound: 0, release: false, strength: 0.5, pan: 0.0, pitch: 1.0, level: 1.0, colour: 1.0, at: ticks() });
            std::thread::sleep(std::time::Duration::from_millis(120));
            let t = o.measure(false).unwrap();
            println!("{} callbacks, key to device {:?} us", t.calls, t.to_device);
            (t.calls, t.to_device.len())
        };
        o.start().unwrap();
        let before = plays(&mut o, 1);
        o.follow_default().unwrap();
        println!("muted: {}", muted());
        assert_eq!(o.is_running(), !muted());
        o.start().unwrap();
        let after = plays(&mut o, 2);
        o.stop();
        o.follow_default().unwrap();
        assert!(!o.is_running(), "a change must not start a stopped output");
        assert!(before.0 > 20 && after.0 > 20 && before.1 == 1 && after.1 == 1);
        assert_eq!(plays(&mut o, 3), (0, 0));
    }

    #[test]
    fn channels_go_where_the_device_wants_them() {
        // Ordinary stereo; frames 0 and 1 belong to an earlier block.
        assert_eq!(layout(&[2], [0, 1]), [vec![0.0, 0.0, 0.0, 0.0, 0.1, 0.5, 0.2, 0.6]]);
        // One stream per channel.
        assert_eq!(layout(&[1, 1], [0, 1]), [vec![0.0, 0.0, 0.1, 0.2], vec![0.0, 0.0, 0.5, 0.6]]);
        // Four channels with stereo on the last two.
        assert_eq!(layout(&[4], [2, 3])[0][8..], [0.0, 0.0, 0.1, 0.5, 0.0, 0.0, 0.2, 0.6]);
        // Mono gets the average, and a nonsense channel number is ignored.
        assert_eq!(layout(&[1], [0, 1]), [vec![0.0, 0.0, 0.3, 0.4]]);
        assert_eq!(layout(&[2], [0, 9]), [vec![0.0, 0.0, 0.0, 0.0, 0.1, 0.0, 0.2, 0.0]]);
    }
}
