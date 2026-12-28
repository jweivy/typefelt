//! How hard was that key struck? Works on accelerometer samples from the laptop's base.
//!
//! Pure arithmetic, no I/O. Samples live in a ring of about 80 ms and are overwritten; nothing here
//! outlives them except running averages, which say nothing about which keys were pressed.
//!
//! Timing. The base starts to move a few milliseconds before macOS reports the key and the peak comes
//! a few milliseconds after (published measurements on M5 MacBook Airs: about -6 to -8 ms and +4 ms).
//! The sensor also delivers in batches of up to 10 ms. Waiting for the peak would delay every sound,
//! so `begin` gives an estimate from what has arrived, the sound starts at once, and `settle` corrects
//! its strength while it is still in its first milliseconds.

use crate::keys::ZONES;

pub const MS: u64 = 1_000_000;

/// Look for the strike from this long before the key event...
const BEFORE: u64 = 20 * MS;
/// ...to this long after it.
const AFTER: u64 = 12 * MS;
/// Give up on a strike whose window has not filled by then (the sensor stopped or lost samples).
const GIVE_UP: u64 = 45 * MS;
/// The chassis keeps ringing after a strike; assume it dies away with this time constant.
const RING_DOWN_MS: f32 = 14.0;
/// Strength used until something is known: a little under the middle, because raising a sound that
/// has just started is less noticeable than cutting one that began too loud.
const UNKNOWN: f32 = 0.42;

const RING: usize = 64;
const PENDING: usize = 8;

/// Second-order high-pass filter. Removes gravity, tilt and slow movement, keeps the impact.
#[derive(Clone, Copy, Default)]
struct HighPass {
    b0: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl HighPass {
    fn new(cutoff_hz: f32, rate_hz: f32) -> Self {
        // Butterworth, bilinear transform. b1 = -2 b0, b2 = b0.
        let k = (std::f32::consts::PI * cutoff_hz / rate_hz).tan();
        let norm = 1.0 / (1.0 + std::f32::consts::SQRT_2 * k + k * k);
        Self { b0: norm, a1: 2.0 * (k * k - 1.0) * norm, a2: (1.0 - std::f32::consts::SQRT_2 * k + k * k) * norm, z1: 0.0, z2: 0.0 }
    }

    /// Start from a constant input, so gravity does not look like an impact.
    fn settle_at(&mut self, x: f32) {
        self.z1 = -self.b0 * x;
        self.z2 = self.b0 * x;
    }

    fn step(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = -2.0 * self.b0 * x - self.a1 * y + self.z2;
        self.z2 = self.b0 * x - self.a2 * y;
        y
    }
}

#[derive(Clone, Copy, Default)]
struct Sample {
    t: u64,
    /// Movement in g with gravity removed, RMS over three samples.
    level: f32,
}

#[derive(Clone, Copy)]
struct Pending {
    id: u32,
    t: u64,
    zone: u8,
    before: Option<Peak>,
}

#[derive(Clone, Copy)]
struct Peak {
    t: u64,
    level: f32,
}

/// A corrected strength for a sound that is already playing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settled {
    pub id: u32,
    pub strength: f32,
    /// False when more of this strike is still to come.
    pub last: bool,
}

/// What this typist, on this surface, usually does. In decibels because loudness is.
struct Usual {
    mean: f32,
    spread: f32,
    count: u32,
    zone: [f32; ZONES],
    zone_count: [u16; ZONES],
}

impl Usual {
    const START_MEAN: f32 = -29.0; // about 0.035 g
    const START_SPREAD: f32 = 5.0;

    fn new() -> Self {
        Self { mean: Self::START_MEAN, spread: Self::START_SPREAD, count: 0, zone: [0.0; ZONES], zone_count: [0; ZONES] }
    }

    /// How far `db` is from usual for this part of the keyboard, in spreads.
    fn score(&self, db: f32, zone: u8) -> f32 {
        (db - self.mean - self.zone[zone as usize]) / self.spread
    }

