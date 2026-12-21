use crate::{Error, Song};
use realfft::RealFftPlanner;
use std::f32::consts::TAU;

pub const FEATURE_RATE: u32 = 50;

/// Centered, periodic Hann with reflected edges. Use rational hop positions
/// so recordings whose rate is not divisible by 50 never accumulate drift.
pub(super) fn frames(
    input: &[f32],
    rate: u32,
    n: usize,
    count: usize,
    mut emit: impl FnMut(&[f32]),
) {
    let period = (2 * input.len().saturating_sub(1)).max(1) as isize;
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(n);
    let mut scratch = fft.make_scratch_vec();
    let mut frame = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let mut amplitudes = vec![0.; spectrum.len()];
    let window: Vec<_> = (0..n)
        .map(|i| 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos())
        .collect();
    for t in 0..count {
        let center = (t * rate as usize / FEATURE_RATE as usize) as isize;
        for (j, v) in frame.iter_mut().enumerate() {
            let pos = (center + j as isize - (n / 2) as isize).rem_euclid(period);
            *v = input[pos.min(period - pos) as usize] * window[j];
        }
        fft.process_with_scratch(&mut frame, &mut spectrum, &mut scratch)
            .expect("FFT buffers from plan");
        for (v, c) in amplitudes.iter_mut().zip(&spectrum) {
            *v = c.norm()
        }
        emit(&amplitudes);
    }
}

fn smooth(data: &mut [f32], width: usize, attack: f32, release: f32) {
    let coefficient = |seconds: f32| {
        if seconds == 0. {
            1.
        } else {
            -(-1. / (FEATURE_RATE as f32 * seconds)).exp_m1()
        }
    };
    let up = coefficient(attack);
    let down = coefficient(release);
    let mut state = vec![0.; width];
    for frame in data.chunks_exact_mut(width) {
        for (x, s) in frame.iter_mut().zip(&mut state) {
            *s += (*x - *s) * if *x > *s { up } else { down };
            *x = *s;
        }
    }
}
fn valid(time: f32) -> bool {
    time >= 0. && time.is_finite()
}

impl Song {
    /// Vertical power overlap handles narrow pitch bins at low frequencies.
    /// Parseval's identity with Hann energy 3N/8 gives raw RMS at full bandwidth.
    fn power(&self, edges: &[f32]) -> Vec<f32> {
        let n = ((self.rate as usize / 20).next_power_of_two()).max(64);
        let df = self.rate as f32 / n as f32;
        let count = (self.mono.len() * FEATURE_RATE as usize).div_ceil(self.rate as usize);
        let mut result = Vec::with_capacity(count * (edges.len() - 1));
        let mut weights = Vec::new();
        for band in edges.windows(2) {
            let mut factors = Vec::new();
            for i in 0..=n / 2 {
                let lo = (i as f32 - 0.5).max(0.) * df;
                let hi = (i as f32 + 0.5).min(n as f32 * 0.5) * df;
                let span = band[1].min(hi) - band[0].max(lo);
                if span > 0. {
                    factors.push((i, 2. * span / df))
                }
            }
            weights.push(factors);
        }
        let scale = 1. / (0.375 * n as f32 * n as f32);
        frames(&self.mono, self.rate, n, count, |spectrum| {
            for band in &weights {
                let energy = band
                    .iter()
                    .map(|&(i, w)| spectrum[i] * spectrum[i] * w)
                    .sum::<f32>();
                result.push((energy * scale).sqrt());
            }
        });
        result
    }
    /// Raw, smoothed mono RMS for the entire recording. Normalize only after
    /// choosing a window when each clip has its own peak.
    pub fn rms(&self, low: f32, high: f32, attack: f32, release: f32) -> Result<Vec<f32>, Error> {
        if !low.is_finite() || !high.is_finite() || low >= high || !valid(attack) || !valid(release)
        {
            return Err(Error::Settings);
        }
        let mut levels = self.power(&[low, high]);
        smooth(&mut levels, 1, attack, release);
        Ok(levels)
    }

    /// Frame-major pitch bands on a common 60 dB scale.
    pub fn bands(&self, count: u8, attack: f32, release: f32) -> Result<Vec<f32>, Error> {
        if !(1..=128).contains(&count) || !valid(attack) || !valid(release) {
            return Err(Error::Settings);
        }
        let edges: Vec<_> = (0..=count)
            .map(|i| 30. * (16_000f32 / 30.).powf(i as f32 / count as f32))
            .collect();
        let mut data = self.power(&edges);
        let peak = data.iter().copied().fold(0., f32::max);
        if peak > 0. {
            for value in &mut data {
                *value = (1. + (*value / peak).log10() / 3.).clamp(0., 1.)
            }
        }
        smooth(&mut data, count as usize, attack, release);
        Ok(data)
    }
}
