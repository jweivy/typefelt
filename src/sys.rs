//! The few macOS C functions this app calls, declared by hand from the SDK headers.

#![allow(non_upper_case_globals)]

use std::ffi::{CStr, c_char, c_void};

pub type CFTypeRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFRunLoopRef = *mut c_void;
pub type CFRunLoopSourceRef = *mut c_void;
pub type CFMachPortRef = *mut c_void;
pub type CGEventRef = *mut c_void;
pub type IOHIDDeviceRef = *mut c_void;
pub type IoObject = u32;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFRunLoopDefaultMode: CFStringRef;
    pub fn CFRelease(v: CFTypeRef);
    pub fn CFGetTypeID(v: CFTypeRef) -> usize;
    pub fn CFNumberGetTypeID() -> usize;
    pub fn CFNumberCreate(alloc: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
    pub fn CFNumberGetValue(n: CFTypeRef, kind: isize, out: *mut c_void) -> bool;
    pub fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const c_char, encoding: u32) -> CFStringRef;
    pub fn CFURLCreateFromFileSystemRepresentation(alloc: CFTypeRef, path: *const u8, len: isize, dir: bool) -> CFTypeRef;
    pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    pub fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source: bool) -> i32;
    pub fn CFRunLoopWakeUp(rl: CFRunLoopRef);
    pub fn CFRunLoopSourceCreate(alloc: CFTypeRef, order: isize, context: *mut CFRunLoopSourceContext) -> CFRunLoopSourceRef;
    pub fn CFRunLoopSourceSignal(s: CFRunLoopSourceRef);
    pub fn CFRunLoopAddSource(rl: CFRunLoopRef, s: CFRunLoopSourceRef, mode: CFStringRef);
    pub fn CFMachPortCreateRunLoopSource(alloc: CFTypeRef, port: CFMachPortRef, order: isize) -> CFRunLoopSourceRef;
    pub fn CFMachPortInvalidate(port: CFMachPortRef);
}

#[repr(C)]
pub struct CFRunLoopSourceContext {
    pub version: isize,
    pub info: *mut c_void,
    pub unused: [*const c_void; 7],
    pub perform: extern "C" fn(*mut c_void),
}

/// `CFRunLoopRunInMode` returned because nothing is scheduled in that mode.
pub const kCFRunLoopRunFinished: i32 = 1;

/// A constant CFString. Made once per call site's use and never released.
pub fn cfstr(s: &CStr) -> CFStringRef {
    // SAFETY: valid C string; 0x0800_0100 is UTF-8.
    unsafe { CFStringCreateWithCString(std::ptr::null(), s.as_ptr(), 0x0800_0100) }
}

pub type InputReport = extern "C" fn(ctx: *mut c_void, result: i32, sender: *mut c_void, kind: i32, id: u32, report: *mut u8, len: isize, time: u64);

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    pub fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    pub fn IOServiceGetMatchingServices(port: u32, matching: *mut c_void, out: *mut IoObject) -> i32;
    pub fn IOIteratorNext(it: IoObject) -> IoObject;
    pub fn IOObjectRelease(o: IoObject) -> i32;
    pub fn IORegistryEntryCreateCFProperty(e: IoObject, key: CFStringRef, alloc: CFTypeRef, options: u32) -> CFTypeRef;
    pub fn IORegistryEntrySetCFProperty(e: IoObject, key: CFStringRef, value: CFTypeRef) -> i32;
    pub fn IOHIDDeviceCreate(alloc: CFTypeRef, service: IoObject) -> IOHIDDeviceRef;
    pub fn IOHIDDeviceOpen(d: IOHIDDeviceRef, options: u32) -> i32;
    pub fn IOHIDDeviceClose(d: IOHIDDeviceRef, options: u32) -> i32;
    pub fn IOHIDDeviceRegisterInputReportWithTimeStampCallback(d: IOHIDDeviceRef, buf: *mut u8, len: isize, cb: InputReport, ctx: *mut c_void);
    pub fn IOHIDDeviceScheduleWithRunLoop(d: IOHIDDeviceRef, rl: CFRunLoopRef, mode: CFStringRef);
    pub fn IOHIDDeviceUnscheduleFromRunLoop(d: IOHIDDeviceRef, rl: CFRunLoopRef, mode: CFStringRef);
}

pub type TapCallback = extern "C" fn(proxy: *mut c_void, kind: u32, event: CGEventRef, info: *mut c_void) -> CGEventRef;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    pub fn CGEventTapCreate(tap: u32, place: u32, options: u32, events: u64, cb: TapCallback, info: *mut c_void) -> CFMachPortRef;
    pub fn CGEventTapEnable(tap: CFMachPortRef, on: bool);
    pub fn CGEventGetIntegerValueField(e: CGEventRef, field: u32) -> i64;
    pub fn CGEventGetFlags(e: CGEventRef) -> u64;
    pub fn CGEventGetTimestamp(e: CGEventRef) -> u64;
    pub fn CGPreflightListenEventAccess() -> bool;
    pub fn CGRequestListenEventAccess() -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    pub fn IsSecureEventInputEnabled() -> u8;
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AudioAddress {
    pub selector: u32,
    pub scope: u32,
    pub element: u32,
}