    fn learn(&mut self, db: f32, zone: u8) {
        let z = zone as usize;
        let off = db - self.mean - self.zone[z];
        // Quick at first, then slow enough that a minute of heavy typing still sounds heavy.
        let rate = (1.0 / (self.count as f32 + 5.0)).max(1.0 / 250.0);
        // One wild reading should not drag the average.
        let pull = off.clamp(-3.0 * self.spread, 3.0 * self.spread);
        self.mean = (self.mean + rate * pull).clamp(-52.0, -12.0);
        self.spread = (self.spread + rate * 0.7 * (1.25 * pull.abs() - self.spread)).clamp(3.5, 9.0);
        let zrate = (0.5 / (self.zone_count[z] as f32 + 12.0)).max(1.0 / 400.0);
        self.zone[z] = (self.zone[z] + zrate * pull).clamp(-10.0, 10.0);
        self.count = self.count.saturating_add(1);
        self.zone_count[z] = self.zone_count[z].saturating_add(1);
    }
}

pub struct StrikeMeter {
    filters: [HighPass; 3],
    recent: [f32; 2],
    ring: [Sample; RING],
    head: usize,
    newest: u64,
    counter: Option<u32>,
    noise: f32,
    usual: Usual,
    pending: [Option<Pending>; PENDING],
    last_peak: Option<Peak>,
    last_key: u64,
    contrast: f32,
}

impl StrikeMeter {
    /// `rate_hz` is the sensor's sample rate.
    pub fn new(rate_hz: f32) -> Self {
        Self {
            filters: [HighPass::new(28.0, rate_hz); 3],
            recent: [0.0; 2],
            ring: [Sample::default(); RING],
            head: 0,
            newest: 0,
            counter: None,
            noise: 0.0008,
            usual: Usual::new(),
            pending: [None; PENDING],
            last_peak: None,
            last_key: 0,
            contrast: 1.0,
        }
    }

    /// 0 makes every key equal, 0.5 is natural, 1 exaggerates the difference.
    pub fn set_sensitivity(&mut self, s: f32) {
        self.contrast = 2.0 * s.clamp(0.0, 1.0);
    }

    /// Forget the sample stream (it stopped or skipped). What is usual for the typist is kept.
    pub fn stream_reset(&mut self) {
        self.counter = None;
        self.newest = 0;
        self.ring = [Sample::default(); RING];
        self.last_peak = None;
    }

    /// One accelerometer sample: time in nanoseconds, the sensor's own running number, and g per axis.
    pub fn push(&mut self, t: u64, counter: u32, xyz: [f32; 3]) {
        if !xyz.iter().all(|v| v.is_finite()) {
            return;
        }
        let gap = match self.counter {
            None => true,
            // The counter steps by 1 at 800 Hz and by 2 at 400 Hz.
            Some(c) => counter.wrapping_sub(c) > 8 || t <= self.newest,
        };
        if gap {
            for (f, v) in self.filters.iter_mut().zip(xyz) {
                f.settle_at(v);
            }
            self.recent = [0.0; 2];
        }
        self.counter = Some(counter);
        let mut e = 0.0;
        for (f, v) in self.filters.iter_mut().zip(xyz) {
            let y = f.step(v);
            e += y * y;
        }
        let level = ((e + self.recent[0] + self.recent[1]) / 3.0).sqrt();
        self.recent = [self.recent[1], e];
        self.newest = t;
        self.ring[self.head] = Sample { t, level };
        self.head = (self.head + 1) % RING;
        // Learn the resting noise from 40 ms ago, once it is certain that no key came right after:
        // the laptop moves, and the sample is here, before macOS reports the key.
        let past = self.ring[(self.head + RING - 33) % RING];
        if past.t > self.last_key + 150 * MS {
            self.noise += 0.004 * (past.level.min(4.0 * self.noise) - self.noise);
            self.noise = self.noise.clamp(0.0003, 0.02);
        }
    }

