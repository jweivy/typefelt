//! Turns key hits into audio. `Mixer::render` runs on Core Audio's real-time thread: it never
//! allocates, locks, or calls the system. Hits reach it through a fixed-size queue.

use crate::body::{self, Landing};
use crate::pack::{Pack, Span};
use std::cell::UnsafeCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::*};

pub const VOICES: usize = 24;
const QUEUE: usize = 64;
/// Strength corrections glide over this many frames (2 ms at 48 kHz) so they cannot click.
const GLIDE: u32 = 96;
/// Level of the keycap and case with the Body slider at the far right.
const HEAVIEST: f32 = 1.5;

#[derive(Clone, Copy, Debug)]
pub enum Hit {
    Start {
        /// Lets a later `Adjust` find this sound.
        id: u32,
        sound: u8,
        release: bool,
        /// Size of the keycap, from `body::size`.
        size: u8,
        /// 0 is the lightest touch, 1 a slam.
        strength: f32,
        /// -1 left, 1 right.
        pan: f32,
        /// Playback speed and level, each varying slightly around 1.
        pitch: f32,
        level: f32,
        /// When the key event happened (host ticks). Only used to measure latency.
        at: u64,
    },
    Adjust {
        id: u32,
        strength: f32,
    },
}

/// Single-producer, single-consumer ring.
struct Ring {
    slots: [UnsafeCell<Hit>; QUEUE],
    written: AtomicU32,
    read: AtomicU32,
}

// SAFETY: a slot is written only by the one `Sender` before `written` passes it, and read only by the
// one `Receiver` after. Neither can be cloned.
unsafe impl Sync for Ring {}
unsafe impl Send for Ring {}

pub struct Sender(Arc<Ring>);
pub struct Receiver(Arc<Ring>);

pub fn channel() -> (Sender, Receiver) {
    let slots = [const { UnsafeCell::new(Hit::Adjust { id: 0, strength: 0.0 }) }; QUEUE];
    let ring = Arc::new(Ring { slots, written: AtomicU32::new(0), read: AtomicU32::new(0) });
    (Sender(ring.clone()), Receiver(ring))
}

impl Sender {
    /// False if the queue is full; the hit is dropped rather than delaying the caller.
    pub fn send(&mut self, hit: Hit) -> bool {
        let w = self.0.written.load(Relaxed);
        if w.wrapping_sub(self.0.read.load(Acquire)) as usize >= QUEUE {
            return false;
        }
        // SAFETY: see `Ring`; this slot is not visible to the receiver until the store below.
        unsafe { *self.0.slots[w as usize % QUEUE].get() = hit };
        self.0.written.store(w.wrapping_add(1), Release);
        true
    }
}

impl Receiver {
    fn next(&mut self) -> Option<Hit> {
        let r = self.0.read.load(Relaxed);
        if r == self.0.written.load(Acquire) {
            return None;
        }
        // SAFETY: see `Ring`; the sender does not touch this slot until `read` passes it.
        let hit = unsafe { *self.0.slots[r as usize % QUEUE].get() };
        self.0.read.store(r.wrapping_add(1), Release);
        Some(hit)
    }
}

/// How a strength sounds.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Tone {
    gain: f32,
    /// Level of everything above about 1.4 kHz. A hard strike is a shorter, brighter impact.
    treble: f32,
    /// Position between recorded layers, 0 to layers - 1.
    layer: f32,
    /// Level of the keycap and case, and how hard they were hit. Quieter strikes keep more of it than of
    /// the switch: weight is what makes ordinary typing pleasant.
    body: f32,
    hard: f32,
}

impl Tone {
    fn of(strength: f32, layers: u8) -> Tone {
        let v = strength.clamp(0.0, 1.0);
        let gain = db(-20.0 + 24.0 * v - 4.0 * v * v);
        let body = db(-14.0 + 18.0 * v - 4.0 * v * v);
        if layers > 1 {
            // The layers already carry the change of colour.
            return Tone { gain, treble: 1.0, layer: v * (layers - 1) as f32, body, hard: v };
        }
        let treble = if v < 0.5 { db(-8.0 * (1.0 - 2.0 * v)) } else { db(4.5 * (2.0 * v - 1.0)) };
        Tone { gain, treble, layer: 0.0, body, hard: v }
    }

