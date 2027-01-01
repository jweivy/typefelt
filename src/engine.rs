//! The input thread: hears keys, reads the sensor, decides what to play.
//!
//! One thread owns the event tap, the accelerometer and the audio output, and sleeps in its run loop
//! until something happens. System callbacks only drop what they got into an inbox; everything else
//! happens in `Engine::turn` after the run loop returns, so nothing here is re-entered.
//!
//! Two run loop modes decide what may wake it. NORMAL: keys and orders from the menu. SETTLING: those
//! and the sensor, for the few hundredths of a second in which a strike is still being measured.

use crate::keys;
use crate::mixer::{self, Hit, Sender};
use crate::output::{Output, Timings};
use crate::pack::Pack;
use crate::sensor::{RATE_HZ, Sensor};
use crate::simulate::Impact;
use crate::strike::{MS, StrikeMeter};
use crate::sys::*;
use crate::tap::{self, Event, Tap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex};

/// Sensor and sound output run until this long after the last key. Running sound costs macOS 3 to 4 % of
/// a core; starting it again delays the next key by some 30 ms. So stop, but not at every pause.
const IDLE_AFTER: u64 = 60_000 * MS;
/// A sound may wait for the sensor until this long after the key event, if the strike cannot be judged
/// yet and the next readings are due by then. Zero: play at once and correct while it rings, because the
/// keycap and case ring long enough for that. See "Timing" in SPEC.md.
const PATIENCE: u64 = 0;
/// Keyboards that repeat keys by themselves do so at least this often.
const LONGEST_REPEAT: u64 = 1_200 * MS;
/// How often to empty the sensor's queue while nobody is typing. It overflows after 420 ms.
const COLLECT_EVERY: u64 = 250 * MS;
/// After sound output failed, wait this long before a key tries again.
const RETRY_AFTER: u64 = 5_000 * MS;

pub enum Order {
    /// Start or stop listening to the keyboard.
    Listen(bool),
    Pack(Arc<Pack>),
    /// Play the pack softly, normally and hard.
    Preview,
    /// For `simulate`: a made-up key, the shake it will cause, start measuring, and hand over the
    /// measurements.
    Key(Event),
    Shake(Impact),
    Measure,
    Measured(std::sync::mpsc::Sender<Option<Timings>>),
    Quit,
}

/// Settings and readings shared with the menu.
#[derive(Default)]
pub struct Shared {
    pub volume: Arc<AtomicU32>,
    pub damping: Arc<AtomicU32>,
    pub sensitivity: AtomicU32,
    pub key_up_sounds: AtomicBool,
    /// Strength of the latest strike, and how many there have been, for the menu's meter.
    pub strength: AtomicU32,
    pub strikes: AtomicU32,
    pub state: Mutex<State>,
}

#[derive(Default, Clone, Debug)]
pub struct State {
    pub listening: bool,
    /// Why there is no motion sensor. `None` while it works.
    pub no_sensor: Option<String>,
    /// Why there is no sound. `None` while it works.
    pub no_sound: Option<String>,
    /// Extra delay of the output device in ms.
    pub device_delay: f32,
}

/// Wakes the input thread, from any thread.
struct Bell {
    source: CFRunLoopSourceRef,
    run_loop: CFRunLoopRef,
    orders: Mutex<Vec<Order>>,
    device_changed: AtomicBool,
}

// SAFETY: signalling a source and waking a run loop are documented as thread-safe; the rest is atomics
// and a mutex.
unsafe impl Send for Bell {}
unsafe impl Sync for Bell {}

impl Bell {
    fn ring(&self) {
        // SAFETY: both objects live as long as the process (see `Handle::spawn`).
        unsafe {
            CFRunLoopSourceSignal(self.source);
            CFRunLoopWakeUp(self.run_loop);
        }
    }
}

extern "C" fn nothing(_: *mut c_void) {}

extern "C" fn device_changed(_: u32, _: u32, _: *const AudioAddress, bell: *mut c_void) -> i32 {
    // SAFETY: `bell` is never freed.
    let bell = unsafe { &*bell.cast::<Bell>() };
    bell.device_changed.store(true, Release);
    bell.ring();
    0
}

struct TapInbox {
    clock: Clock,
    events: Vec<Event>,
}

