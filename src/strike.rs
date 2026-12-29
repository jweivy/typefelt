//! How hard was that key struck? Works on accelerometer samples from the laptop's base.
//!
//! Pure arithmetic, no I/O. Samples live in a ring of about 80 ms and are overwritten; nothing here
//! outlives them except running averages, which say nothing about which keys were pressed.
//!
//! Timing. The base starts to move a few milliseconds before macOS reports the key and the peak comes
//! a few milliseconds after (published measurements on M5 MacBook Airs: about -6 to -8 ms and +4 ms).
//! The sensor also delivers in batches of up to 10 ms. So at the moment a sound should start, only part
//! of the strike is known. The meter learns from every finished strike how much the level still grew
//! after each point in time, and how much that varied. `begin` uses this to predict the final level and
//! says whether the prediction is any good; the caller may wait a moment if not. `settle` corrects the
//! strength of a sound that is already playing.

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
/// Strength when nothing is known: a little under the middle.
const UNKNOWN: f32 = 0.42;
/// Slope from force to strength. With this and the mixer's curve, 5 dB more force makes about 5 dB more
/// sound when the sensitivity is in the middle.
const NATURAL: f32 = 0.45;
/// A prediction is good enough to play when it is usually this close to the final level, in dB.
const GOOD_DB: f32 = 2.5;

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
    /// Close enough to the final value to start a sound with.
    pub good: bool,
    /// False when more of this strike is still to come.
    pub last: bool,
}

struct Estimate {
    strength: f32,
    good: bool,
    /// The peak it came from, if one stands out of the noise.
    peak: Option<Peak>,
}

/// One stage per millisecond that the samples reach past `10 ms before the key event`.
const STAGES: usize = 23;

/// How much a strike's level still grows after each stage, in dB: usual amount and variance. Learned
/// while typing, because it depends on the keyboard and on how the sensor delivers.
struct Growth {
    mean: [f32; STAGES],
    var: [f32; STAGES],
    count: [u16; STAGES],
}

impl Growth {
    fn new() -> Self {
        // To begin with: a steady rise until 6 ms after the key event.
        let mean = std::array::from_fn(|i| (16.0 - i as f32).max(0.0));
        Self { mean, var: mean.map(|m| (0.6 * m).powi(2)), count: [0; STAGES] }
    }

    fn stage(reaches: u64, key: u64) -> usize {
        ((reaches + 10 * MS).saturating_sub(key) / MS).min(STAGES as u64 - 1) as usize
    }

    fn learn(&mut self, stage: usize, grew: f32) {
        let rate = (1.0 / (self.count[stage] as f32 + 6.0)).max(1.0 / 120.0);
        let off = grew - self.mean[stage];
        self.mean[stage] += rate * off;
        self.var[stage] += rate * (off * off - self.var[stage]);
        self.count[stage] = self.count[stage].saturating_add(1);
    }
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
    /// Start of the unbroken stream that `newest` ends.
    since: u64,
    counter: Option<u32>,
    noise: f32,
    usual: Usual,
    growth: Growth,
    pending: [Option<Pending>; PENDING],
    last_peak: Option<Peak>,
    last_key: u64,
    contrast: f32,
    /// Share of recent strikes that the sensor noticed. Near 0 with an external keyboard.
    felt: f32,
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
            since: 0,
            counter: None,
            felt: 1.0,
            noise: 0.0008,
            usual: Usual::new(),
            growth: Growth::new(),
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
            self.since = t;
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