    fn towards(self, to: Tone, frames: f32) -> Tone {
        let per = |from: f32, to: f32| (to - from) / frames;
        Tone {
            gain: per(self.gain, to.gain),
            treble: per(self.treble, to.treble),
            layer: per(self.layer, to.layer),
            body: per(self.body, to.body),
            hard: per(self.hard, to.hard),
        }
    }
}

fn db(v: f32) -> f32 {
    10f32.powf(v / 20.0)
}

#[derive(Clone, Copy, Default)]
struct Voice {
    on: bool,
    id: u32,
    sound: u8,
    release: bool,
    /// Next frame to read, the last four frames read, and the position between the middle two.
    next: u32,
    hist: [f32; 4],
    frac: f32,
    step: f32,
    tone: Tone,
    slope: Tone,
    target: Tone,
    glide: u32,
    left: f32,
    right: f32,
    low: f32,
    /// The keycap and case: which, where in it, and how fast.
    size: u8,
    at: f32,
    pace: f32,
}

/// How much keycap and case to mix in, moving over one buffer.
#[derive(Clone, Copy)]
struct Weight {
    now: f32,
    slope: f32,
}

pub struct Mixer {
    hits: Receiver,
    pack: Option<Arc<Pack>>,
    voices: [Voice; VOICES],
    rate: f32,
    volume: f32,
    split: f32,
    landings: [Landing; 3],
    /// From the Body slider: 0 is the switch alone, 1 the heaviest keyboard.
    pub body: f32,
    weight: f32,
    /// Event times of the sounds started by the last `render`, for latency measurement.
    pub started: [u64; 8],
    pub started_count: usize,
}

impl Mixer {
    pub fn new(hits: Receiver, rate: f32) -> Self {
        let mut m = Self { hits, pack: None, voices: [Voice::default(); VOICES], rate, volume: 0.0, split: 0.0, landings: body::build(rate), body: 0.0, weight: 0.0, started: [0; 8], started_count: 0 };
        m.set_rate(rate);
        m
    }

    /// The caller must keep `render` from running during these two.
    pub fn set_rate(&mut self, rate: f32) {
        if self.rate != rate {
            self.landings = body::build(rate);
        }
        self.rate = rate;
        self.split = 1.0 - (-2.0 * std::f32::consts::PI * 1400.0 / rate).exp();
        self.silence();
    }

    /// Returns the previous pack, so that it can be freed elsewhere.
    pub fn set_pack(&mut self, pack: Option<Arc<Pack>>) -> Option<Arc<Pack>> {
        self.silence();
        std::mem::replace(&mut self.pack, pack)
    }

    fn silence(&mut self) {
        self.voices = [Voice::default(); VOICES];
    }

    /// Drop hits that were queued while nothing was playing them.
    pub fn discard_queued(&mut self) {
        while self.hits.next().is_some() {}
    }

    /// Fills both channels. `volume` is the target from the slider, 0 to 1. Returns false for silence.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32], volume: f32) -> bool {
        left.fill(0.0);
        right.fill(0.0);
        self.started_count = 0;
        // Squared so that the slider feels even.
        let goal = volume.clamp(0.0, 1.0).powi(2);
        if self.voices.iter().all(|v| !v.on) {
            // Nothing is sounding, so the level can jump. Gliding here would soften the next attack.
            self.volume = goal;
            self.weight = self.body;
        }
        while let Some(hit) = self.hits.next() {
            self.take(hit);
        }
        let Some(pack) = &self.pack else { return false };
        let pcm = pack.pcm();
        let weight = Weight { now: self.weight, slope: (self.body - self.weight) / left.len().max(1) as f32 };
        self.weight = self.body;
        let mut any = false;
        for v in self.voices.iter_mut().filter(|v| v.on) {
            any = true;
            v.play(pack, pcm, self.split, &self.landings[v.size as usize], weight, left, right);
        }
        if !any {
            return false;
        }
        // Smoothed so that dragging the slider does not crackle.
        let slope = (goal - self.volume) / left.len().max(1) as f32;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            self.volume += slope;
            *l = limit(*l * self.volume);
            *r = limit(*r * self.volume);
        }
        self.volume = goal;
        true
    }

    fn take(&mut self, hit: Hit) {
        let Some(pack) = &self.pack else { return };
        match hit {
            Hit::Start { id, sound, release, size, strength, pan, pitch, level, at } => {
                let slot = match self.voices.iter().position(|v| !v.on) {
                    Some(i) => i,
                    // All busy: reuse the one furthest through its sound, which is the quietest.
                    None => (0..VOICES).max_by_key(|&i| self.voices[i].next).unwrap_or(0),
                };
                let tone = Tone::of(strength, if release { 1 } else { pack.layers });
                // Constant-power pan, kept narrow: a keyboard is not as wide as the room.
                let angle = (pan.clamp(-1.0, 1.0) * 0.45 + 1.0) * std::f32::consts::FRAC_PI_4;
                let level = level * std::f32::consts::SQRT_2;
                self.voices[slot] = Voice {
                    on: true,
                    id,
                    sound,
                    release,
                    step: pack.rate as f32 / self.rate * pitch.clamp(0.5, 2.0),
                    // Fill the history before the first output frame, so no time is lost.
                    frac: 3.0,
                    tone,
                    target: tone,
                    left: angle.cos() * level,
                    right: angle.sin() * level,
                    size: size.min(2),
                    // Each key sits elsewhere on the plate, so each lands on a slightly different note.
                    pace: pitch.clamp(0.5, 2.0) * (1.0 + 0.012 * ((sound as u32 * 5 % 7) as f32 - 3.0)),
                    ..Voice::default()
                };
                if self.started_count < self.started.len() {
                    self.started[self.started_count] = at;
                    self.started_count += 1;
                }
            }
            Hit::Adjust { id, strength } => {
                if let Some(v) = self.voices.iter_mut().find(|v| v.on && !v.release && v.id == id) {
                    v.target = Tone::of(strength, pack.layers);
                    v.slope = v.tone.towards(v.target, GLIDE as f32);
                    v.glide = GLIDE;
                }
            }
        }
    }
}