extern "C" fn key_event(_: *mut c_void, kind: u32, e: CGEventRef, inbox: *mut c_void) -> CGEventRef {
    // SAFETY: the inbox outlives the tap, and callbacks only run inside `CFRunLoopRunInMode` on the
    // engine's thread, where no reference to it is held.
    unsafe {
        let inbox = &mut *inbox.cast::<TapInbox>();
        if inbox.events.len() < inbox.events.capacity() {
            inbox.events.extend(tap::read(kind, e, &inbox.clock));
        }
    }
    e
}

/// Sends orders to the engine from any thread.
#[derive(Clone)]
pub struct Remote {
    pub shared: Arc<Shared>,
    bell: &'static Bell,
}

impl Remote {
    pub fn send(&self, order: Order) {
        self.bell.orders.lock().unwrap().push(order);
        self.bell.ring();
    }
}

/// The menu's end of the engine.
pub struct Handle {
    pub shared: Arc<Shared>,
    bell: &'static Bell,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Handle {
    pub fn spawn(shared: Arc<Shared>) -> Handle {
        let (tx, rx) = std::sync::mpsc::sync_channel::<&'static Bell>(1);
        let theirs = shared.clone();
        let thread = std::thread::Builder::new().name("input".into()).stack_size(256 << 10).spawn(move || {
            make_thread_interactive();
            // SAFETY: creates one source for this thread's run loop. It is leaked on purpose, because
            // Core Audio may call `device_changed` until the process ends.
            let bell: &'static Bell = unsafe {
                let mut context = CFRunLoopSourceContext { version: 0, info: std::ptr::null_mut(), unused: [std::ptr::null(); 7], perform: nothing };
                Box::leak(Box::new(Bell {
                    source: CFRunLoopSourceCreate(std::ptr::null(), 0, &mut context),
                    run_loop: CFRunLoopGetCurrent(),
                    orders: Mutex::new(vec![]),
                    device_changed: AtomicBool::new(false),
                }))
            };
            let _ = tx.send(bell);
            Engine::new(theirs, bell).run();
        });
        let bell = rx.recv().expect("the input thread starts");
        Handle { shared, bell, thread: thread.ok() }
    }

    pub fn send(&self, order: Order) {
        self.remote().send(order);
    }

    pub fn remote(&self) -> Remote {
        Remote { shared: self.shared.clone(), bell: self.bell }
    }

    /// Stops the sensor and the sound, and waits until that has happened.
    pub fn quit(&mut self) {
        if let Some(t) = self.thread.take() {
            self.send(Order::Quit);
            let _ = t.join();
        }
    }
}

/// A key that is down. Nothing else about keys is kept.
#[derive(Clone, Copy)]
struct Held {
    id: u32,
    strength: f32,
    /// When it went down or last repeated.
    t: u64,
}

/// A key whose sound waits for the sensor.
struct Undecided {
    id: u32,
    code: u8,
    sound: u8,
    t: u64,
    strength: f32,
    good: bool,
}

struct Engine {
    shared: Arc<Shared>,
    bell: &'static Bell,
    clock: Clock,
    hits: Sender,
    output: Output,
    sensor: Option<Sensor>,
    meter: StrikeMeter,
    tap: Option<Tap>,
    inbox: Box<TapInbox>,
    pack: Option<Arc<Pack>>,
    down: [Option<Held>; 128],
    undecided: Vec<Undecided>,
    /// Time between two deliveries of the sensor. Usually 10 ms, sometimes 1.25 ms.
    batch: u64,
    next_id: u32,
    last_key: u64,
    last_reading: u64,
    collected: u64,
    retry_sound: u64,
    random: u32,
    normal: CFStringRef,
    settling: CFStringRef,
    /// Measuring made-up keys; the real keyboard stays unheard.
    measuring: bool,
    impacts: Vec<Impact>,
    quit: bool,
}

impl Engine {
    fn new(shared: Arc<Shared>, bell: &'static Bell) -> Self {
        let (tx, rx) = mixer::channel();
        let clock = Clock::new();
        // SAFETY: a constant string from CoreFoundation.
        let normal = unsafe { kCFRunLoopDefaultMode };
        let e = Engine {
            output: Output::new(rx, shared.volume.clone(), shared.damping.clone(), device_changed, (&raw const *bell).cast_mut().cast()),
            shared,
            bell,
            clock,
            hits: tx,
            sensor: None,
            meter: StrikeMeter::new(RATE_HZ),
            tap: None,
            inbox: Box::new(TapInbox { clock, events: Vec::with_capacity(64) }),
            pack: None,
            down: [None; 128],
            undecided: Vec::with_capacity(16),
            batch: 10 * MS,
            next_id: 0,
            last_key: 0,
            last_reading: 0,
            collected: 0,
            retry_sound: 0,
            random: ticks() as u32 | 1,
            normal,
            settling: cfstr(c"TypefeltSettling"),
            measuring: false,
            impacts: vec![],
            quit: false,
        };
        // SAFETY: adds the thread's own source to its own run loop.
        unsafe {
            CFRunLoopAddSource(bell.run_loop, bell.source, e.normal);
            CFRunLoopAddSource(bell.run_loop, bell.source, e.settling);
        }
        e
    }

