//! What WeSpeaker hears: 80 log mel bands every 10 ms, computed as Kaldi does it (25 ms
//! Hamming window, 0.97 pre-emphasis, no dither), minus the mean of each band. A model gets
//! worse without a word when this differs from what it was trained on, so the tests compare
//! it with numbers from kaldi-native-fbank.

use std::f32::consts::PI;

pub(super) const BANDS: usize = 80;
const RATE: f32 = 16_000.0;
const WINDOW: usize = 400;
const STEP: usize = 160;
const FFT: usize = 512;

/// The bands of each frame, one frame after the other.
pub(super) fn fbank(samples: &[f32]) -> Vec<f32> {
    let frames = (samples.len() + STEP).saturating_sub(WINDOW) / STEP;
    let window: Vec<f32> = (0..WINDOW)
        .map(|n| 0.54 - 0.46 * (2.0 * PI * n as f32 / (WINDOW - 1) as f32).cos())
        .collect();
    let filters = filters();
    let mut bands = Vec::with_capacity(frames * BANDS);
    for frame in 0..frames {
        let frame = &samples[frame * STEP..][..WINDOW];
        // Kaldi works with 16 bit numbers.
        let mean = frame.iter().sum::<f32>() / WINDOW as f32;
        let centered = |n: usize| (frame[n] - mean) * 32_768.0;
        let mut re = [0.0; FFT];
        for n in 0..WINDOW {
            re[n] = (centered(n) - 0.97 * centered(n.saturating_sub(1))) * window[n];
        }
        let mut im = [0.0; FFT];
        fft(&mut re, &mut im);
        bands.extend(filters.iter().map(|(first, weights)| {
            let energy: f32 = weights
                .iter()
                .zip(*first..)
                .map(|(weight, bin)| weight * (re[bin] * re[bin] + im[bin] * im[bin]))
                .sum();
            energy.max(f32::EPSILON).ln()
        }));
    }
    for band in 0..BANDS {
        let mean = bands.iter().skip(band).step_by(BANDS).sum::<f32>() / frames.max(1) as f32;
        let values = bands.iter_mut().skip(band).step_by(BANDS);
        values.for_each(|value| *value -= mean);
    }
    bands
}

/// Triangles from 20 Hz to 8 kHz, evenly spaced in mel: the first bin, then the weights.
fn filters() -> Vec<(usize, Vec<f32>)> {
    let mel = |hz: f32| 1127.0 * (1.0 + hz / 700.0).ln();
    let (low, high) = (mel(20.0), mel(RATE / 2.0));
    let step = (high - low) / (BANDS + 1) as f32;
    (0..BANDS)
        .map(|band| {
            let left = low + band as f32 * step;
            let weight = |bin: usize| {
                let at = (mel(bin as f32 * RATE / FFT as f32) - left) / step;
                at.min(2.0 - at)
            };
            let first = (0..FFT / 2).find(|bin| weight(*bin) > 0.0).unwrap_or(0);
            let weights = (first..FFT / 2).map(weight).take_while(|w| *w > 0.0);
            (first, weights.collect())
        })
        .collect()
}

/// In place, radix 2.
fn fft(re: &mut [f32; FFT], im: &mut [f32; FFT]) {
    let bits = FFT.trailing_zeros();
    for n in 0..FFT {
        let other = n.reverse_bits() >> (usize::BITS - bits);
        if n < other {
            re.swap(n, other);
            im.swap(n, other);
        }
    }
    let mut half = 1;
    while half < FFT {
        for k in 0..half {
            let (sin, cos) = (-PI * k as f32 / half as f32).sin_cos();
            for a in (k..FFT).step_by(half * 2) {
                let b = a + half;
                let (x, y) = (re[b] * cos - im[b] * sin, re[b] * sin + im[b] * cos);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                (re[a], im[a]) = (re[a] + x, im[a] + y);
            }
        }
        half *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two tones that change, so that no band is constant.
    fn sound() -> Vec<f32> {
        (0..8_000)
            .map(|n| {
                let t = n as f32 / RATE;
                0.3 * (2.0 * PI * (200.0 + 900.0 * t) * t).sin()
                    + 0.1 * (2.0 * PI * 3_100.0 * t).sin() * t
            })
            .collect()
    }

    #[test]
    fn the_bands_are_those_of_kaldi() {
        let bands = fbank(&sound());
        assert_eq!(bands.len(), 48 * BANDS);
        for (frame, band, expected) in EXPECTED {
            let got = bands[frame * BANDS + band];
            assert!(
                (got - expected).abs() < 0.02,
                "{frame}/{band}: {got} {expected}"
            );
        }
    }

    #[test]
    fn too_little_sound_has_no_frame() {
        assert!(fbank(&[]).is_empty());
        assert!(fbank(&[0.1; WINDOW - 1]).is_empty());
        assert_eq!(fbank(&[0.1; WINDOW]).len(), BANDS);
    }

    /// kaldi-native-fbank 1.24, mean subtracted.
    const EXPECTED: [(usize, usize, f32); 12] = [
        (0, 0, 1.9902),
        (0, 11, -2.0928),
        (0, 40, -1.3690),
        (0, 79, -1.1617),
        (17, 0, 0.5758),
        (17, 11, -0.4905),
        (17, 40, -0.9046),
        (17, 79, 0.3915),
        (47, 0, 0.5969),
        (47, 11, -3.0189),
        (47, 40, 1.7238),
        (47, 79, 1.9395),
    ];
}
