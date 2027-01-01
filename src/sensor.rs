//! The accelerometer in the laptop's base, read as an ordinary HID device. Needs no permission.
//!
//! The samples can reveal what is being typed (that has been shown in research), so they are treated
//! like the keys themselves: they go to the strike meter and are overwritten within 0.5 s.

use crate::sys::*;
use std::ffi::c_void;

/// 800 samples a second, the fastest the sensor offers. Asking for 1000 makes it deliver in larger
/// batches, which is worse for timing.
pub const INTERVAL_US: i32 = 1250;
pub const RATE_HZ: f32 = 800.0;
/// The kernel keeps this many unread reports and then drops NEW ones, so read well before it fills.
const QUEUE: usize = 340;
/// Bytes in one report: a running number at 0 and the axes at 6, 10 and 14, in 1/65536 g.
const REPORT: usize = 22;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    /// Nanoseconds, same clock as key events.
    pub t: u64,
    pub counter: u32,
    pub g: [f32; 3],
}

pub fn parse(report: &[u8], t: u64) -> Option<Reading> {
    if report.len() < REPORT {
        return None;
    }
    let word = |at: usize| [report[at], report[at + 1], report[at + 2], report[at + 3]];
    let axis = |at: usize| i32::from_le_bytes(word(at)) as f32 / 65536.0;
    Some(Reading { t, counter: u32::from_le_bytes(word(0)), g: [axis(6), axis(10), axis(14)] })
}

struct Inbox {
    clock: Clock,
    readings: Vec<Reading>,
}

extern "C" fn arrived(ctx: *mut c_void, result: i32, _: *mut c_void, _: i32, _: u32, report: *mut u8, len: isize, time: u64) {
    if result != 0 || len <= 0 {
        return;
    }
    // SAFETY: `ctx` is the Inbox owned by the Sensor, which unregisters before freeing it. Callbacks run
    // on the thread that owns the Sensor, inside a run loop call, never while `take` borrows the inbox.
    // `report` points at `len` valid bytes for the duration of the call.
    let (inbox, bytes) = unsafe { (&mut *ctx.cast::<Inbox>(), std::slice::from_raw_parts(report, len as usize)) };
    if inbox.readings.len() < inbox.readings.capacity() {
        inbox.readings.extend(parse(bytes, inbox.clock.ns(time)));
    }
}

pub struct Sensor {
    device: IOHIDDeviceRef,
    driver: IoObject,
    interval: CFStringRef,
    run_loop: CFRunLoopRef,
    mode: CFStringRef,
    inbox: Box<Inbox>,
    _buffer: Box<[u8; 64]>,
    on: bool,
    /// Another app had the sensor running, so its settings are not ours to change.
    shared: bool,
}

/// The accelerometer's node of the given driver class.
fn find(class: &std::ffi::CStr) -> Option<IoObject> {
    let (page, usage) = (cfstr(c"PrimaryUsagePage"), cfstr(c"PrimaryUsage"));
    let mut found = None;
    // SAFETY: the matching dictionary is consumed by the call; every iterated object is released
    // except the one returned.
    unsafe {
        let mut it = 0;
        if IOServiceGetMatchingServices(0, IOServiceMatching(class.as_ptr()), &mut it) == 0 {
            loop {
                let s = IOIteratorNext(it);
                if s == 0 {
                    break;
                }
                // Vendor page 0xFF00, usage 3. The class name keeps out the trackpad's own sensor.
                if found.is_none() && registry_int(s, page) == Some(0xFF00) && registry_int(s, usage) == Some(3) {
                    found = Some(s);
                } else {
                    IOObjectRelease(s);
                }
            }
            IOObjectRelease(it);
        }
        CFRelease(page);
        CFRelease(usage);
    }
    found
}