    fn run(mut self) {
        while !self.quit {
            let (mode, wait) = self.plan(self.clock.now());
            // SAFETY: callbacks run in here touch only their inboxes, never `self`.
            unsafe { CFRunLoopRunInMode(mode, wait, true) };
            self.turn(mode == self.settling);
        }
        self.listen(false);
    }

    /// What may wake the thread next, and when it wants to wake by itself.
    fn plan(&self, now: u64) -> (CFStringRef, f64) {
        let mut wake = u64::MAX;
        let mode = if self.meter.waiting() {
            wake = now + 50 * MS;
            self.settling
        } else {
            self.normal
        };
        if let Some(u) = self.undecided.first() {
            wake = wake.min(self.next_reading()).min(u.t + PATIENCE);
        }
        if self.sensor_on() {
            wake = wake.min(self.collected + COLLECT_EVERY);
        }
        if self.sensor_on() || self.output.is_running() {
            wake = wake.min(self.last_key + IDLE_AFTER);
        }
        (mode, if wake == u64::MAX { 1e10 } else { wake.saturating_sub(now) as f64 * 1e-9 })
    }

    fn turn(&mut self, settling: bool) {
        if self.sensor_on() && self.clock.now() >= self.collected + COLLECT_EVERY {
            self.collect();
        }
        // Collecting, here and in `press`, can bring in more keys and orders. Go on until there are none.
        loop {
            // Keys first: they are the only thing in a hurry.
            let mut i = 0;
            while let Some(&e) = self.inbox.events.get(i) {
                self.event(e);
                i += 1;
            }
            self.inbox.events.clear();
            let orders = std::mem::take(&mut *self.bell.orders.lock().unwrap());
            if orders.is_empty() {
                break;
            }
            for o in orders {
                self.obey(o);
            }
        }
        if self.bell.device_changed.swap(false, AcqRel) {
            let r = self.output.follow_default();
            self.retry_sound = 0;
            self.report_sound(r);
        }

        let now = self.clock.now();
        if self.sensor_on() {
            let before = self.meter.newest();
            self.feed();
            // While settling, every delivery wakes the thread, so this was exactly one.
            if settling && before != 0 && self.meter.newest() > before {
                self.batch = (self.meter.newest() - before).clamp(MS, 20 * MS);
            }
            self.settle(now);
        } else if self.meter.waiting() {
            self.settle(now);
        }
        self.decide(now);
        if now > self.last_key + IDLE_AFTER {
            self.rest();
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Key { code, down: true, t } => self.press(code, t),
            Event::Key { code, down: false, t } => self.release(code, t),
            Event::Caps { t } => {
                self.press(57, t);
                self.down[57] = None;
            }
            Event::TapStopped => {
                if let Some(t) = &self.tap {
                    t.enable();
                }
            }
        }
    }

    fn press(&mut self, code: u8, t: u64) {
        // A key that is already down is repeating (some keyboards do that themselves). If that was long
        // ago its release went unseen, for instance because Tab moved on to a password field.
        if let Some(held) = &mut self.down[code as usize]
            && t < held.t + LONGEST_REPEAT
        {
            held.t = t;
            return;
        }
        if self.unheard() {
            return;
        }
        let Some(sound) = self.pack.as_ref().and_then(|p| p.sound_for(code)) else { return };
        if self.sensor_on() {
            self.collect();
            self.feed();
        }
        self.meter.set_sensitivity(f32::from_bits(self.shared.sensitivity.load(Relaxed)));
        self.next_id = self.next_id.wrapping_add(1);
        let (strength, good) = self.meter.begin(self.next_id, t, keys::key(code).zone());
        self.down[code as usize] = Some(Held { id: self.next_id, strength, t });
        self.last_key = t.max(self.last_key);
        self.undecided.push(Undecided { id: self.next_id, code, sound, t, strength, good });
        self.wake_sensor();
        self.decide(self.clock.now());
    }

