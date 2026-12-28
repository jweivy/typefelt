//! Listens for key presses anywhere on the Mac. Listen-only: it can neither change nor block typing.
//! macOS itself withholds keys typed into password fields.

use crate::sys::*;
use std::ffi::c_void;

const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const TAP_TIMED_OUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED: u32 = 0xFFFF_FFFF;

const FIELD_AUTOREPEAT: u32 = 8;
const FIELD_KEYCODE: u32 = 9;
const FIELD_SOURCE_PID: u32 = 41;

/// What the engine learns about an event. The key code is used to pick a sound and then forgotten.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Key {
        code: u8,
        down: bool,
        t: u64,
    },
    /// Caps Lock reports a press but no release.
    Caps {
        t: u64,
    },
    /// macOS switched the tap off; switch it on again.
    TapStopped,
}

/// The flag bit that says whether this particular modifier key is down.
fn modifier_bit(code: u8) -> Option<u64> {
    Some(match code {
        59 => 0x1,
        56 => 0x2,
        60 => 0x4,
        55 => 0x8,
        54 => 0x10,
        58 => 0x20,
        61 => 0x40,
        62 => 0x2000,
        63 => 0x80_0000,
        _ => return None,
    })
}

/// # Safety
/// `e` must be a live event of type `kind`.
pub unsafe fn read(kind: u32, e: CGEventRef, clock: &Clock) -> Option<Event> {
    if matches!(kind, TAP_TIMED_OUT | TAP_DISABLED) {
        return Some(Event::TapStopped);
    }
    if e.is_null() || !matches!(kind, KEY_DOWN | KEY_UP | FLAGS_CHANGED) {
        return None;
    }
    // SAFETY: promised by the caller.
    let (field, flags, stamp) = unsafe { (|f| CGEventGetIntegerValueField(e, f), CGEventGetFlags(e), CGEventGetTimestamp(e)) };
    // Text expanders and dictation apps type too. Only real keys should make a sound.
    if field(FIELD_SOURCE_PID) != 0 {
        return None;
    }
    let code = u8::try_from(field(FIELD_KEYCODE)).ok().filter(|c| *c < 128)?;
    let t = event_time(stamp, clock.now(), clock);
    match kind {
        KEY_DOWN if field(FIELD_AUTOREPEAT) != 0 => None,
        KEY_DOWN | KEY_UP => Some(Event::Key { code, down: kind == KEY_DOWN, t }),
        _ if code == 57 => Some(Event::Caps { t }),
        _ => modifier_bit(code).map(|bit| Event::Key { code, down: flags & bit != 0, t }),
    }
}

/// When the key was hit. Event times are documented as nanoseconds, but have been seen in clock ticks,
/// so take whichever reading is recent and otherwise the present.
fn event_time(stamp: u64, now: u64, clock: &Clock) -> u64 {
    let recent = |t: u64| t <= now && now - t < 250_000_000;
    if recent(stamp) {
        stamp
    } else if recent(clock.ns(stamp)) {
        clock.ns(stamp)
    } else {
        now
    }
}

pub struct Tap {
    port: CFMachPortRef,
    source: CFRunLoopSourceRef,
}

impl Tap {
    /// Fails without Input Monitoring permission. Check that first: this call would make macOS ask.
    pub fn new(callback: TapCallback, info: *mut c_void, modes: &[CFStringRef]) -> Option<Tap> {
        let mask = 1 << KEY_DOWN | 1 << KEY_UP | 1 << FLAGS_CHANGED;
        // SAFETY: `info` must outlive the tap; the engine owns both. Session tap, head, listen-only.
        unsafe {
            let port = CGEventTapCreate(1, 0, 1, mask, callback, info);
            if port.is_null() {
                return None;
            }
            let source = CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
            for &m in modes {
                CFRunLoopAddSource(CFRunLoopGetCurrent(), source, m);
            }
            Some(Tap { port, source })
        }
    }

    pub fn enable(&self) {
        // SAFETY: the port is live.
        unsafe { CGEventTapEnable(self.port, true) };
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: invalidating the port also removes its source from the run loop.
        unsafe {
            CGEventTapEnable(self.port, false);
            CFMachPortInvalidate(self.port);
            CFRelease(self.source);
            CFRelease(self.port);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn CGEventCreateKeyboardEvent(source: *const c_void, code: u16, down: bool) -> CGEventRef;
        fn CGEventSetIntegerValueField(e: CGEventRef, field: u32, v: i64);
        fn CGEventSetFlags(e: CGEventRef, flags: u64);
        fn CGEventSetTimestamp(e: CGEventRef, t: u64);
    }

    /// Builds an event object in memory and reads it back. Nothing is posted to the system.
    fn event(kind: u32, code: u16, flags: u64, fields: &[(u32, i64)], t: u64) -> Option<Event> {
        // SAFETY: the event is created, read and released here.
        unsafe {
            let e = CGEventCreateKeyboardEvent(std::ptr::null(), code, kind == KEY_DOWN);
            CGEventSetFlags(e, flags);
            CGEventSetIntegerValueField(e, FIELD_SOURCE_PID, 0);
            CGEventSetTimestamp(e, t);
            for &(f, v) in fields {
                CGEventSetIntegerValueField(e, f, v);
            }
            let r = read(kind, e, &Clock::new());
            CFRelease(e);
            r
        }
    }

    #[test]
    fn keys_repeats_and_modifiers() {
        let t = Clock::new().now() - 2_000_000;
        assert_eq!(event(KEY_DOWN, 0, 0, &[], t), Some(Event::Key { code: 0, down: true, t }));
        assert_eq!(event(KEY_UP, 49, 0, &[], t), Some(Event::Key { code: 49, down: false, t }));
        assert_eq!(event(KEY_DOWN, 0, 0, &[(FIELD_AUTOREPEAT, 1)], t), None, "held key");
        // Left Shift down with the general and the left-hand bit; then up while right Shift is held.
        assert_eq!(event(FLAGS_CHANGED, 56, 0x2_0002, &[], t), Some(Event::Key { code: 56, down: true, t }));
        assert_eq!(event(FLAGS_CHANGED, 56, 0x2_0004, &[], t), Some(Event::Key { code: 56, down: false, t }));
        assert_eq!(event(FLAGS_CHANGED, 57, 0x1_0000, &[], t), Some(Event::Caps { t }));
        assert_eq!(event(FLAGS_CHANGED, 99, 0, &[], t), None);
    }

    #[test]
    fn typing_by_other_programs_is_ignored() {
        let t = Clock::new().now();
        assert_eq!(event(KEY_DOWN, 9, 0, &[(FIELD_SOURCE_PID, 4242)], t), None);
    }

    #[test]
    fn a_stopped_tap_is_noticed() {
        // SAFETY: these kinds carry no event.
        unsafe {
            assert_eq!(read(TAP_TIMED_OUT, std::ptr::null_mut(), &Clock::new()), Some(Event::TapStopped));
            assert_eq!(read(KEY_DOWN, std::ptr::null_mut(), &Clock::new()), None);
        }
    }

    #[test]
    fn event_times_in_either_unit() {
        let c = Clock::new();
        let now = c.now();
        let near = |a: u64, b: u64| a.abs_diff(b) < 1000;
        assert_eq!(event_time(now - 3_000_000, now, &c), now - 3_000_000);
        let ticks = ticks();
        assert!(near(event_time(ticks, c.ns(ticks), &c), c.ns(ticks)));
        assert_eq!(event_time(0, now, &c), now);
        assert_eq!(event_time(now + 9_000_000_000, now, &c), now, "never in the future");
    }
}