impl Sensor {
    /// Opens the sensor without starting it. Readings arrive while the current thread's run loop runs
    /// in `mode`. It can only be one: scheduling a device in a second mode takes it out of the first.
    /// The error says why there is no sensor, in words for the menu.
    pub fn open(mode: CFStringRef) -> Result<Sensor, String> {
        let service = find(c"AppleSPUHIDDevice").ok_or("This Mac has no motion sensor")?;
        let Some(driver) = find(c"AppleSPUHIDDriver") else {
            // SAFETY: owned by us, not used again.
            unsafe { IOObjectRelease(service) };
            return Err("This Mac's motion sensor has no driver to start it".into());
        };
        let mut inbox = Box::new(Inbox { clock: Clock::new(), readings: Vec::with_capacity(QUEUE + 60) });
        let mut buffer = Box::new([0u8; 64]);
        // SAFETY: `service` is live. The device keeps its own reference. The buffer and inbox are boxed,
        // so their addresses stay valid until `drop` has unscheduled and closed the device.
        unsafe {
            let device = IOHIDDeviceCreate(std::ptr::null(), service);
            IOObjectRelease(service);
            let code = if device.is_null() { -1 } else { IOHIDDeviceOpen(device, 0) };
            if code != 0 {
                if !device.is_null() {
                    CFRelease(device);
                }
                IOObjectRelease(driver);
                return Err(format!("macOS refused the motion sensor (0x{code:08x})"));
            }
            IOHIDDeviceRegisterInputReportWithTimeStampCallback(device, buffer.as_mut_ptr(), 64, arrived, (&raw mut *inbox).cast());
            let run_loop = CFRunLoopGetCurrent();
            IOHIDDeviceScheduleWithRunLoop(device, run_loop, mode);
            Ok(Sensor { device, driver, interval: cfstr(c"ReportInterval"), run_loop, mode, inbox, _buffer: buffer, on: false, shared: false })
        }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Starts the stream; the first readings come 3 to 10 ms later. Call `take` once before this, after
    /// draining the run loop: recent readings mean that someone else is already using the sensor.
    pub fn start(&mut self, already_streaming: bool) -> bool {
        self.shared = already_streaming;
        self.on = self.shared || set_registry_int(self.driver, self.interval, INTERVAL_US) == 0;
        self.on
    }

    pub fn stop(&mut self) {
        if self.on && !self.shared {
            set_registry_int(self.driver, self.interval, 0);
        }
        self.on = false;
    }

    /// Hands over everything that arrived, oldest first.
    pub fn take(&mut self, mut each: impl FnMut(Reading)) {
        for r in self.inbox.readings.drain(..) {
            each(r);
        }
    }
}

impl Drop for Sensor {
    fn drop(&mut self) {
        self.stop();
        // SAFETY: releases exactly what `open` created, on the same thread, before the buffers go.
        unsafe {
            IOHIDDeviceUnscheduleFromRunLoop(self.device, self.run_loop, self.mode);
            IOHIDDeviceClose(self.device, 0);
            CFRelease(self.device);
            CFRelease(self.interval);
            IOObjectRelease(self.driver);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_report() {
        // At rest on a desk: counter 0x01020304, x 0, y +0.5 g, z -1 g.
        let mut r = [0u8; 22];
        r[..4].copy_from_slice(&0x0102_0304u32.to_le_bytes());
        r[10..14].copy_from_slice(&32768i32.to_le_bytes());
        r[14..18].copy_from_slice(&(-65536i32).to_le_bytes());
        assert_eq!(parse(&r, 9), Some(Reading { t: 9, counter: 0x0102_0304, g: [0.0, 0.5, -1.0] }));
        assert_eq!(parse(&r[..21], 9), None);
        assert_eq!(parse(&[], 9), None);
    }

    /// Needs a MacBook: `cargo test --release real_sensor -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_sensor_streams_and_stops() {
        let mode = cfstr(c"TypefeltTest");
        let mut s = Sensor::open(mode).unwrap();
        let count = |s: &mut Sensor, seconds: f64| {
            let (clock, mut n) = (Clock::new(), 0);
            let end = clock.now() + (seconds * 1e9) as u64;
            while clock.now() < end {
                // SAFETY: the callback only touches the sensor's inbox, which nobody borrows here.
                unsafe { CFRunLoopRunInMode(mode, end.saturating_sub(clock.now()) as f64 * 1e-9, true) };
                s.take(|_| n += 1);
            }
            n
        };
        assert!(s.start(false));
        let on = count(&mut s, 1.0);
        s.stop();
        count(&mut s, 0.1);
        let off = count(&mut s, 0.5);
        println!("{on} readings in 1 s, {off} in 0.5 s after stopping");
        assert!((700..900).contains(&on) && off == 0);
    }
}
