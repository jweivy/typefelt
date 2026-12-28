//! Finds the actual key press and key release inside a recording and trims them for playback.
//!
//! Recordings usually open with 20 to 40 ms of the finger landing on the cap. Played as they are, that
//! is delay the listener feels, so the press is cut to start where the switch bottoms out.

use std::ops::Range;

/// Where the two sounds are, in frames.
#[derive(Clone, Debug, PartialEq)]
pub struct Cut {
    pub press: Range<usize>,
    pub release: Option<Range<usize>>,
}

/// The release cannot be closer to the press than this.
const APART_MS: usize = 45;

/// One-pole high-pass, run in place. Two passes give 12 dB per octave.
pub fn high_pass(x: &mut [f32], hz: f32, rate: f32) {
    let a = (-2.0 * std::f32::consts::PI * hz / rate).exp();
    for _ in 0..2 {
        let (mut px, mut py) = (0.0, 0.0);
        for v in x.iter_mut() {
            let y = a * (py + *v - px);
            px = *v;
            py = y;
            *v = y;
        }
    }
}

/// Level of each millisecond, ignoring rumble.
fn envelope(x: &[f32], rate: u32) -> Vec<f32> {
    let mut h = x.to_vec();
    high_pass(&mut h, 120.0, rate as f32);
    h.chunks((rate / 1000).max(1) as usize).map(|c| (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt()).collect()
}

fn loudest(e: &[f32], r: Range<usize>) -> usize {
    r.clone().max_by(|&a, &b| e[a].total_cmp(&e[b])).unwrap_or(r.start)
}

/// The first millisecond of the burst that peaks at `peak`. An earlier burst up to 22 ms before it
/// counts as part of it only if it is nearly as strong, like the click of a clicky switch.
fn onset(e: &[f32], peak: usize, floor: usize) -> usize {
    let from = peak.saturating_sub(22).max(floor);
    let mut i = (from..=peak).find(|&i| e[i] >= 0.45 * e[peak]).unwrap_or(peak);
    // Include the start of its rise.
    while i > from && peak - i < 24 && e[i - 1] < e[i] && e[i - 1] > 0.12 * e[peak] {
        i -= 1;
    }
    i
}

/// Splits one recorded keystroke. `None` if there is nothing audible in it.
pub fn cut(x: &[f32], rate: u32) -> Option<Cut> {
    let ms = (rate / 1000).max(1) as usize;
    let e = envelope(x, rate);
    let top = e.iter().copied().fold(0.0, f32::max);
    if top < 1e-4 {
        return None;
    }
    // The press is the loudest thing near the start. If the start is nearly silent, it comes later.
    let near = e.len().min(85);
    let mut peak = loudest(&e, 0..near);
    if e[peak] < 0.12 * top {
        peak = loudest(&e, 0..e.len());
    }
    let start = onset(&e, peak, 0);

    // A second burst that stands well clear of the press's own decay is the key coming back up.
    let release = (peak + APART_MS < e.len()).then(|| {
        let r = loudest(&e, peak + APART_MS..e.len());
        // Quietest stretch between the two. The press ends there: what follows is the finger lifting.
        let calm = |i: usize| (e[i - 1] + e[i] + e[i + 1]) / 3.0;
        let dip = (peak + 1..r).map(calm).fold(f32::MAX, f32::min).max(1e-5);
        let quiet = (peak + 1..r).find(|&i| calm(i) <= 1.5 * dip).unwrap_or(r);
        (e[r] > 4.0 * dip && e[r] > 0.03 * e[peak]).then(|| (quiet, onset(&e, r, quiet)))
    });
    let release = release.flatten();

    let ends = |from: usize, to: usize| {
        let local = e[from..to].iter().copied().fold(0.0, f32::max);
        // Up to the last millisecond above -46 dB of the burst, plus a little for the fade.
        let last = (from..to).rev().find(|&i| e[i] > 0.005 * local).unwrap_or(to - 1);
        (last + 4).min(to)
    };
    let frames = |a: usize, b: usize| (a * ms).saturating_sub(ms)..(b * ms).min(x.len());
    let press_end = release.map_or(e.len(), |(quiet, _)| (quiet + 6).max(start + 1).min(e.len()));
    Some(Cut { press: frames(start, ends(start, press_end)), release: release.map(|(_, r)| frames(r, ends(r, e.len()))) })
}

/// Copies a piece out with a short fade at each end so that it cannot click.
pub fn piece(x: &[f32], r: Range<usize>, rate: u32) -> Vec<f32> {
    let ms = rate as f32 / 1000.0;
    let mut v = x[r].to_vec();
    let (fade_in, fade_out) = (0.7 * ms, 12.0 * ms);
    let n = v.len();
    for (i, s) in v.iter_mut().enumerate() {
        let a = (i as f32 / fade_in).min(1.0);
        let b = ((n - 1 - i) as f32 / fade_out).min(1.0);
        *s *= a * (0.5 - 0.5 * (std::f32::consts::PI * b).cos());
    }
    v
}

/// How loud a short sound seems: the level of its strongest 20 ms, with rumble discounted.
pub fn loudness(x: &[f32], rate: u32) -> f32 {
    let mut h = x.to_vec();
    high_pass(&mut h, 250.0, rate as f32);
    let win = (rate as usize / 50).max(1);
    let total: Vec<f32> = h.chunks(win / 4).map(|c| c.iter().map(|v| v * v).sum::<f32>()).collect();
    let best = if total.len() < 4 { total.iter().sum::<f32>() } else { total.windows(4).map(|w| w.iter().sum::<f32>()).fold(0.0, f32::max) };
    (best / win as f32).sqrt()
}

pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |p, v| p.max(v.abs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// Bursts of decaying noise: (start in ms, level, decay time in ms).
    fn recording(len_ms: usize, bursts: &[(f32, f32, f32)]) -> Vec<f32> {
        let mut seed = 7u32;
        (0..len_ms * 48)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 8) as f32 / (1 << 23) as f32 - 1.0;
                let t = i as f32 / 48.0;
                noise * (0.0001 + bursts.iter().filter(|b| t >= b.0).map(|b| b.1 * (-(t - b.0) / b.2).exp()).sum::<f32>())
            })
            .collect()
    }

    fn ms(r: &Range<usize>) -> (f32, f32) {
        (r.start as f32 / 48.0, r.end as f32 / 48.0)
    }

    #[test]
    fn skips_the_finger_landing_and_finds_the_release() {
        let x = recording(230, &[(0.0, 0.05, 6.0), (31.0, 0.6, 9.0), (140.0, 0.25, 7.0)]);
        let c = cut(&x, RATE).unwrap();
        let (s, e) = ms(&c.press);
        assert!((29.0..=31.5).contains(&s), "press starts at {s} ms");
        assert!((60.0..=140.0).contains(&e), "press ends at {e} ms");
        let r = ms(&c.release.unwrap());
        assert!((138.0..=140.5).contains(&r.0), "release starts at {} ms", r.0);
        assert!(r.1 > 160.0);
    }

    #[test]
    fn a_louder_release_is_still_the_release() {
        let x = recording(230, &[(25.0, 0.3, 8.0), (130.0, 0.6, 8.0)]);
        let c = cut(&x, RATE).unwrap();
        assert!((23.0..=25.5).contains(&ms(&c.press).0));
        assert!((128.0..=130.5).contains(&ms(&c.release.unwrap()).0));
    }

    #[test]
    fn one_long_sound_is_not_split() {
        let c = cut(&recording(400, &[(3.0, 0.7, 60.0)]), RATE).unwrap();
        assert_eq!(c.release, None);
        assert!(ms(&c.press).1 > 250.0);
    }

    #[test]
    fn silence_and_scraps() {
        assert_eq!(cut(&[], RATE), None);
        assert_eq!(cut(&vec![0.0; 9600], RATE), None);
        // Very short input must not panic.
        for n in [1, 10, 47, 48, 49, 500] {
            let _ = cut(&vec![0.5; n], RATE);
        }
    }

    #[test]
    fn pieces_start_and_end_at_zero() {
        let x = vec![0.8; 4800];
        let p = piece(&x, 0..4800, RATE);
        assert!(p[0] == 0.0 && p[4799] == 0.0 && p[2400] == 0.8);
        assert!(p.windows(2).all(|w| (w[1] - w[0]).abs() < 0.03));
        let _ = piece(&x, 5..6, RATE);
        assert!(piece(&x, 5..5, RATE).is_empty());
    }

    #[test]
    fn loudness_ignores_rumble() {
        let tone = |hz: f32| (0..4800).map(|i| (i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin()).collect::<Vec<_>>();
        assert!(loudness(&tone(1000.0), RATE) > 10.0 * loudness(&tone(40.0), RATE));
        assert!((loudness(&tone(4000.0), RATE) - 0.7).abs() < 0.05);
    }

    #[test]
    fn odd_audio_never_panics() {
        let mut seed = 5u32;
        let mut any = |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % n
        };
        for round in 0..3000 {
            // Mostly short, sometimes empty, with bursts anywhere, including at the very ends.
            let n = [any(60), any(3000), any(30_000)][round % 3] as usize;
            let mut x = vec![0f32; n];
            for _ in 0..any(4) {
                let (at, level, decay) = (any(n as u32 + 1) as usize, any(200) as f32 / 100.0, 1.0 + any(900) as f32);
                for (i, v) in x[at..].iter_mut().enumerate() {
                    *v += level * (-(i as f32) / decay).exp() * (any(2001) as f32 / 1000.0 - 1.0);
                }
            }
            if let Some(c) = cut(&x, 48_000) {
                assert!(c.press.start <= c.press.end && c.press.end <= n, "{:?} of {n}", c.press);
                piece(&x, c.press, 48_000);
                if let Some(r) = c.release {
                    assert!(r.start <= r.end && r.end <= n, "{r:?} of {n}");
                    piece(&x, r, 48_000);
                }
            }
        }
    }
}