    /// A key went down at `t`. Returns the strength (0 to 1) to start its sound with.
    pub fn begin(&mut self, id: u32, t: u64, zone: usize) -> f32 {
        let p = Pending { id, t, zone: zone.min(ZONES - 1) as u8, before: self.last_peak };
        self.last_key = t;
        if self.contrast == 0.0 {
            return UNKNOWN;
        }
        let strength = self.estimate(&p).0;
        // Keep it for `settle`. If the list is full the oldest has waited longest and gets replaced.
        let slot = match self.pending.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                let oldest = |p: &Option<Pending>| p.map_or(0, |p| p.t);
                (0..PENDING).min_by_key(|&i| oldest(&self.pending[i])).unwrap_or(0)
            }
        };
        self.pending[slot] = Some(p);
        strength
    }

    /// Strikes still waiting for the rest of their window?
    pub fn waiting(&self) -> bool {
        self.pending.iter().any(Option::is_some)
    }

    /// Call after new samples arrived. Reports a better strength for each recent key.
    pub fn settle(&mut self, now: u64, mut report: impl FnMut(Settled)) {
        for i in 0..PENDING {
            let Some(p) = self.pending[i] else { continue };
            let complete = self.newest >= p.t + AFTER;
            let expired = now > p.t + GIVE_UP;
            let (strength, peak) = self.estimate(&p);
            if complete || expired {
                self.pending[i] = None;
                if let Some(peak) = peak {
                    if complete {
                        self.usual.learn(db(peak.level), p.zone);
                    }
                    if self.last_peak.is_none_or(|l| l.t < peak.t) {
                        self.last_peak = Some(peak);
                    }
                }
            }
            report(Settled { id: p.id, strength, last: complete || expired });
        }
    }

    /// Strength from the samples seen so far, and the peak it came from when one stands out.
    fn estimate(&self, p: &Pending) -> (f32, Option<Peak>) {
        let from = p.t.saturating_sub(BEFORE);
        let to = p.t + AFTER;
        let mut best = Peak { t: 0, level: 0.0 };
        for s in &self.ring {
            if s.t < from || s.t > to || s.t == 0 {
                continue;
            }
            // Take away what is left of the previous strike.
            let left = p.before.map_or(0.0, |b| {
                if s.t <= b.t { b.level } else { b.level * (-((s.t - b.t) as f32 / 1e6) / RING_DOWN_MS).exp() }
            });
            let level = (s.level * s.level - left * left).max(0.0).sqrt();
            if level > best.level {
                best = Peak { t: s.t, level };
            }
        }
        // How much of the window has been seen: none 6 ms before the key event, all of it at the end.
        let seen_to = self.newest.min(to) as f64 - p.t as f64;
        let seen = ((seen_to / 1e6 + 6.0) / 14.0).clamp(0.0, 1.0) as f32;
        // Nothing above the noise: an external keyboard, or a touch too light to feel.
        if best.level < 3.0 * self.noise {
            return (UNKNOWN, None);
        }
        let z = self.usual.score(db(best.level), p.zone);
        let measured = 0.5 + 0.5 * (0.6 * self.contrast * z).tanh();
        // More samples can only raise the peak, so a high reading counts at once and a low one only
        // as the window fills.
        let strength = if measured > UNKNOWN { measured } else { UNKNOWN + (measured - UNKNOWN) * seen };
        (strength, Some(best))
    }
}