impl Voice {
    #[allow(clippy::too_many_arguments)]
    fn play(&mut self, pack: &Pack, pcm: &[i16], split: f32, landing: &Landing, mut weight: Weight, left: &mut [f32], right: &mut [f32]) {
        let (soft, hard) = if self.release { (&landing.up, &landing.up) } else { (&landing.soft, &landing.hard) };
        let body_end = soft.len().max(hard.len()) as f32;
        let get = |s: Span| &pcm[s.start as usize..(s.start + s.len) as usize];
        let layers = if self.release { 1 } else { pack.layers };
        // The two layers either side of the current strength. A glide may cross into another pair, so
        // look again after every stretch.
        let mut done = 0;
        while done < left.len() {
            let n = if self.glide > 0 { (left.len() - done).min(16).min(self.glide as usize) } else { left.len() - done };
            let lower = (self.tone.layer as u8).min(layers.saturating_sub(2));
            let (a, b) = if self.release {
                (get(pack.release(self.sound)), &[][..])
            } else {
                (get(pack.press(self.sound, lower)), if layers > 1 { get(pack.press(self.sound, lower + 1)) } else { &[][..] })
            };
            let end = a.len().max(b.len()) as u32 + 3;
            let range = done..done + n;
            for (l, r) in left[range.clone()].iter_mut().zip(&mut right[range]) {
                while self.frac >= 1.0 {
                    let i = self.next as usize;
                    let x = a.get(i).copied().unwrap_or(0) as f32;
                    let y = if b.is_empty() { x } else { b.get(i).copied().unwrap_or(0) as f32 };
                    let mix = self.tone.layer - lower as f32;
                    self.hist = [self.hist[1], self.hist[2], self.hist[3], (x + (y - x) * mix) / 32768.0];
                    self.next += 1;
                    self.frac -= 1.0;
                }
                let s = cubic(self.hist, self.frac);
                self.frac += self.step;
                self.low += split * (s - self.low);
                // On a damped case the switch itself is duller and stands back a little.
                let w = weight.now;
                let mut s = (self.low + (s - self.low) * self.tone.treble * (1.0 - 0.5 * w)) * self.tone.gain * (1.0 - 0.25 * w);
                if w > 0.0 && self.at < body_end {
                    let (a, b) = (between(soft, self.at), between(hard, self.at));
                    s += (a + (b - a) * self.tone.hard) * self.tone.body * w * HEAVIEST;
                }
                self.at += self.pace;
                weight.now += weight.slope;
                *l += s * self.left;
                *r += s * self.right;
                self.tone.gain += self.slope.gain;
                self.tone.treble += self.slope.treble;
                self.tone.layer += self.slope.layer;
                self.tone.body += self.slope.body;
                self.tone.hard += self.slope.hard;
            }
            done += n;
            if self.glide > 0 {
                self.glide -= n as u32;
                if self.glide == 0 {
                    self.tone = self.target;
                    self.slope = Tone::default();
                }
            }
            if self.next >= end && (self.at >= body_end || weight.now <= 0.0) {
                self.on = false;
                return;
            }
        }
    }
}

