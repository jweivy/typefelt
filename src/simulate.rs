//! `--simulate`: made-up keys instead of a keyboard, to measure the app without anyone typing and
//! without permission to listen. Keys come from another thread and wake the engine by message, as the
//! event tap does; only the way from the keyboard through macOS to the tap is missing.

use crate::engine::{Order, Remote};
use crate::output::Timings;
use crate::sys::Clock;
use crate::tap::Event;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

/// What a made-up strike does to the laptop: its base rings, with the timing and pitch published for
/// real strikes. This is added to what the sensor itself reads.
#[derive(Clone, Copy)]
pub struct Impact {
    pub key: u64,
    pub g: f32,
    /// In ms from the key event.
    starts: f32,
    peaks: f32,
    hz: f32,
}

impl Impact {
    /// `vary` holds numbers between -1 and 1 that make this strike a little different from others.
    pub fn new(key: u64, g: f32, vary: [f32; 3]) -> Self {
        Self { key, g, starts: -6.0 + 2.5 * vary[0], peaks: 4.0 + 3.5 * vary[1], hz: 170.0 + 60.0 * vary[2] }
    }

    pub fn at(&self, t: u64) -> f32 {
        let ms = (t as f64 - self.key as f64) as f32 * 1e-6 - self.starts;
        if !(0.0..120.0).contains(&ms) {
            return 0.0;
        }
        let rises = self.peaks - self.starts;
        self.g * (ms / rises).min(1.0) * (-(ms - rises).max(0.0) / 11.0).exp() * (0.001 * std::f32::consts::TAU * self.hz * ms).sin()
    }
}

const TYPED: [u8; 12] = [17, 4, 14, 49, 12, 32, 34, 8, 40, 49, 51, 36];

/// Blocks for `seconds`, then prints what it measured.
pub fn run(engine: &Remote, per_second: f32, seconds: f32) {
    let clock = Clock::new();
    std::thread::sleep(Duration::from_millis(300));
    let gap = Duration::from_secs_f32(1.0 / per_second.clamp(0.01, 100.0));
    let count = (seconds * per_second) as usize;
    let (cpu, began) = (cpu_seconds(), clock.now());
    let (mut random, mut g, mut read) = (1u32, 0.0, vec![]);
    // Between -1 and 1.
    let mut any = || {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (random >> 8) as f32 / 8_388_608.0 - 1.0
    };
    for i in 0..count {
        let code = TYPED[i % TYPED.len()];
        // Real fingers are not a metronome; neither may this line up with the audio callback.
        let jitter = 1.0 + 0.2 * any();
        let strikes = engine.shared.strikes.load(Acquire);
        engine.send(Order::Key(Event::Key { code, down: true, t: clock.now() }));
        std::thread::sleep(gap.mul_f32(0.6 * jitter));
        if g > 0.0 && engine.shared.strikes.load(Acquire) != strikes {
            read.push((g, f32::from_bits(engine.shared.strength.load(Relaxed))));
        }
        engine.send(Order::Key(Event::Key { code, down: false, t: clock.now() }));
        // The next strike shakes the laptop before its key event comes.
        let pause = gap.mul_f32(0.4 * jitter);
        g = 0.06 * 4f32.powf(any());
        engine.send(Order::Shake(Impact::new(clock.now() + pause.as_nanos() as u64, g, [any(), any(), any()])));
        std::thread::sleep(pause);
    }
    let share = 100.0 * (cpu_seconds() - cpu) / ((clock.now() - began) as f64 * 1e-9);
    println!("{count} made-up keys, CPU {share:.2} % of one core");
    read.sort_by(|a, b| a.0.total_cmp(&b.0));
    let quarter = read.len().div_ceil(4).max(1);
    let means: Vec<String> = read.chunks(quarter).map(|c| format!("{:.2}", c.iter().map(|r| r.1).sum::<f32>() / c.len() as f32)).collect();
    println!("measured strength, from the softest quarter of the strikes to the hardest: {} (n = {})", means.join(", "), read.len());
    let (tx, rx) = std::sync::mpsc::channel();
    engine.send(Order::Measured(tx));
    if let Ok(Some(t)) = rx.recv() {
        print(t);
    }
    println!("{:?}", engine.shared.state.lock().unwrap());
}

fn print(mut t: Timings) {
    let line = |name: &str, v: &mut Vec<u32>, unit: &str| {
        v.sort_unstable();
        let at = |q: f32| v.get(((v.len() as f32 - 1.0) * q).round() as usize).map_or(f32::NAN, |&x| x as f32 / 1000.0);
        println!("{name}: median {:.2}, p99 {:.2}, max {:.2} {unit} (n = {})", at(0.5), at(0.99), at(1.0), v.len());
    };
    if t.to_device.is_empty() {
        return println!("no sound was played");
    }
    // The first key also waits for the sound output to start.
    println!("first key after idle to device: {:.1} ms", t.to_device.remove(0) as f32 / 1000.0);
    line("key press to device", &mut t.to_device, "ms");
    line("audible callback", &mut t.busy, "us");
    println!("{} callbacks", t.calls);
}

/// Processor time this process has used so far.
fn cpu_seconds() -> f64 {
    unsafe extern "C" {
        fn getrusage(who: i32, out: *mut [i64; 18]) -> i32;
    }
    let mut r = [0i64; 18];
    // SAFETY: struct rusage is two timevals and 14 longs, 144 bytes on 64-bit macOS.
    unsafe { getrusage(0, &mut r) };
    // tv_usec is 32 bits wide with padding after it.
    let time = |s: i64, us: i64| s as f64 + (us as i32) as f64 * 1e-6;
    time(r[0], r[1]) + time(r[2], r[3])
}