    /// A key went down at `t`. Returns the best strength (0 to 1) so far, and whether it is good enough
    /// to start the sound with.
    pub fn begin(&mut self, id: u32, t: u64, zone: usize) -> (f32, bool) {
        let p = Pending { id, t, zone: zone.min(ZONES - 1) as u8, before: self.last_peak };
        self.last_key = t;
        if self.contrast == 0.0 {
            return (UNKNOWN, true);
        }
        let e = self.estimate(&p);
        // Keep it for `settle`. If the list is full the oldest has waited longest and gets replaced.
        let slot = match self.pending.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                let oldest = |p: &Option<Pending>| p.map_or(0, |p| p.t);
                (0..PENDING).min_by_key(|&i| oldest(&self.pending[i])).unwrap_or(0)
            }
        };
        self.pending[slot] = Some(p);
        (e.strength, e.good)
    }

    /// Strikes still waiting for the rest of their window?
    pub fn waiting(&self) -> bool {
        self.pending.iter().any(Option::is_some)
    }

    /// Time of the newest sample.
    pub fn newest(&self) -> u64 {
        self.newest
    }

    /// Call after new samples arrived. Reports a better strength for each recent key.
    pub fn settle(&mut self, now: u64, mut report: impl FnMut(Settled)) {
        for i in 0..PENDING {
            let Some(p) = self.pending[i] else { continue };
            let complete = self.newest >= p.t + AFTER;
            let last = complete || now > p.t + GIVE_UP;
            let e = self.estimate(&p);
            if last {
                self.pending[i] = None;
                if complete && self.covers(&p) {
                    self.felt += (e.peak.is_some() as u8 as f32 - self.felt) / 12.0;
                }
                if let Some(peak) = e.peak {
                    if complete && self.covers(&p) {
                        self.learn(&p, peak);
                    }
                    if self.last_peak.is_none_or(|l| l.t < peak.t) {
                        self.last_peak = Some(peak);
                    }
                }
            }
            report(Settled { id: p.id, strength: e.strength, good: e.good || last, last });
        }
    }

    fn learn(&mut self, p: &Pending, peak: Peak) {
        let whole = db(peak.level);
        self.usual.learn(whole, p.zone);
        for stage in 0..STAGES {
            let part = self.peak_until(p, (p.t + (stage as u64 + 1) * MS).saturating_sub(10 * MS));
            if part.level > 3.0 * self.noise {
                self.growth.learn(stage, whole - db(part.level));
            }
        }
    }

    /// Did the samples begin early enough to contain this strike? Not if the sensor has just started.
    fn covers(&self, p: &Pending) -> bool {
        self.newest != 0 && self.since + 8 * MS <= p.t
    }

    /// The strongest movement of this strike in the samples up to `to`.
    fn peak_until(&self, p: &Pending, to: u64) -> Peak {
        let from = p.t.saturating_sub(BEFORE);
        let mut best = Peak { t: 0, level: 0.0 };
        for s in &self.ring {
            if s.t < from || s.t > to || s.t == 0 {
                continue;
            }
            // Take away what is left of the previous strike.
            let left = p.before.map_or(0.0, |b| if s.t <= b.t { b.level } else { b.level * (-((s.t - b.t) as f32 / 1e6) / RING_DOWN_MS).exp() });
            let level = (s.level * s.level - left * left).max(0.0).sqrt();
            if level > best.level {
                best = Peak { t: s.t, level };
            }
        }
        best
    }

    fn estimate(&self, p: &Pending) -> Estimate {
        let reaches = self.newest.min(p.t + AFTER);
        let stage = Growth::stage(reaches, p.t);
        if !self.covers(p) {
            return Estimate { strength: UNKNOWN, good: true, peak: None };
        }
        let best = self.peak_until(p, reaches);
        // Nothing above the noise: not yet, or never, as with an external keyboard.
        if best.level < 3.0 * self.noise {
            return Estimate { strength: UNKNOWN, good: self.felt < 0.35 || stage == STAGES - 1, peak: None };
        }
        let (grows, var) = if stage == STAGES - 1 { (0.0, 0.0) } else { (self.growth.mean[stage], self.growth.var[stage]) };
        // Trust the prediction as far as it has proved right, and what is usual for the rest.
        let trust = self.usual.spread.powi(2) / (self.usual.spread.powi(2) + var);
        let z = trust * self.usual.score(db(best.level) + grows, p.zone);
        Estimate { strength: 0.5 + 0.5 * (NATURAL * self.contrast * z).tanh(), good: var < GOOD_DB * GOOD_DB, peak: Some(best) }
    }
}

