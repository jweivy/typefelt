//! Key sounds from a small physical model: a contact pulse with some grit, driving the resonances of a
//! case and plate. No recording is involved.
//!
//! A harder strike shortens the contact, which lets higher resonances ring. That is why each sound is
//! made at three strengths: turning up a soft strike does not sound like a hard one.

use key_thock::decode::RATE;
use key_thock::keys::{self, Group};
use key_thock::pack::{self, Sound};
use key_thock::slicer;

pub struct Material {
    pub name: &'static str,
    /// Resonances: Hz, decay time in ms, level.
    modes: &'static [(f32, f32, f32)],
    /// Contact time in ms for a soft, medium and hard strike.
    contact: [f32; 3],
    /// How much noise rides on the contact.
    grit: f32,
}

pub const MATERIALS: [Material; 2] = [
    Material {
        name: "Walnut",
        modes: &[
            (172.0, 17.0, 0.55),
            (268.0, 15.0, 0.9),
            (415.0, 12.0, 1.0),
            (640.0, 9.0, 0.8),
            (930.0, 6.5, 0.55),
            (1480.0, 4.5, 0.32),
            (2350.0, 3.0, 0.2),
            (3900.0, 2.0, 0.12),
        ],
        contact: [2.6, 1.3, 0.62],
        grit: 0.25,
    },
    Material {
        name: "Porcelain",
        modes: &[(390.0, 9.0, 0.35), (820.0, 10.0, 0.6), (1510.0, 9.5, 0.9), (2380.0, 8.0, 1.0), (3620.0, 6.0, 0.8), (5400.0, 4.0, 0.55), (7900.0, 2.6, 0.35)],
        contact: [1.0, 0.45, 0.2],
        grit: 0.4,
    },
];

struct Noise(u32);

impl Noise {
    /// -1 to 1.
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / (1 << 23) as f32 - 1.0
    }
}

/// One impact, starting at frame 0.
fn strike(m: &Material, contact_ms: f32, size: f32, damp: f32, seed: u32, ms: f32) -> Vec<f32> {
    let rate = RATE as f32;
    let mut noise = Noise(seed | 1);
    let mut force = vec![0f32; (ms * rate / 1000.0) as usize];
    let contact = (contact_ms * rate / 1000.0).max(2.0);
    for (i, f) in force.iter_mut().enumerate().take_while(|(i, _)| (*i as f32) < contact) {
        *f = (std::f32::consts::PI * i as f32 / contact).sin() * (1.0 + m.grit * noise.next()) / contact;
    }
    let mut out = vec![0f32; force.len()];
    for &(hz, decay, level) in m.modes {
        // Every key sits somewhere else on the plate, so it finds each resonance slightly differently.
        let hz = hz / size * (1.0 + 0.035 * noise.next());
        let level = level * (1.0 + 0.3 * noise.next());
        let r = (-1000.0 / (decay * damp * rate)).exp();
        let w = std::f32::consts::TAU * hz / rate;
        let (a1, a2) = (2.0 * r * w.cos(), -r * r);
        let (mut y1, mut y2) = (0.0, 0.0);
        for (o, f) in out.iter_mut().zip(&force) {
            let y = f * w.sin() + a1 * y1 + a2 * y2;
            y2 = y1;
            y1 = y;
            *o += y * level;
        }
    }
    out
}

/// A strike followed by a weaker second contact, as wide keys on stabilisers make.
fn with_rattle(mut x: Vec<f32>, m: &Material, contact: f32, size: f32, seed: u32, after_ms: f32, level: f32) -> Vec<f32> {
    let second = strike(m, contact * 0.8, size * 0.8, 0.7, seed ^ 0x5A5A, 60.0);
    let at = (after_ms * RATE as f32 / 1000.0) as usize;
    for (a, b) in x.iter_mut().skip(at).zip(second) {
        *a += b * level;
    }
    x
}