#[repr(C)]
pub struct AudioTimeStamp {
    pub sample_time: f64,
    pub host_time: u64,
    pub rate_scalar: f64,
    pub word_clock: u64,
    pub smpte: [u8; 24],
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct AudioBuffer {
    pub channels: u32,
    pub bytes: u32,
    pub data: *mut f32,
}

#[repr(C)]
pub struct AudioBufferList {
    pub count: u32,
    pub buffers: [AudioBuffer; 1],
}

pub type IoProc = extern "C" fn(device: u32, now: *const AudioTimeStamp, input: *const c_void, input_time: *const AudioTimeStamp, out: *mut AudioBufferList, out_time: *const AudioTimeStamp, ctx: *mut c_void) -> i32;
pub type AudioListener = extern "C" fn(object: u32, count: u32, addresses: *const AudioAddress, ctx: *mut c_void) -> i32;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    pub fn AudioObjectGetPropertyData(o: u32, a: *const AudioAddress, qs: u32, q: *const c_void, size: *mut u32, out: *mut c_void) -> i32;
    pub fn AudioObjectGetPropertyDataSize(o: u32, a: *const AudioAddress, qs: u32, q: *const c_void, size: *mut u32) -> i32;
    pub fn AudioObjectSetPropertyData(o: u32, a: *const AudioAddress, qs: u32, q: *const c_void, size: u32, data: *const c_void) -> i32;
    pub fn AudioObjectAddPropertyListener(o: u32, a: *const AudioAddress, l: AudioListener, ctx: *mut c_void) -> i32;
    pub fn AudioObjectRemovePropertyListener(o: u32, a: *const AudioAddress, l: AudioListener, ctx: *mut c_void) -> i32;
    pub fn AudioDeviceCreateIOProcID(d: u32, p: IoProc, ctx: *mut c_void, out: *mut *mut c_void) -> i32;
    pub fn AudioDeviceDestroyIOProcID(d: u32, id: *mut c_void) -> i32;
    pub fn AudioDeviceStart(d: u32, id: *mut c_void) -> i32;
    pub fn AudioDeviceStop(d: u32, id: *mut c_void) -> i32;
}

/// AudioStreamBasicDescription.
#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
pub struct StreamFormat {
    pub rate: f64,
    pub format: u32,
    pub flags: u32,
    pub bytes_per_packet: u32,
    pub frames_per_packet: u32,
    pub bytes_per_frame: u32,
    pub channels: u32,
    pub bits: u32,
    pub reserved: u32,
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    pub fn ExtAudioFileOpenURL(url: CFTypeRef, out: *mut *mut c_void) -> i32;
    pub fn ExtAudioFileDispose(f: *mut c_void) -> i32;
    pub fn ExtAudioFileGetProperty(f: *mut c_void, id: u32, size: *mut u32, out: *mut c_void) -> i32;
    pub fn ExtAudioFileSetProperty(f: *mut c_void, id: u32, size: u32, data: *const c_void) -> i32;
    pub fn ExtAudioFileRead(f: *mut c_void, frames: *mut u32, out: *mut AudioBufferList) -> i32;
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(out: *mut [u32; 2]) -> i32;
    fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
}

/// Four-character code, as Core Audio writes its constants.
pub const fn four(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

/// Converts between the machine's clock ticks and nanoseconds.
#[derive(Clone, Copy)]
pub struct Clock {
    numer: u64,
    denom: u64,
}

impl Clock {
    pub fn new() -> Self {
        let mut t = [1u32; 2];
        // SAFETY: writes the two numbers of mach_timebase_info_data_t.
        unsafe { mach_timebase_info(&mut t) };
        Clock { numer: t[0].max(1) as u64, denom: t[1].max(1) as u64 }
    }

    pub fn ns(&self, ticks: u64) -> u64 {
        (ticks as u128 * self.numer as u128 / self.denom as u128) as u64
    }

    pub fn now(&self) -> u64 {
        self.ns(ticks())
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

pub fn ticks() -> u64 {
    // SAFETY: no preconditions.
    unsafe { mach_absolute_time() }
}

/// Ask for the scheduling class of a thread the user is waiting on.
pub fn make_thread_interactive() {
    // 0x21 is QOS_CLASS_USER_INTERACTIVE. SAFETY: affects only the calling thread.
    unsafe { pthread_set_qos_class_self_np(0x21, 0) };
}

/// An integer property of an I/O registry entry.
pub fn registry_int(e: IoObject, key: CFStringRef) -> Option<i32> {
    // SAFETY: `e` and `key` are live; the returned value is owned, checked to be a number, and released.
    unsafe {
        let v = IORegistryEntryCreateCFProperty(e, key, std::ptr::null(), 0);
        if v.is_null() {
            return None;
        }
        let mut out = 0i32;
        let ok = CFGetTypeID(v) == CFNumberGetTypeID() && CFNumberGetValue(v, 3, (&raw mut out).cast());
        CFRelease(v);
        ok.then_some(out)
    }
}

/// Sets an integer property of an I/O registry entry. Returns the IOReturn code.
pub fn set_registry_int(e: IoObject, key: CFStringRef, value: i32) -> i32 {
    // SAFETY: 3 is kCFNumberSInt32Type, matching the i32 behind the pointer.
    unsafe {
        let n = CFNumberCreate(std::ptr::null(), 3, (&raw const value).cast());
        let r = IORegistryEntrySetCFProperty(e, key, n);
        CFRelease(n);
        r
    }
}
