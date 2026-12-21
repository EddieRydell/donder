//! Beat This! inference. The distributed network consumes log-mels, not PCM.
use crate::{Error, FEATURE_RATE, Song, spectrum};
use tract_onnx::prelude::*;

const RATE: u32 = 22_050;
const FFT: usize = 1024;
const MELS: usize = 128;
const WINDOW: usize = 1500;
const BORDER: usize = 6;
const STRIDE: usize = WINDOW - 2 * BORDER;
const NETWORK: &[u8] = include_bytes!("../models/beat_this_small0.onnx");

#[derive(Debug, Clone, PartialEq)]
pub struct Beats {
    /// Times from the start of the recording in seconds.
    pub beats: Vec<f32>,
    /// Sorted, unique subset of the beats.
    pub downbeats: Vec<f32>,
}

// Slaney is linear below 1 kHz and logarithmic above it. The triangles
// have unit peak; there is no area normalization.
fn filters() -> Vec<Vec<(usize, f32)>> {
    let linear = 1000. / 15.;
    let step = 6.4f32.ln() / 27.;
    let min = 30. / linear;
    let max = 15. + 11f32.ln() / step;
    let edges: Vec<_> = (0..MELS + 2)
        .map(|i| {
            let mel = min + (max - min) * i as f32 / (MELS + 1) as f32;
            if mel < 15. {
                linear * mel
            } else {
                1000. * ((mel - 15.) * step).exp()
            }
        })
        .collect();
    edges
        .windows(3)
        .map(|e| {
            (0..=FFT / 2)
                .filter_map(|i| {
                    let f = i as f32 * RATE as f32 / FFT as f32;
                    let w = ((f - e[0]) / (e[1] - e[0])).min((e[2] - f) / (e[2] - e[1]));
                    (w > 0.).then_some((i, w / (FFT as f32).sqrt()))
                })
                .collect()
        })
        .collect()
}

fn predict(input: &[f32]) -> TractResult<[Vec<f32>; 2]> {
    let shape = [1, WINDOW, MELS];
    let network = tract_onnx::onnx()
        .model_for_read(&mut std::io::Cursor::new(NETWORK))?
        .with_input_fact(0, f32::fact(shape).into())?
        .into_optimized()?
        .into_runnable()?;
    let count = input.len() / MELS;
    let mut logits = [Vec::with_capacity(count), Vec::with_capacity(count)];
    let mut block = vec![0.; WINDOW * MELS];
    for base in (0..count).step_by(STRIDE) {
        let start = base.saturating_sub(BORDER);
        let end = (base + STRIDE + BORDER).min(count);
        let offset = (BORDER - (base - start)) * MELS;
        block.fill(0.);
        block[offset..offset + (end - start) * MELS]
            .copy_from_slice(&input[start * MELS..end * MELS]);
        let data = Tensor::from_shape(&shape, &block)?;
        let output = network.run(tvec!(data.into()))?;
        for (channel, values) in logits.iter_mut().enumerate() {
            let view = output[channel].to_plain_array_view::<f32>()?;
            values.extend(
                view.iter()
                    .skip(BORDER)
                    .take(STRIDE.min(count - base))
                    .copied(),
            );
        }
    }
    Ok(logits)
}

fn peaks(logits: &[f32]) -> Vec<f32> {
    let maxima = logits
        .iter()
        .enumerate()
        .filter(|&(i, &v)| {
            v > 0.
                && logits[i.saturating_sub(3)..(i + 4).min(logits.len())]
                    .iter()
                    .all(|&x| x <= v)
        })
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    maxima
        .chunk_by(|a, b| *b == *a + 1)
        .map(|cluster| (cluster[0] + cluster[cluster.len() - 1]) as f32 / (2 * FEATURE_RATE) as f32)
        .collect()
}

fn align([beat, downbeat]: [Vec<f32>; 2]) -> Beats {
    let beats = peaks(&beat);
    let mut downbeats = Vec::new();
    for at in peaks(&downbeat) {
        let i = beats.partition_point(|&x| x < at);
        let Some(&time) = beats[i.saturating_sub(1)..(i + 1).min(beats.len())]
            .iter()
            .min_by(|&a, &b| (*a - at).abs().total_cmp(&(*b - at).abs()))
        else {
            continue;
        };
        if downbeats.last() != Some(&time) {
            downbeats.push(time)
        }
    }
    Beats { beats, downbeats }
}
impl Song {
    pub fn beats(&self) -> Result<Beats, Error> {
        let input = self.resample(RATE)?;
        if input.is_empty() {
            return Err(Error::Decode("recording too short".into()));
        }
        let filters = filters();
        let count = input.len() / 441 + 1;
        let mut features = Vec::with_capacity(count * MELS);
        spectrum::frames(&input, RATE, FFT, count, |spectrum| {
            for band in &filters {
                let magnitude = band.iter().map(|&(i, w)| spectrum[i] * w).sum::<f32>();
                features.push((1000. * magnitude).ln_1p());
            }
        });
        predict(&features)
            .map(align)
            .map_err(|error| Error::Model(format!("{error:#}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adjacent_peaks_and_duplicate_downbeats() {
        let mut beats = vec![-1.; 30];
        beats[5..8].fill(1.);
        beats[10] = 0.7;
        beats[25] = 1.;
        let mut downbeats = vec![-1.; 30];
        for i in [1, 9, 27] {
            downbeats[i] = 1.;
        }
        let result = align([beats, downbeats]);
        assert_eq!(result.beats, [0.12, 0.5]);
        assert_eq!(result.beats, result.downbeats);
    }

    #[test]
    fn shipped_model_tracks_a_click_train() {
        let mono = (0..RATE * 12)
            .map(|t| {
                let j = (t % (RATE / 2)) as f32;
                (j * 0.2).sin() * (-j / 180.).exp()
            })
            .collect();
        let result = Song { mono, rate: RATE }.beats().unwrap();
        assert!(result.beats.len() > 8, "{result:?}");
        assert!(result.downbeats.iter().all(|v| result.beats.contains(v)));
    }
}