fn to_level(x: Vec<f32>, loud: f32) -> Vec<f32> {
    let mut v = slicer::piece(&x, 0..x.len(), RATE);
    // Below that a small speaker only wastes its travel.
    slicer::high_pass(&mut v, 40.0, RATE as f32);
    let gain = (loud / slicer::loudness(&v, RATE).max(1e-6)).min(0.97 / slicer::peak(&v).max(1e-6));
    v.iter_mut().for_each(|s| *s *= gain);
    // Stop where it can no longer be heard.
    let end = v.iter().rposition(|s| s.abs() > 0.0008).map_or(v.len(), |i| i + 1);
    slicer::piece(&v, 0..end, RATE)
}

pub fn build(m: &Material) -> Vec<u8> {
    // Letters share twelve strikes; the other keys get their own size.
    let mut sounds = vec![];
    let mut map = [None; 128];
    let mut add = |size: f32, damp: f32, rattle: f32, seed: u32| {
        let press = m.contact.iter().enumerate().map(|(i, &c)| {
            let x = strike(m, c, size, damp, seed, 90.0);
            let x = if rattle > 0.0 { with_rattle(x, m, c, size, seed, 5.0 + rattle * 6.0, rattle * (0.4 + 0.3 * i as f32)) } else { x };
            to_level(x, 0.12)
        });
        // Coming back up, the stem meets the top housing: smaller, lighter, quicker to die.
        let up = strike(m, m.contact[1] * 0.8, size * 0.74, damp * 0.6, seed ^ 0x77, 60.0);
        sounds.push(Sound { press: press.collect(), release: to_level(up, 0.055) });
        sounds.len() as u8 - 1
    };
    let letters: Vec<u8> = (0..12).map(|i| add(0.94 + 0.012 * i as f32, 1.0, 0.0, 1000 + i * 977)).collect();
    let space = add(1.42, 1.35, 0.5, 31);
    let enter = add(1.2, 1.15, 0.45, 57);
    let back = add(1.12, 1.1, 0.35, 83);
    let wide = [add(1.15, 1.1, 0.4, 101), add(1.18, 1.1, 0.4, 131)];
    let modifier = add(1.04, 0.95, 0.0, 171);
    let small = add(0.86, 0.85, 0.0, 211);
    for code in (0..128u8).filter(|&c| keys::is_real(c)) {
        let k = keys::key(code);
        map[code as usize] = Some(match k.group {
            Group::Space => space,
            Group::Enter => enter,
            Group::Backspace => back,
            Group::Wide => wide[(k.x > 0.5) as usize],
            Group::Modifier => modifier,
            Group::Small => small,
            // Left to right, so that neighbouring keys differ and the same key always sounds the same.
            Group::Letter => letters[((k.x * 12.0) as usize * 5 + k.row as usize * 3) % letters.len()],
        });
    }
    pack::write(m.name, "Synthesized by Key Thock", RATE, &sounds, &map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use key_thock::pack::Pack;

    #[test]
    fn harder_layers_are_brighter_at_the_same_loudness() {
        for m in &MATERIALS {
            let p = Pack::from_vec(build(m)).unwrap();
            assert_eq!(p.layers, 3);
            for s in 0..p.sounds {
                let bright: Vec<f32> = (0..3)
                    .map(|l| {
                        let sp = p.press(s, l);
                        let x: Vec<f32> = p.pcm()[sp.start as usize..(sp.start + sp.len) as usize].iter().map(|&v| v as f32 / 32768.0).collect();
                        let loud = slicer::loudness(&x, RATE);
                        assert!((0.07..0.14).contains(&loud), "{} sound {s} layer {l}: {loud}", m.name);
                        let d: f32 = x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum();
                        d / x.iter().map(|v| v * v).sum::<f32>()
                    })
                    .collect();
                assert!(bright[0] < bright[1] && bright[1] < bright[2], "{} sound {s}: {bright:?}", m.name);
            }
        }
    }
}