    /// With the Mac muted there is nothing to play and so nothing to measure.
    fn unheard(&mut self) -> bool {
        !self.measuring && self.output.muted()
    }

    /// When the sensor should have delivered again.
    fn next_reading(&self) -> u64 {
        self.meter.newest() + self.batch + MS
    }

    /// Plays the waiting sounds for which waiting longer would not help.
    fn decide(&mut self, now: u64) {
        let next = self.next_reading();
        while let Some(u) = self.undecided.first() {
            if !u.good && self.sensor_on() && now < next && next <= u.t + PATIENCE {
                break;
            }
            self.strike(0);
        }
    }

    fn strike(&mut self, waiting: usize) {
        let u = self.undecided.remove(waiting);
        self.play(u.id, u.sound, false, u.strength, keys::key(u.code), u.t);
    }

    fn release(&mut self, code: u8, t: u64) {
        let Some(held) = self.down[code as usize].take() else { return };
        self.last_key = t.max(self.last_key);
        // Up again while the press still waits: keep the order.
        if let Some(i) = self.undecided.iter().position(|u| u.id == held.id) {
            self.strike(i);
        }
        if !self.shared.key_up_sounds.load(Relaxed) || self.unheard() {
            return;
        }
        if let Some(sound) = self.pack.as_ref().and_then(|p| p.sound_for(code)) {
            // The spring sends the key back up, so releases vary less than presses.
            self.play(self.next_id, sound, true, 0.35 + 0.3 * held.strength, keys::key(code), t);
        }
    }

    fn play(&mut self, id: u32, sound: u8, release: bool, strength: f32, key: keys::Key, at: u64) {
        if !self.output.is_running() && self.clock.now() < self.retry_sound {
            return;
        }
        // No two hits are quite alike: 1.2 % in pitch, 0.7 dB in level, 2 dB in the highs.
        let (pitch, colour) = (1.0 + 0.012 * self.vary(), 1.0 + 0.25 * self.vary());
        // The recorded releases are fainter than on a real board, where the key coming up is half the rhythm.
        let level = if release { 1.6 } else { 1.0 } * (1.0 + 0.08 * self.vary());
        // The queue holds clock ticks because that is what the audio thread compares with. Releases never
        // wait, so counting them would flatter the result.
        let at = if self.measuring && !release { self.ticks_of(at) } else { 0 };
        self.hits.send(Hit::Start { id, sound, release, strength, pan: key.x * 2.0 - 1.0, pitch, level, colour, at });
        if !self.output.is_running() {
            let r = self.output.start();
            self.report_sound(r);
        }
    }

    fn ticks_of(&self, ns: u64) -> u64 {
        let (now, t) = (self.clock.now(), ticks());
        // One tick is `ns(1000) / 1000` ns; good to a tick over the few ms this is used for.
        t.saturating_sub(now.saturating_sub(ns) * 1000 / self.clock.ns(1000).max(1))
    }

