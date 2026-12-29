//! Tone shaping that makes a bare switch recording sound like a damped, creamy keyboard.
//!
//! The recordings are of switches with hard caps: most of their energy is above 2 kHz. Well-liked boards
//! peak between 1 and 2 kHz, with little below 250 Hz and next to nothing above 5 kHz. Eight gentle
//! equalizer bands move each pack there. No tone is added: modeled resonances sounded like a drum.

const BANDS: usize = 8;
const HZ: [f32; BANDS] = [125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 14000.0];

/// Gain of each band in dB with the Damping slider at the far right, then make-up gain in dB. Fitted to
/// the average spectrum of a real damped board and chosen by blind listening (see SPEC.md).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Voicing([f32; BANDS], f32);

impl Voicing {
    pub fn new(bands: [f32; BANDS]) -> Voicing {
        Voicing(bands, 0.0)
    }

    /// Undoes this one.
    pub fn inverse(self) -> Voicing {
        Voicing(self.0.map(|db| -db), -self.1)
    }

    pub fn of(pack: &str) -> Voicing {
        // The blends are made for Topre's voicing (`BLENDS` in the lab).
        if pack == "Topre" || pack == "Topre + MX Blue" || pack.ends_with(" + Topre") {
            Voicing([1.4, 5.0, -6.4, -6.6, 4.0, -4.1, -7.5, -10.3], 4.6)
        } else {
            // Anything else, imported packs included: only take off the edge.
            Voicing([0.0, 0.0, 0.0, 0.0, 0.0, -6.0, -10.0, -12.0], 4.0)
        }
    }
}

/// One peaking filter: its five numbers, and what it remembers for each channel.
#[derive(Clone, Copy, Default)]
struct Band {
    b: [f32; 3],
    a: [f32; 2],
    state: [[f32; 2]; 2],
}

/// The equalizer behind the mixer. Never allocates.
#[derive(Default)]
pub struct Shaper {
    voicing: Voicing,
    amount: f32,
    rate: f32,
    bands: [Band; BANDS],
    gain: f32,
}

impl Shaper {
    /// Cheap when nothing changed. What the filters remember is kept, so moving the slider does not click.
    pub fn set(&mut self, voicing: Voicing, amount: f32, rate: f32) {
        if (voicing, amount, rate) == (self.voicing, self.amount, self.rate) {
            return;
        }
        (self.voicing, self.amount, self.rate) = (voicing, amount, rate);
        self.gain = 10f32.powf(voicing.1 * amount / 20.0);
        for (band, (hz, db)) in self.bands.iter_mut().zip(HZ.iter().zip(voicing.0)) {
            let a = 10f32.powf(db * amount / 40.0);
            let w = std::f32::consts::TAU * hz.min(rate * 0.45) / rate;
            let (alpha, cos) = (w.sin() / 2.0, w.cos());
            let a0 = 1.0 + alpha / a;
            band.b = [(1.0 + alpha * a) / a0, -2.0 * cos / a0, (1.0 - alpha * a) / a0];
            band.a = [-2.0 * cos / a0, (1.0 - alpha / a) / a0];
        }
    }

    pub fn is_flat(&self) -> bool {
        self.amount == 0.0 || self.voicing == Voicing::default()
    }

    pub fn forget(&mut self) {
        self.bands.iter_mut().for_each(|b| b.state = Default::default());
    }

    pub fn run(&mut self, x: &mut [f32], channel: usize) {
        for band in &mut self.bands {
            let (b, a, [mut s1, mut s2]) = (band.b, band.a, band.state[channel]);
            for v in x.iter_mut() {
                let y = b[0] * *v + s1;
                s1 = b[1] * *v - a[0] * y + s2;
                s2 = b[2] * *v - a[1] * y;
                *v = y;
            }
            band.state[channel] = [s1, s2];
        }
        x.iter_mut().for_each(|v| *v *= self.gain);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Level in dB of a sine after the shaper.
    fn response(s: &mut Shaper, hz: f32, rate: f32) -> f32 {
        s.forget();
        let mut x: Vec<f32> = (0..rate as usize / 2).map(|i| (std::f32::consts::TAU * hz * i as f32 / rate).sin()).collect();
        s.run(&mut x, 0);
        let half = &x[x.len() / 2..];
        10.0 * (2.0 * half.iter().map(|v| v * v).sum::<f32>() / half.len() as f32).log10()
    }

    #[test]
    fn takes_off_the_highs_at_every_rate_and_nothing_at_zero() {
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            for name in ["Topre", "MX Black + Topre", "Something imported"] {
                let mut s = Shaper::default();
                s.set(Voicing::of(name), 1.0, rate);
                assert!(response(&mut s, 2000.0, rate) > response(&mut s, 8000.0, rate) + 5.0, "{name} at {rate}");
                s.set(Voicing::of(name), 0.0, rate);
                assert!(s.is_flat());
            }
        }
    }

    #[test]
    fn dies_away_quickly() {
        let mut s = Shaper::default();
        s.set(Voicing::of("Topre"), 1.0, 48_000.0);
        let mut x = vec![0.0; 4800];
        x[0] = 1.0;
        s.run(&mut x, 1);
        let late: f32 = x[1440..].iter().map(|v| v.abs()).fold(0.0, f32::max);
        assert!(late < 0.0005, "{late} after 30 ms");
    }
}