fn db(g: f32) -> f32 {
    20.0 * g.max(1e-6).log10()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulate::Impact;

    const STEP: u64 = 1_245_000; // measured sample spacing at 800 Hz

    /// A made-up laptop: gravity, sensor noise, and impacts that start 6 ms before the key event,
    /// peak about 4 ms after it and ring at 170 Hz.
    struct Desk {
        t: u64,
        n: u32,
        seed: u32,
        hits: Vec<Impact>,
        /// Make every strike a little different in timing and pitch.
        varied: bool,
    }

    impl Desk {
        fn new() -> Self {
            Self { t: 1_000 * MS, n: 1, seed: 7, hits: vec![], varied: false }
        }
        fn noise(&mut self) -> f32 {
            self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((self.seed >> 8) as f32 / 8_388_608.0 - 1.0) * 0.001
        }
        fn hit(&mut self, key: u64, g: f32) {
            let vary = if self.varied { [0; 3].map(|_| 1000.0 * self.noise()) } else { [0.0; 3] };
            self.hits.push(Impact::new(key, g, vary));
            self.hits.retain(|h| h.key + 300 * MS > key);
        }
        fn sample(&mut self) -> (u64, u32, [f32; 3]) {
            self.t += STEP;
            self.n += 1;
            let v: f32 = self.hits.iter().map(|h| h.at(self.t)).sum();
            (self.t, self.n, [0.014 + 0.3 * v + self.noise(), 0.4 * v + self.noise(), -1.005 + v + self.noise()])
        }
        /// Deliver what the real sensor would have delivered by `now`: batches of eight samples, each
        /// batch 0.8 ms after its last sample was taken.
        fn run(&mut self, m: &mut StrikeMeter, now: u64, out: &mut Vec<Settled>) {
            while self.t + 8 * STEP + 800_000 <= now {
                for _ in 0..8 {
                    let (t, n, xyz) = self.sample();
                    m.push(t, n, xyz);
                }
                m.settle(self.t + 800_000, |s| out.push(s));
            }
        }
        /// Press a key and return (first estimate, settled strength). macOS takes 1.5 ms to report it.
        fn press(&mut self, m: &mut StrikeMeter, id: u32, g: f32, gap_ms: u64, zone: usize) -> (f32, f32) {
            let key = self.t + gap_ms * MS;
            self.hit(key, g);
            let mut out = vec![];
            self.run(m, key + 1_500_000, &mut out);
            let first = m.begin(id, key, zone).0;
            self.run(m, key + 45 * MS, &mut out);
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

    /// Not a check but the measurement behind the choice in SPEC.md. Run it with
    /// `cargo test --release what_waiting_buys -- --ignored --nocapture`.
    ///
    /// Strikes of random force at random moments go through the meter and the mixer the way the engine
    /// does it, and the energy of the resulting sound is compared with a sound that knew its strength
    /// from the start.
    #[test]
    #[ignore]
    fn what_waiting_buys() {
        use crate::mixer::{Hit, Mixer, channel};
        use std::sync::Arc;
        // The Body slider as it comes.
        const BODY: f32 = 0.6;
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packs");
        let load = |n: &str| Arc::new(crate::pack::Pack::open(&folder.join(n)).unwrap());
        // Energy of a sound whose strength is set at the given times (ns after the first).
        let energy = |pack: &Arc<crate::pack::Pack>, code: u8, steps: &[(u64, f32)]| -> f32 {
            let (mut tx, rx) = channel();
            let mut m = Mixer::new(rx, 48_000.0);
            m.body = BODY;
            m.set_pack(Some(pack.clone()));
            let sound = pack.sound_for(code).unwrap();
            tx.send(Hit::Start { id: 1, sound, release: false, size: 0, strength: steps[0].1, pan: 0.0, pitch: 1.0, level: 1.0, at: 0 });
            let (mut next, mut e) = (1, 0.0);
            for block in 0..60u64 {
                while next < steps.len() && steps[next].0 <= block * 2_666_667 {
                    tx.send(Hit::Adjust { id: 1, strength: steps[next].1 });
                    next += 1;
                }
                let (mut l, mut r) = ([0.0; 128], [0.0; 128]);
                m.render(&mut l, &mut r, 1.0);
                e += l.iter().map(|v| v * v).sum::<f32>();
            }
            10.0 * e.max(1e-12).log10()
        };
        for (mode, batch, lag) in [("batches of 8", 8u64, 800_000u64), ("one by one", 1, 360_000)] {
            for patience in [0, 4, 6, 8, 10, 12, 16] {
                let mut desk = Desk::new();
                desk.varied = true;
                let mut m = StrikeMeter::new(803.0);
                let packs = [load("mx-black.ktpack"), load("topre.ktpack"), load("walnut.ktpack")];
                let (mut wrong, mut waits) = (packs.each_ref().map(|_| vec![]), vec![]);
                for i in 0..900u32 {
                    let g = 0.015 * (0.25f32 / 0.015).powf((i * 7919 % 601) as f32 / 601.0);
                    let key = desk.t + 130 * MS + (i as u64 * 7_370_000) % (23 * MS);
                    let heard = key + 1_500_000;
                    desk.hit(key, g);
                    let deliver = |m: &mut StrikeMeter, d: &mut Desk| {
                        for _ in 0..batch {
                            let (t, n, xyz) = d.sample();
                            m.push(t, n, xyz);
                        }
                        d.t + lag
                    };
                    while desk.t + batch * STEP + lag <= heard {
                        let now = deliver(&mut m, &mut desk);
                        m.settle(now, |_| ());
                    }
                    let (mut strength, mut good) = m.begin(i, key, 10);
                    let (mut start, mut steps) = (heard, vec![]);
                    while m.waiting() {
                        let due = desk.t + batch * STEP + lag;
                        if steps.is_empty() && (good || due > key + patience * MS) {
                            steps.push((0, strength));
                        }
                        let now = deliver(&mut m, &mut desk);
                        m.settle(now, |s| (strength, good) = (s.strength, s.good));
                        if steps.is_empty() {
                            start = now;
                        } else {
                            steps.push((now - start, strength));
                        }
                    }
                    if steps.is_empty() {
                        steps.push((0, strength));
                    }
                    // The first 300 strikes are for learning.
                    if i >= 300 {
                        waits.push((start - heard) as f32 / 1e6);
                        for (p, w) in packs.iter().zip(&mut wrong) {
                            w.push((energy(p, 0, &steps) - energy(p, 0, &[(0, strength)])).abs());
                        }
                    }
                }
                let stat = |v: &mut Vec<f32>| {
                    v.sort_by(f32::total_cmp);
                    (v.iter().sum::<f32>() / v.len() as f32, v[v.len() * 9 / 10])
                };
                let (wait, wait90) = stat(&mut waits);
                let e: Vec<String> = wrong.iter_mut().map(stat).map(|(a, b)| format!("{a:.1} / {b:.1}")).collect();
                println!(
                    "{mode:<13} patience {patience:>2} ms: waits {wait:.1} / {wait90:.1} ms; loudness off by (mean / p90 dB) MX Black {}, Topre {}, Walnut {}",
                    e[0], e[1], e[2]
                );
            }
        }
    }

    #[test]
    fn typing_uses_the_whole_range() {
        // 24 dB between the softest and the hardest strikes, all of them a little different.
        let mut desk = Desk::new();
        desk.varied = true;
        let mut m = StrikeMeter::new(803.0);
        let mut read = vec![];
        for i in 0..240u32 {
            let g = 0.06 * 4f32.powf(1000.0 * desk.noise());
            let gap = 80 + (i as u64 * 37) % 23;
            read.push((g, desk.press(&mut m, i, g, gap, 10).1));
        }
        read.sort_by(|a, b| a.0.total_cmp(&b.0));
        let quarters: Vec<f32> = read.chunks(60).map(|c| c.iter().map(|r| r.1).sum::<f32>() / 60.0).collect();
        assert!(quarters[0] < 0.25 && quarters[3] > 0.75, "{quarters:?}");
        assert!(quarters.windows(2).all(|w| w[1] - w[0] > 0.12), "{quarters:?}");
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
        assert!(closer >= 30, "the first estimate was worse than a blind guess {} times", 40 - closer);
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
            assert_eq!(m.begin(i, 1_000 * MS + i as u64 * 50 * MS, 3), (UNKNOWN, true));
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
        assert_eq!(m.begin(1, desk.t, 10), (UNKNOWN, true));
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
        assert!(m.begin(1, desk.t, 3).0.is_finite());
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