    /// Between -1 and 1.
    fn vary(&mut self) -> f32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        (self.random >> 8) as f32 / (1 << 23) as f32 - 1.0
    }

    fn report_sound(&mut self, r: Result<(), String>) {
        if r.is_err() {
            self.retry_sound = self.clock.now() + RETRY_AFTER;
        }
        let delay = if self.output.is_running() { Some(self.output.device_delay_ms()) } else { None };
        let mut s = self.shared.state.lock().unwrap();
        s.no_sound = r.err();
        s.device_delay = delay.unwrap_or(s.device_delay);
    }

    fn sensor_on(&self) -> bool {
        self.sensor.as_ref().is_some_and(Sensor::is_on)
    }

    /// Lets the sensor hand over what it has queued, without waiting for more.
    fn collect(&mut self) {
        // 4 means that a source was handled, so there may be more. SAFETY: the callbacks touch only their
        // inboxes, to which no reference is held here.
        while unsafe { CFRunLoopRunInMode(self.settling, 0.0, true) } == 4 {}
        self.collected = self.clock.now();
    }

    fn feed(&mut self) {
        let (meter, impacts, last) = (&mut self.meter, &self.impacts, &mut self.last_reading);
        if let Some(s) = &mut self.sensor {
            s.take(|mut r| {
                *last = r.t;
                r.g[2] += impacts.iter().map(|i| i.at(r.t)).sum::<f32>();
                meter.push(r.t, r.counter, r.g);
            });
        }
    }

    fn settle(&mut self, now: u64) {
        let (hits, shared, undecided, down) = (&mut self.hits, &self.shared, &mut self.undecided, &mut self.down);
        let playing = self.output.is_running();
        self.meter.settle(now, |s| {
            if let Some(u) = undecided.iter_mut().find(|u| u.id == s.id) {
                (u.strength, u.good) = (s.strength, s.good);
            } else if playing {
                hits.send(Hit::Adjust { id: s.id, strength: s.strength });
            }
            if let Some(held) = down.iter_mut().flatten().find(|h| h.id == s.id) {
                held.strength = s.strength;
            }
            if s.last {
                shared.strength.store(s.strength.to_bits(), Relaxed);
                shared.strikes.fetch_add(1, Release);
            }
        });
    }

    fn wake_sensor(&mut self) {
        let now = self.clock.now();
        if self.sensor_on() {
            // Another app was running it and has stopped: take over.
            if now > self.last_reading + 400 * MS && now > self.collected + 400 * MS {
                self.sensor.as_mut().map(|s| s.start(false));
            }
            return;
        }
        if self.sensor.is_none() {
            return;
        }
        // Is it running although we did not start it? A full queue, or fresh readings at a rate other
        // than ours, mean that another app is using it. (At our rate it is our own, left on by a crash.)
        self.collect();
        let (mut n, mut first, mut last) = (0u64, 0, 0);
        if let Some(s) = &mut self.sensor {
            s.take(|r| {
                first = if n == 0 { r.t } else { first };
                last = r.t;
                n += 1;
            });
            let others = n > 1 && (now < last + 50 * MS || n > 300) && (last - first) / (n - 1) > 3 * MS / 2;
            self.meter.stream_reset();
            self.last_reading = now;
            if !s.start(others) {
                self.shared.state.lock().unwrap().no_sensor = Some("macOS did not let the motion sensor start".into());
            }
        }
    }

    /// Nobody is typing: let the sensor, the sound hardware and this thread sleep.
    fn rest(&mut self) {
        self.output.stop();
        if self.sensor_on() {
            self.sensor.as_mut().map(Sensor::stop);
            self.meter.stream_reset();
        }
    }

    fn listen(&mut self, on: bool) {
        self.rest();
        self.tap = None;
        self.down = [None; 128];
        self.undecided.clear();
        if !on {
            self.sensor = None;
        } else {
            let mut no_sensor = None;
            if self.sensor.is_none() {
                match Sensor::open(self.settling) {
                    Ok(s) => self.sensor = Some(s),
                    Err(e) => no_sensor = Some(e),
                }
            }
            self.shared.state.lock().unwrap().no_sensor = no_sensor;
            // Creating a tap without permission would make macOS ask, which is for the menu to do.
            // SAFETY: no preconditions.
            if !self.measuring && unsafe { CGPreflightListenEventAccess() } {
                self.tap = Tap::new(key_event, (&raw mut *self.inbox).cast(), &[self.normal, self.settling]);
            }
        }
        self.shared.state.lock().unwrap().listening = self.tap.is_some();
    }

    fn obey(&mut self, o: Order) {
        match o {
            Order::Listen(on) => self.listen(on),
            Order::Pack(p) => {
                self.output.set_pack(p.clone());
                self.pack = Some(p);
            }
            Order::Preview => self.preview(),
            Order::Key(e) => self.event(e),
            Order::Shake(i) => {
                self.impacts.retain(|old| old.key + 300 * MS > i.key);
                self.impacts.push(i);
            }
            Order::Measure => {
                self.measuring = true;
                self.output.measure(true);
                self.listen(true);
            }
            Order::Measured(to) => {
                let _ = to.send(self.output.measure(false));
            }
            Order::Quit => self.quit = true,
        }
    }

    fn preview(&mut self) {
        let Some(p) = self.pack.clone().filter(|_| !self.unheard()) else { return };
        for (code, strength) in [(38, 0.2), (3, 0.5), (49, 0.85)] {
            let Some(sound) = p.sound_for(code) else { continue };
            let key = keys::key(code);
            self.last_key = self.clock.now();
            self.next_id = self.next_id.wrapping_add(1);
            self.play(self.next_id, sound, false, strength, key, self.last_key);
            std::thread::sleep(std::time::Duration::from_millis(85));
            if self.shared.key_up_sounds.load(Relaxed) {
                self.play(self.next_id, sound, true, 0.35 + 0.3 * strength, key, self.last_key);
            }
            std::thread::sleep(std::time::Duration::from_millis(75));
        }
    }
}
