//! `--simulate`: made-up keys instead of a keyboard, to measure the app without anyone typing and
//! without permission to listen. Keys come from another thread and wake the engine by message, as the
//! event tap does; only the way from the keyboard through macOS to the tap is missing.

use crate::engine::{Handle, Order};
use crate::output::Timings;
use crate::sys::Clock;
use crate::tap::Event;
use std::time::Duration;

const TYPED: [u8; 12] = [17, 4, 14, 49, 12, 32, 34, 8, 40, 49, 51, 36];

/// Blocks for `seconds`, then prints what it measured.
pub fn run(engine: &Handle, per_second: f32, seconds: f32) {
    let clock = Clock::new();
    engine.send(Order::Measure);
    std::thread::sleep(Duration::from_millis(300));
    let gap = Duration::from_secs_f32(1.0 / per_second.clamp(0.1, 100.0));
    let count = (seconds * per_second) as usize;
    let (cpu, began) = (cpu_seconds(), clock.now());
    for i in 0..count {
        let code = TYPED[i % TYPED.len()];
        // Real fingers are not a metronome; neither may this line up with the audio callback.
        let jitter = 0.8 + 0.4 * ((i * 7919) % 101) as f32 / 101.0;
        engine.send(Order::Key(Event::Key { code, down: true, t: clock.now() }));
        std::thread::sleep(gap.mul_f32(0.6 * jitter));
        engine.send(Order::Key(Event::Key { code, down: false, t: clock.now() }));
        std::thread::sleep(gap.mul_f32(0.4 * jitter));
    }
    let share = 100.0 * (cpu_seconds() - cpu) / ((clock.now() - began) as f64 * 1e-9);
    println!("{count} made-up keys, CPU {share:.2} % of one core");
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
    line("key to device", &mut t.to_device, "ms");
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
