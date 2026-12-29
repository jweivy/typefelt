//! What a switch recording lacks: the keycap landing and the case under it answering. A small physical
//! model, a contact pulse driving the resonances of a damped case, computed once per output rate and
//! then played like a sample along with every key.

use crate::keys::Group;
use crate::slicer;

/// Resonances of a heavy, damped keyboard: Hz, time in ms to fall to a third, level. The low ones are
/// the case and plate, the ones from 900 Hz the keycap.
const MODES: [(f32, f32, f32); 9] = [
    (150.0, 20.0, 0.45),
    (215.0, 22.0, 0.85),
    (305.0, 20.0, 1.0),
    (430.0, 16.0, 0.9),
    (610.0, 12.0, 0.65),
    (900.0, 8.0, 0.5),
    (1300.0, 5.5, 0.36),
    (1900.0, 3.5, 0.2),
    (2800.0, 2.2, 0.1),
];
/// Contact time in ms of a soft and a hard landing. A shorter one lets the keycap ring.
const CONTACT: [f32; 2] = [2.6, 0.8];
/// Size of the cap, how much longer it rings, and how strongly its stabiliser follows.
const SIZES: [(f32, f32, f32); 3] = [(1.0, 1.0, 0.0), (1.16, 1.1, 0.22), (1.38, 1.25, 0.3)];

/// Which of `SIZES` a key has.
pub fn size(g: Group) -> u8 {
    match g {
        Group::Letter | Group::Small | Group::Modifier => 0,
        Group::Enter | Group::Backspace | Group::Wide => 1,
        Group::Space => 2,
    }
}

pub struct Landing {
    pub soft: Vec<f32>,
    pub hard: Vec<f32>,
    /// The key coming back up against the top housing.
    pub up: Vec<f32>,
}

fn landing(contact_ms: f32, size: f32, ring: f32, stabiliser: f32, rate: f32) -> Vec<f32> {
    let frames = |ms: f32| (ms * rate / 1000.0) as usize;
    let mut force = vec![0f32; frames(170.0)];
    // The cap lands; on wide keys the stabiliser wire follows.
    for (at, contact, level) in [(0.0, contact_ms, 1.0), (6.0, contact_ms * 0.7, stabiliser)] {
        let n = frames(contact).max(2);
        for i in 0..n {
            force[frames(at) + i] += level * (std::f32::consts::PI * i as f32 / n as f32).sin() / n as f32;
        }
    }
    let mut out = vec![0f32; force.len()];
    for (hz, fall, level) in MODES {
        let w = std::f32::consts::TAU * hz / size / rate;
        let r = (-1000.0 / (fall * ring * rate)).exp();
        let (a1, a2, b) = (2.0 * r * w.cos(), -r * r, w.sin());
        let (mut y1, mut y2) = (0.0, 0.0);
        for (o, f) in out.iter_mut().zip(&force) {
            let y = b * f + a1 * y1 + a2 * y2;
            (y2, y1) = (y1, y);
            *o += level * y;
        }
    }
    out
}

fn finish(mut x: Vec<f32>, loud: f32, rate: f32) -> Vec<f32> {
    slicer::high_pass(&mut x, 60.0, rate);
    let gain = loud / slicer::loudness(&x, rate as u32).max(1e-6);
    x.iter_mut().for_each(|v| *v *= gain);
    let end = x.iter().rposition(|v| v.abs() > 0.0008).map_or(x.len(), |i| i + 1);
    slicer::piece(&x, 0..end, rate as u32)
}

pub fn build(rate: f32) -> [Landing; 3] {
    SIZES.map(|(size, ring, stabiliser)| Landing {
        soft: finish(landing(CONTACT[0], size, ring, stabiliser, rate), 0.11, rate),
        hard: finish(landing(CONTACT[1], size, ring, stabiliser, rate), 0.11, rate),
        up: finish(landing(1.2, size * 0.78, ring * 0.6, 0.0, rate), 0.045, rate),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_short_and_the_same_at_every_rate() {
        for rate in [44_100.0f32, 48_000.0, 96_000.0] {
            for (i, l) in build(rate).iter().enumerate() {
                for (name, x) in [("soft", &l.soft), ("hard", &l.hard)] {
                    let ms = x.len() as f32 * 1000.0 / rate;
                    assert!((60.0..171.0).contains(&ms), "{i} {name}: {ms} ms");
                    assert!(slicer::peak(x) < 0.8, "{i} {name}: peak {}", slicer::peak(x));
                    let all: f32 = x.iter().map(|v| v * v).sum();
                    let mut h = x.clone();
                    slicer::high_pass(&mut h, 1000.0, rate);
                    let high: f32 = h.iter().map(|v| v * v).sum();
                    assert!(high < 0.25 * all, "{i} {name}: {} above 1 kHz", high / all);
                    // The attack must not lag behind the switch.
                    let top = (0..x.len()).max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs())).unwrap();
                    assert!((top as f32) * 1000.0 / rate < 5.0, "{i} {name} peaks late");
                }
            }
        }
    }
}