/// Straight line between two frames. Enough for a sound with so little treble.
fn between(x: &[f32], at: f32) -> f32 {
    let i = at as usize;
    let get = |i: usize| x.get(i).copied().unwrap_or(0.0);
    let (a, b) = (get(i), get(i + 1));
    a + (b - a) * (at - i as f32)
}

/// Catmull-Rom interpolation between the middle two of four frames.
fn cubic(h: [f32; 4], t: f32) -> f32 {
    let a = 0.5 * (3.0 * (h[1] - h[2]) + h[3] - h[0]);
    let b = h[0] - 2.5 * h[1] + 2.0 * h[2] - 0.5 * h[3];
    let c = 0.5 * (h[2] - h[0]);
    ((a * t + b) * t + c) * t + h[1]
}

/// Leaves ordinary levels alone and rounds off peaks so that they never pass -0.9 dBFS.
fn limit(x: f32) -> f32 {
    const KNEE: f32 = 0.6;
    const TOP: f32 = 0.9;
    if x.abs() <= KNEE { x } else { (KNEE + (TOP - KNEE) * ((x.abs() - KNEE) / (TOP - KNEE)).tanh()).copysign(x) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::{Sound, tests::sample, write};

    fn start(id: u32, sound: u8, strength: f32) -> Hit {
        Hit::Start { id, sound, release: false, size: 0, strength, pan: 0.0, pitch: 1.0, level: 1.0, at: id as u64 }
    }

    fn mixer(pack: Vec<u8>) -> (Sender, Mixer) {
        let (tx, rx) = channel();
        let mut m = Mixer::new(rx, 48_000.0);
        m.set_pack(Some(Arc::new(Pack::from_vec(pack).unwrap())));
        (tx, m)
    }

    fn run(m: &mut Mixer, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![], vec![]);
        while l.len() < frames {
            let (mut a, mut b) = ([0.0; 64], [0.0; 64]);
            m.render(&mut a, &mut b, 1.0);
            l.extend(a);
            r.extend(b);
        }
        (l, r)
    }

    fn peak(v: &[f32]) -> f32 {
        v.iter().fold(0.0, |p, x| p.max(x.abs()))
    }

    /// A 60 ms burst with energy below and above the treble split.
    fn burst(layers: usize) -> Vec<u8> {
        let wave = |k: f32| {
            (0..2880)
                .map(|i| {
                    let t = i as f32 / 48_000.0;
                    let tau = 2.0 * std::f32::consts::PI;
                    k * (-t * 60.0).exp() * (0.45 * (tau * 300.0 * t).sin() + 0.45 * (tau * 5000.0 * t).sin())
                })
                .collect::<Vec<f32>>()
        };
        let s = Sound { press: (0..layers).map(|_| wave(1.0)).collect(), release: wave(0.5) };
        write("Burst", "", 48_000, &[s], &[Some(0); 128])
    }

    #[test]
    fn silence_without_hits_and_after_the_sound_ends() {
        let (mut tx, mut m) = mixer(sample(1));
        let (mut a, mut b) = ([1.0; 32], [1.0; 32]);
        assert!(!m.render(&mut a, &mut b, 1.0));
        assert!(a.iter().chain(&b).all(|&x| x == 0.0));
        tx.send(start(1, 0, 1.0));
        let (l, _) = run(&mut m, 512);
        assert!(peak(&l[..100]) > 0.1);
        assert!(l[192..].iter().all(|&x| x == 0.0), "still sounding after its 100 frames");
        assert!(!m.render(&mut a, &mut b, 1.0));
    }

    #[test]
    fn sound_starts_in_the_first_frame() {
        let (mut tx, mut m) = mixer(sample(1));
        tx.send(start(9, 0, 1.0));
        let (mut a, mut b) = ([0.0; 16], [0.0; 16]);
        m.render(&mut a, &mut b, 1.0);
        assert!(a[0] > 0.05, "{a:?}");
        assert_eq!((m.started_count, m.started[0]), (1, 9));
    }

    #[test]
    fn harder_is_louder_and_brighter() {
        let split = |v: &[f32]| {
            // Energy left after a two-sample difference (treble) against the whole.
            let hi: f32 = v.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum();
            let all: f32 = v.iter().map(|x| x * x).sum();
            (all, hi / all)
        };
        let mut last = (0.0, 0.0);
        for s in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let (mut tx, mut m) = mixer(burst(1));
            tx.send(start(1, 0, s));
            let now = split(&run(&mut m, 3000).0);
            assert!(now.0 > last.0 * 1.3 && now.1 > last.1 * 1.02, "strength {s}: {now:?} after {last:?}");
            last = now;
        }
    }

    #[test]
    fn layers_crossfade() {
        // Layer 1 is half the level of layer 2, so the middle strength must land between them.
        let level = |strength: f32| {
            let (mut tx, mut m) = mixer(sample(2));
            tx.send(start(1, 0, strength));
            run(&mut m, 128).0[50] / Tone::of(strength, 2).gain
        };
        let (soft, mid, hard) = (level(0.0), level(0.5), level(1.0));
        assert!((soft - 0.25).abs() < 0.01 && (mid - 0.375).abs() < 0.01 && (hard - 0.5).abs() < 0.01, "{soft} {mid} {hard}");
    }

    #[test]
    fn adjusting_glides_without_a_click() {
        for (from, to) in [(0.1, 1.0), (1.0, 0.1)] {
            let (mut tx, mut m) = mixer(write("Flat", "", 48_000, &[Sound { press: vec![vec![0.5; 4000]], release: vec![] }], &[Some(0); 128]));
            tx.send(start(5, 0, from));
            let (before, _) = run(&mut m, 256);
            tx.send(Hit::Adjust { id: 5, strength: to });
            let (after, _) = run(&mut m, 512);
            let all: Vec<f32> = before.iter().chain(&after).copied().collect();
            let jump = all[8..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
            assert!(jump < 0.02, "jump of {jump}");
            let want = limit(0.5 * Tone::of(to, 1).gain);
            assert!((after[300] - want).abs() < 0.01, "{} instead of {want}", after[300]);
        }
    }

    #[test]
    fn discarded_hits_are_never_heard() {
        let (mut tx, mut m) = mixer(burst(1));
        for id in 0..QUEUE as u32 {
            assert!(tx.send(start(id, 0, 1.0)));
        }
        assert!(!tx.send(start(99, 0, 1.0)), "full");
        m.discard_queued();
        assert_eq!(peak(&run(&mut m, 480).0), 0.0);
        assert!(tx.send(start(100, 0, 1.0)));
        assert!(peak(&run(&mut m, 480).0) > 0.1);
    }

    #[test]
    fn adjust_for_an_unknown_or_released_key_is_ignored() {
        let (mut tx, mut m) = mixer(sample(1));
        tx.send(Hit::Start { id: 3, sound: 0, release: true, size: 0, strength: 0.5, pan: 0.0, pitch: 1.0, level: 1.0, at: 0 });
        tx.send(Hit::Adjust { id: 3, strength: 1.0 });
        tx.send(Hit::Adjust { id: 77, strength: 1.0 });
        let (l, _) = run(&mut m, 64);
        assert!((peak(&l) - 0.25 * Tone::of(0.5, 1).gain).abs() < 0.01, "{}", peak(&l));
    }

    #[test]
    fn the_first_sound_does_not_fade_in() {
        // The level is flat, so any difference between early and late frames is the volume moving.
        let (mut tx, mut m) = mixer(write("Flat", "", 48_000, &[Sound { press: vec![vec![0.5; 400]], release: vec![] }], &[Some(0); 128]));
        tx.send(start(1, 0, 0.5));
        let (l, _) = run(&mut m, 256);
        assert!((l[4] - l[200]).abs() < 0.001, "{} then {}", l[4], l[200]);
    }

    #[test]
    fn ten_slams_at_once_stay_under_the_ceiling() {
        let (mut tx, mut m) = mixer(burst(1));
        for i in 0..10 {
            tx.send(start(i, 0, 1.0));
        }
        let (l, r) = run(&mut m, 4096);
        assert!(peak(&l) <= 0.9 && peak(&r) <= 0.9, "{} {}", peak(&l), peak(&r));
        assert!(peak(&l) > 0.7);
    }

    #[test]
    fn one_ordinary_hit_is_not_touched_by_the_limiter() {
        let (mut tx, mut m) = mixer(burst(1));
        tx.send(start(1, 0, 0.6));
        assert!(peak(&run(&mut m, 4096).0) < 0.6);
    }

    #[test]
    fn body_adds_weight_and_follows_corrections() {
        let low = |body: f32, first: f32, then: Option<f32>| {
            let (mut tx, mut m) = mixer(burst(1));
            m.body = body;
            tx.send(start(1, 0, first));
            let mut all = run(&mut m, 128).0;
            if let Some(strength) = then {
                tx.send(Hit::Adjust { id: 1, strength });
            }
            all.extend(run(&mut m, 9600).0);
            assert!(!m.voices.iter().any(|v| v.on), "ends");
            assert!(all.windows(2).all(|w| (w[1] - w[0]).abs() < 0.5));
            let mut y = 0.0;
            all.iter().map(|x| { y += 0.06 * (x - y); y * y }).sum::<f32>()
        };
        assert!(low(0.6, 0.5, None) > 2.0 * low(0.0, 0.5, None));
        let (right, fixed, wrong) = (low(0.6, 0.8, None), low(0.6, 0.3, Some(0.8)), low(0.6, 0.3, None));
        // Within 3 dB, although the first 2.7 ms were played at the wrong strength.
        assert!((fixed / right).log10().abs() < 0.3 && right > 2.0 * wrong, "{right} {fixed} {wrong}");
    }

    #[test]
    fn pan_follows_the_keyboard() {
        let (mut tx, mut m) = mixer(burst(1));
        tx.send(Hit::Start { id: 1, sound: 0, release: false, size: 0, strength: 0.6, pan: -1.0, pitch: 1.0, level: 1.0, at: 0 });
        let (l, r) = run(&mut m, 4096);
        assert!(peak(&l) > 1.5 * peak(&r) && peak(&r) > 0.0, "{} {}", peak(&l), peak(&r));
    }

    #[test]
    fn more_hits_than_voices_or_queue_slots() {
        let (mut tx, mut m) = mixer(burst(1));
        let sent = (0..100).filter(|&i| tx.send(start(i, 0, 0.8))).count();
        assert_eq!(sent, QUEUE);
        let (l, _) = run(&mut m, 4096);
        assert!(peak(&l) <= 0.9);
        assert!(tx.send(start(1, 0, 0.5)), "the queue drains");
    }

    #[test]
    fn plays_at_the_right_speed_on_other_devices() {
        for rate in [44_100.0f32, 48_000.0, 96_000.0] {
            let (mut tx, rx) = channel();
            let mut m = Mixer::new(rx, rate);
            m.set_pack(Some(Arc::new(Pack::from_vec(burst(1)).unwrap())));
            tx.send(start(1, 0, 1.0));
            let (l, _) = run(&mut m, 9000);
            let end = l.iter().rposition(|&x| x.abs() > 0.005).unwrap() as f32 / rate;
            assert!((end - 0.060).abs() < 0.001, "{end} s at {rate}");
        }
    }

    /// `cargo test --release render_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn render_cost() {
        for name in ["mx-black", "walnut"] {
            let pack = Pack::open(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("packs/{name}.ktpack"))).unwrap();
            let (mut tx, rx) = channel();
            let mut m = Mixer::new(rx, 44_100.0);
            m.set_pack(Some(Arc::new(pack)));
            let (mut l, mut r, mut took) = ([0.0; 128], [0.0; 128], vec![]);
            for round in 0..1500u32 {
                for i in 0..VOICES as u32 {
                    tx.send(start(round * 100 + i, 0, 0.5 + 0.4 * (i as f32 / VOICES as f32)));
                }
                for _ in 0..6 {
                    let began = std::time::Instant::now();
                    m.render(&mut l, &mut r, 0.7);
                    took.push(began.elapsed().as_nanos() as f32 / 1000.0);
                    assert_eq!(m.voices.iter().filter(|v| v.on).count(), VOICES);
                }
            }
            took.sort_by(f32::total_cmp);
            println!("{name}: {VOICES} voices, 128 frames: median {:.1}, p99 {:.1} us", took[took.len() / 2], took[took.len() * 99 / 100]);
        }
    }

    #[test]
    fn works_across_threads() {
        let (mut tx, mut rx) = channel();
        let writer = std::thread::spawn(move || {
            for i in 0..50_000u32 {
                while !tx.send(Hit::Adjust { id: i, strength: i as f32 }) {
                    std::thread::yield_now();
                }
            }
        });
        let mut want = 0;
        while want < 50_000 {
            if let Some(Hit::Adjust { id, strength }) = rx.next() {
                assert_eq!((id, strength), (want, want as f32));
                want += 1;
            }
        }
        writer.join().unwrap();
    }
}