fn db(g: f32) -> f32 {
    20.0 * g.max(1e-6).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: u64 = 1_245_000; // measured sample spacing at 800 Hz

    /// A made-up laptop: gravity, sensor noise, and impacts that start 6 ms before the key event,
    /// peak about 4 ms after it and ring at 170 Hz.
    struct Desk {
        t: u64,
        n: u32,
        seed: u32,
        hits: Vec<(u64, f32)>,
    }

    impl Desk {
        fn new() -> Self {
            Self { t: 1_000 * MS, n: 1, seed: 7, hits: vec![] }
        }
        fn noise(&mut self) -> f32 {
            self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((self.seed >> 8) as f32 / 8_388_608.0 - 1.0) * 0.001
        }
        fn sample(&mut self) -> (u64, u32, [f32; 3]) {
            self.t += STEP;
            self.n += 1;
            let mut v = 0.0;
            for &(key, g) in &self.hits {
                let ms = (self.t as f64 - key as f64) / 1e6 + 6.0;
                if ms > 0.0 && ms < 120.0 {
                    let rise = (ms / 10.0).min(1.0) as f32;
                    let fall = (-((ms - 10.0).max(0.0)) / 11.0).exp() as f32;
                    v += g * rise * fall * (2.0 * std::f32::consts::PI * 0.17 * ms as f32).sin();
                }
            }
            (self.t, self.n, [0.014 + 0.3 * v + self.noise(), 0.4 * v + self.noise(), -1.005 + v + self.noise()])
        }
        /// Deliver samples in batches of eight, like the real sensor, until `t`.
        fn run(&mut self, m: &mut StrikeMeter, until: u64, out: &mut Vec<Settled>) {
            while self.t < until {
                for _ in 0..8 {
                    let (t, n, xyz) = self.sample();
                    m.push(t, n, xyz);
                }
                m.settle(self.t, |s| out.push(s));
            }
        }
        /// Press a key and return (first estimate, settled strength).
        fn press(&mut self, m: &mut StrikeMeter, id: u32, g: f32, gap_ms: u64, zone: usize) -> (f32, f32) {
            let key = self.t + gap_ms * MS;
            self.hits.push((key, g));
            self.hits.retain(|h| h.0 + 300 * MS > key);
            let mut out = vec![];
            self.run(m, key, &mut out);
            let first = m.begin(id, key, zone);
            self.run(m, key + 25 * MS, &mut out);
            let last = out.iter().rfind(|s| s.id == id).expect("settled");
            assert!(last.last);
            (first, last.strength)
        }
    }

    fn warmed_up(desk: &mut Desk) -> StrikeMeter {
        let mut m = StrikeMeter::new(803.0);
        for i in 0..60 {
            desk.press(&mut m, i, [0.03, 0.05, 0.08][i as usize % 3], 140, 10);
        }
        m
    }

    #[test]
    fn gravity_alone_is_silence() {
        let mut desk = Desk::new();
        let mut m = StrikeMeter::new(803.0);
        desk.run(&mut m, 1_500 * MS, &mut vec![]);
        assert!(m.ring.iter().all(|s| s.level < 0.004), "{:?}", m.ring.iter().map(|s| s.level).fold(0.0, f32::max));
    }

    #[test]
    fn harder_strikes_read_higher() {
        let mut desk = Desk::new();
        let mut m = warmed_up(&mut desk);
        let read: Vec<f32> = [0.012, 0.025, 0.05, 0.10, 0.25].iter().enumerate().map(|(i, &g)| desk.press(&mut m, 100 + i as u32, g, 200, 10).1).collect();
        assert!(read.windows(2).all(|w| w[0] < w[1]), "{read:?}");
        assert!(read[0] < 0.2, "soft tap {read:?}");
        assert!((0.3..0.7).contains(&read[2]), "ordinary strike {read:?}");
        assert!(read[4] > 0.9, "slam {read:?}");
    }

    #[test]
    fn fast_typing_keeps_strikes_apart() {
        // A slam followed 45 ms later by a light tap: the tap must not inherit the slam.
        let mut desk = Desk::new();
        let mut m = warmed_up(&mut desk);
        let slam = desk.press(&mut m, 200, 0.25, 200, 10).1;
        let tap = desk.press(&mut m, 201, 0.02, 20, 10).1;
        let next = desk.press(&mut m, 202, 0.25, 20, 10).1;
        assert!(slam > 0.9 && tap < 0.55 && next > 0.85, "slam {slam} tap {tap} next {next}");
    }

    #[test]
    fn first_estimate_moves_towards_the_final_one() {
        let mut desk = Desk::new();
        let mut m = warmed_up(&mut desk);
        let mut closer = 0;
        for i in 0..40 {
            let g = if i % 2 == 0 { 0.2 } else { 0.015 };
            let (first, last) = desk.press(&mut m, 300 + i, g, 130 + i as u64 * 3, 10);
            closer += ((first - last).abs() <= (UNKNOWN - last).abs() + 1e-3) as u32;
        }
        assert!(closer >= 36, "the first estimate was worse than a blind guess {} times", 40 - closer);
    }

    #[test]
    fn adapts_to_a_softer_surface() {
        // The same typing on a lap can read a third as strong; after a while it should sound the same.
        let mut desk = Desk::new();
        let mut m = warmed_up(&mut desk);
        let before = desk.press(&mut m, 1, 0.05, 200, 10).1;
        let mut after = 0.0;
        for i in 0..400 {
            after = desk.press(&mut m, 1000 + i, [0.010, 0.0167, 0.027][i as usize % 3], 140, 10).1;
        }
        let ordinary = desk.press(&mut m, 2, 0.0167, 200, 10).1;
        assert!((before - ordinary).abs() < 0.2, "{before} vs {ordinary} (last {after})");
    }

    #[test]
    fn learns_that_one_area_reads_lower() {
        let mut desk = Desk::new();
        let mut m = StrikeMeter::new(803.0);
        for i in 0..600 {
            let far = i % 2 == 0;
            desk.press(&mut m, i, if far { 0.02 } else { 0.06 }, 120, if far { 2 } else { 10 });
        }
        let near = desk.press(&mut m, 1, 0.06, 200, 10).1;
        let far = desk.press(&mut m, 2, 0.02, 200, 2).1;
        assert!((near - far).abs() < 0.2, "near {near} far {far}");
    }

    #[test]
    fn steady_typing_does_not_raise_the_noise_estimate() {
        let mut desk = Desk::new();
        let mut m = StrikeMeter::new(803.0);
        for gap in [100, 140, 180, 260, 400] {
            for i in 0..80 {
                desk.press(&mut m, i, 0.08, gap, 10);
            }
            assert!(m.noise < 0.002, "noise {} at a gap of {gap} ms", m.noise);
        }
    }

    #[test]
    fn external_keyboard_gets_a_steady_strength() {
        // Keys arrive but the laptop never moves.
        let mut desk = Desk::new();
        let mut m = StrikeMeter::new(803.0);
        for i in 0..50 {
            let (first, last) = desk.press(&mut m, i, 0.0, 150, 10);
            assert_eq!((first, last), (UNKNOWN, UNKNOWN));
        }
        assert_eq!(m.usual.count, 0, "learned from noise");
    }

    #[test]
    fn no_sensor_still_answers_and_never_gets_stuck() {
        let mut m = StrikeMeter::new(803.0);
        for i in 0..20 {
            assert_eq!(m.begin(i, 1_000 * MS + i as u64 * 50 * MS, 3), UNKNOWN);
        }
        let mut done = 0;
        m.settle(9_000 * MS, |s| done += s.last as u32);
        assert_eq!(done, PENDING as u32);
        assert!(!m.waiting());
    }

    #[test]
    fn zero_sensitivity_makes_every_key_equal() {
        let mut desk = Desk::new();
        let mut m = warmed_up(&mut desk);
        m.set_sensitivity(0.0);
        assert_eq!(m.begin(1, desk.t, 10), UNKNOWN);
        assert!(!m.waiting());
    }

    #[test]
    fn sensitivity_widens_the_range() {
        let spread = |s: f32| {
            let mut desk = Desk::new();
            let mut m = warmed_up(&mut desk);
            m.set_sensitivity(s);
            desk.press(&mut m, 501, 0.12, 200, 10).1 - desk.press(&mut m, 500, 0.02, 200, 10).1
        };
        let (low, mid, high) = (spread(0.2), spread(0.5), spread(1.0));
        assert!(low < mid && mid < high, "{low} {mid} {high}");
    }

    #[test]
    fn bad_samples_and_gaps_are_survived() {
        let mut desk = Desk::new();
        let mut m = warmed_up(&mut desk);
        let (t, n, _) = desk.sample();
        m.push(t, n, [f32::NAN, 0.0, f32::INFINITY]);
        // A long gap, then a different resting angle: must not read as a slam.
        desk.t += 700 * MS;
        for i in 0..64 {
            desk.t += STEP;
            m.push(desk.t, 90_000 + i, [0.5, 0.2, -0.8]);
        }
        assert!(m.ring.iter().all(|s| s.level < 0.01), "a new resting angle looked like a strike");
        assert!(m.begin(1, desk.t, 3).is_finite());
    }

    #[test]
    fn full_pending_list_drops_the_oldest() {
        let mut m = StrikeMeter::new(803.0);
        for i in 0..(PENDING as u32 + 3) {
            m.begin(i, (1_000 + i as u64) * MS, 0);
        }
        let mut ids = vec![];
        m.settle(9_000 * MS, |s| ids.push(s.id));
        ids.sort();
        assert_eq!(ids, (3..PENDING as u32 + 3).collect::<Vec<_>>());
    }
}
