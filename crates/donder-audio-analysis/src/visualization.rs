//! Fast, multi-resolution waveform and spectrogram pyramids for sequence timeline rendering.
//!
//! Both pyramids store compact mipmapped binary payloads so zooming, scrolling, and resizing
//! never recompute FFTs or scan raw PCM on the frontend.

use std::f64::consts::PI;

use rayon::prelude::*;
use realfft::RealFftPlanner;

use crate::AnalysisError;

/// Waveform peak resolution at mip level 0 (1 ms per bucket).
const WAVEFORM_BUCKETS_PER_SECOND: u32 = 1000;
/// Stop generating coarser waveform mip levels once columns fit in a small strip.
const WAVEFORM_MIN_MIP_COLUMNS: usize = 256;

/// Target spectrogram time resolution at mip level 0 (4 ms per column).
const SPECTROGRAM_TARGET_COLS_PER_SECOND: f64 = 250.0;
/// Cap base columns so even very long tracks stay bounded in memory (~38 MB L0).
const SPECTROGRAM_MAX_BASE_COLUMNS: usize = 150_000;
/// Number of logarithmically spaced frequency rows in the spectrogram.
const SPECTROGRAM_BINS: usize = 256;
/// Stop generating coarser spectrogram mip levels once columns fit cleanly on screen.
const SPECTROGRAM_MIN_MIP_COLUMNS: usize = 512;

const SPECTROGRAM_MIN_HZ: f64 = 30.0;
const SPECTROGRAM_MAX_HZ: f64 = 18_000.0;

/// Multi-resolution FFT sizes for the 3 frequency bands:
/// - Low band runs on 4x-decimated audio with 2048-pt FFT (= 8192-pt effective resolution).
/// - Mid band runs at native rate with 2048-pt FFT.
/// - High band runs at native rate with 512-pt FFT for sharp transients.
const LOW_DECIMATION: usize = 4;
const LOW_FFT_SIZE: usize = 2048;
const MID_FFT_SIZE: usize = 2048;
const HIGH_FFT_SIZE: usize = 512;

/// Frequency crossover ranges (Hz) between low/mid and mid/high bands.
const LOW_MID_CROSSOVER_START_HZ: f64 = 220.0;
const LOW_MID_CROSSOVER_END_HZ: f64 = 380.0;
const MID_HIGH_CROSSOVER_START_HZ: f64 = 1200.0;
const MID_HIGH_CROSSOVER_END_HZ: f64 = 2200.0;

/// Gentle perceptual tilt (+3.5 dB/octave around 1 kHz) so bass and highs balance visually.
const SPECTRAL_TILT_DB_PER_OCTAVE: f32 = 3.5;
const SPECTRAL_TILT_REF_HZ: f64 = 1000.0;

/// Dynamic range mapped into `0..=255` below the song's adaptive peak.
const SPECTROGRAM_DYNAMIC_RANGE_DB: f32 = 76.0;
const SPECTROGRAM_HEADROOM_DB: f32 = 2.0;
const SPECTROGRAM_FLOOR_EPSILON: f32 = 1e-7;
const SPECTROGRAM_SILENCE_PEAK_DB: f32 = -100.0;

/// Number of columns sampled across the track to estimate the 99.5th-percentile dB ceiling.
const PEAK_SAMPLE_COLUMNS: usize = 2048;
const HIST_MIN_DB: f32 = -140.0;
const HIST_MAX_DB: f32 = 20.0;
const HIST_BINS: usize = 1600;

/// Binary waveform pyramid payload (`DWAV` v1).
#[derive(Clone, Debug)]
pub struct WaveformPyramid {
    pub duration_seconds: f64,
    pub bytes: Vec<u8>,
}

/// Binary spectrogram pyramid payload (`DSPC` v1).
#[derive(Clone, Debug)]
pub struct SpectrogramPyramid {
    pub duration_seconds: f64,
    pub bytes: Vec<u8>,
}

/// Build a min/max peak mipmap pyramid from mono PCM samples in `[-1, 1]`.
pub fn build_waveform_pyramid(mono: &[f32], sample_rate: u32) -> WaveformPyramid {
    if mono.is_empty() || sample_rate == 0 {
        return WaveformPyramid {
            duration_seconds: 0.0,
            bytes: encode_waveform(0.0, WAVEFORM_BUCKETS_PER_SECOND, &[]),
        };
    }

    let duration_seconds = mono.len() as f64 / f64::from(sample_rate);
    let base_columns =
        ((duration_seconds * f64::from(WAVEFORM_BUCKETS_PER_SECOND)).ceil() as usize).max(1);
    let rate = u64::from(sample_rate);
    let bps = u64::from(WAVEFORM_BUCKETS_PER_SECOND);
    let sample_count = mono.len();

    let mut base = vec![0u8; base_columns * 2];
    base.par_chunks_mut(2048)
        .enumerate()
        .for_each(|(chunk_index, chunk)| {
            let first_col = chunk_index * 1024;
            for (offset, pair) in chunk.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let col = (first_col + offset) as u64;
                let start = ((col * rate) / bps) as usize;
                let end = ((((col + 1) * rate).div_ceil(bps)) as usize).min(sample_count);
                if start >= sample_count {
                    pair[0] = 0;
                    pair[1] = 0;
                    continue;
                }
                let slice_end = end.max(start + 1).min(sample_count);
                let mut min_v = f32::INFINITY;
                let mut max_v = f32::NEG_INFINITY;
                for &sample in &mono[start..slice_end] {
                    if sample < min_v {
                        min_v = sample;
                    }
                    if sample > max_v {
                        max_v = sample;
                    }
                }
                let min_q = (min_v.clamp(-1.0, 1.0) * 127.0).round() as i8;
                let max_q = (max_v.clamp(-1.0, 1.0) * 127.0).round() as i8;
                pair[0] = min_q as u8;
                pair[1] = max_q as u8;
            }
        });

    let mut levels: Vec<(u32, Vec<u8>)> = Vec::new();
    levels.push((base_columns as u32, base));

    while let Some(&(prev_cols, _)) = levels.last() {
        let prev_cols_usize = prev_cols as usize;
        if prev_cols_usize <= WAVEFORM_MIN_MIP_COLUMNS {
            break;
        }
        let next_cols = prev_cols_usize.div_ceil(2);
        let prev = match levels.last() {
            Some((_, data)) => data,
            None => break,
        };
        let mut next = vec![0u8; next_cols * 2];
        for col in 0..next_cols {
            let left = col * 2;
            let right = (left + 1).min(prev_cols_usize - 1);
            let l_min = prev[left * 2] as i8;
            let l_max = prev[left * 2 + 1] as i8;
            let r_min = prev[right * 2] as i8;
            let r_max = prev[right * 2 + 1] as i8;
            next[col * 2] = l_min.min(r_min) as u8;
            next[col * 2 + 1] = l_max.max(r_max) as u8;
        }
        levels.push((next_cols as u32, next));
    }

    let bytes = encode_waveform(duration_seconds, WAVEFORM_BUCKETS_PER_SECOND, &levels);
    WaveformPyramid {
        duration_seconds,
        bytes,
    }
}

fn encode_waveform(
    duration_seconds: f64,
    buckets_per_second: u32,
    levels: &[(u32, Vec<u8>)],
) -> Vec<u8> {
    let header_size = 24 + levels.len() * 8;
    let payload_size: usize = levels.iter().map(|(_, data)| data.len()).sum();
    let mut out = Vec::with_capacity(header_size + payload_size);
    out.extend_from_slice(b"DWAV");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&duration_seconds.to_le_bytes());
    out.extend_from_slice(&buckets_per_second.to_le_bytes());
    out.extend_from_slice(&(levels.len() as u32).to_le_bytes());
    let mut offset = header_size as u32;
    for (cols, data) in levels {
        out.extend_from_slice(&cols.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset = offset.saturating_add(data.len() as u32);
    }
    for (_, data) in levels {
        out.extend_from_slice(data);
    }
    out
}

#[derive(Clone, Copy)]
struct BandBinMap {
    start: usize,
    end: usize,
    frac: f32,
    interpolate: bool,
}

struct RowPlan {
    low_weight: f32,
    mid_weight: f32,
    high_weight: f32,
    tilt_db: f32,
    low_map: BandBinMap,
    mid_map: BandBinMap,
    high_map: BandBinMap,
}

struct BandSlice {
    /// Output row indices covered by this band.
    rows: Vec<usize>,
    /// Columns computed for this band (`cols * rows.len()` linear magnitudes).
    cols: usize,
    /// `data[col * rows.len() + local_row]`.
    data: Vec<f32>,
}

/// Build a multi-resolution log-frequency spectrogram pyramid from mono PCM in `[-1, 1]`.
pub fn build_spectrogram_pyramid(
    mono: &[f32],
    sample_rate: u32,
) -> Result<SpectrogramPyramid, AnalysisError> {
    if mono.is_empty() || sample_rate == 0 {
        return Ok(SpectrogramPyramid {
            duration_seconds: 0.0,
            bytes: encode_spectrogram(
                0.0,
                SPECTROGRAM_TARGET_COLS_PER_SECOND as f32,
                SPECTROGRAM_BINS as u32,
                &[],
            ),
        });
    }

    let fs = f64::from(sample_rate);
    let duration_seconds = mono.len() as f64 / fs;
    let raw_cols = (duration_seconds * SPECTROGRAM_TARGET_COLS_PER_SECOND).ceil() as usize;
    let base_cols = raw_cols.clamp(1, SPECTROGRAM_MAX_BASE_COLUMNS);
    let base_cols_per_second = if raw_cols > SPECTROGRAM_MAX_BASE_COLUMNS && duration_seconds > 0.0
    {
        base_cols as f64 / duration_seconds
    } else {
        SPECTROGRAM_TARGET_COLS_PER_SECOND
    };

    let nyquist = fs * 0.5;
    let max_hz = nyquist.clamp(2.0, SPECTROGRAM_MAX_HZ);
    let min_hz = SPECTROGRAM_MIN_HZ.min(max_hz * 0.25).max(1.0);

    let decimate_low = sample_rate > 16_000;
    let low_signal_owned: Vec<f32>;
    let (low_signal, low_fs): (&[f32], f64) = if decimate_low {
        low_signal_owned = decimate_by_4(mono);
        (&low_signal_owned, fs / LOW_DECIMATION as f64)
    } else {
        (mono, fs)
    };

    let row_plans = build_row_plans(min_hz, max_hz, low_fs, fs);

    // Low band runs at 1/4 the base time rate (16 ms hop), mid at 1/2 (8 ms hop), high at 1x (4 ms hop).
    let low_cols = base_cols.div_ceil(4).max(1);
    let mid_cols = base_cols.div_ceil(2).max(1);

    let low_rows: Vec<usize> = row_plans
        .iter()
        .enumerate()
        .filter_map(|(r, p)| (p.low_weight > 0.0).then_some(r))
        .collect();
    let mid_rows: Vec<usize> = row_plans
        .iter()
        .enumerate()
        .filter_map(|(r, p)| (p.mid_weight > 0.0).then_some(r))
        .collect();
    let high_rows: Vec<usize> = row_plans
        .iter()
        .enumerate()
        .filter_map(|(r, p)| (p.high_weight > 0.0).then_some(r))
        .collect();

    let low_maps: Vec<BandBinMap> = low_rows.iter().map(|&r| row_plans[r].low_map).collect();
    let mid_maps: Vec<BandBinMap> = mid_rows.iter().map(|&r| row_plans[r].mid_map).collect();
    let high_maps: Vec<BandBinMap> = high_rows.iter().map(|&r| row_plans[r].high_map).collect();

    // Compute low and mid band grids across all cores.
    let low_band = compute_band_grid(
        low_signal,
        low_fs,
        LOW_FFT_SIZE,
        low_cols,
        base_cols_per_second / 4.0,
        &low_rows,
        &low_maps,
    )?;
    let mid_band = compute_band_grid(
        mono,
        fs,
        MID_FFT_SIZE,
        mid_cols,
        base_cols_per_second / 2.0,
        &mid_rows,
        &mid_maps,
    )?;

    // Build reverse lookup: output row -> local index in low_band / mid_band / high_band.
    let mut low_row_slot = [usize::MAX; SPECTROGRAM_BINS];
    for (local, &row) in low_band.rows.iter().enumerate() {
        low_row_slot[row] = local;
    }
    let mut mid_row_slot = [usize::MAX; SPECTROGRAM_BINS];
    for (local, &row) in mid_band.rows.iter().enumerate() {
        mid_row_slot[row] = local;
    }

    let high_window = blackman_harris_window(HIGH_FFT_SIZE);
    let high_inv_gain = 2.0 / high_window.iter().copied().sum::<f32>();
    let high_fft = RealFftPlanner::<f32>::new().plan_fft_forward(HIGH_FFT_SIZE);

    // Estimate 99.5th-percentile peak dB across a fast sampled subset of columns.
    let peak_db = estimate_peak_db(
        mono,
        fs,
        base_cols,
        base_cols_per_second,
        &row_plans,
        &low_band,
        &mid_band,
        &low_row_slot,
        &mid_row_slot,
        &high_rows,
        &high_maps,
        &high_window,
        high_inv_gain,
        &high_fft,
    )?;

    let ceiling_db = peak_db + SPECTROGRAM_HEADROOM_DB;
    let floor_db = ceiling_db - SPECTROGRAM_DYNAMIC_RANGE_DB;
    let inv_range = 1.0 / SPECTROGRAM_DYNAMIC_RANGE_DB;
    let silent = peak_db <= SPECTROGRAM_SILENCE_PEAK_DB;

    // Final parallel pass: compute high-band 512-pt FFT per base column, blend low/mid/high,
    // apply spectral tilt + perceptual dB scaling, and write directly into L0 u8 bytes.
    let mut base_level = vec![0u8; base_cols * SPECTROGRAM_BINS];
    if !silent {
        let low_row_count = low_band.rows.len();
        let mid_row_count = mid_band.rows.len();
        let high_half = HIGH_FFT_SIZE / 2;
        let bins = HIGH_FFT_SIZE / 2 + 1;

        base_level
            .par_chunks_mut(SPECTROGRAM_BINS)
            .enumerate()
            .try_for_each_init(
                || {
                    (
                        high_fft.make_input_vec(),
                        high_fft.make_output_vec(),
                        high_fft.make_scratch_vec(),
                        vec![0.0f32; bins],
                        vec![0.0f32; high_rows.len()],
                    )
                },
                |(fft_in, fft_out, scratch, mags, high_vals),
                 (col, out_col)|
                 -> Result<(), AnalysisError> {
                    let time_s = (col as f64 + 0.5) / base_cols_per_second;
                    let center = (time_s * fs).round() as isize;
                    fill_windowed_frame(mono, center - high_half as isize, &high_window, fft_in);
                    high_fft
                        .process_with_scratch(fft_in, fft_out, scratch)
                        .map_err(|error| AnalysisError::Spectrogram(error.to_string()))?;
                    for (dst, c) in mags.iter_mut().zip(fft_out.iter()) {
                        *dst = c.norm() * high_inv_gain;
                    }
                    for (dst, &map) in high_vals.iter_mut().zip(high_maps.iter()) {
                        *dst = sample_band_mag(mags, map);
                    }

                    let (low_c0, low_c1, low_t) = interp_column(col, 4, low_band.cols);
                    let (mid_c0, mid_c1, mid_t) = interp_column(col, 2, mid_band.cols);
                    let low_base0 = low_c0 * low_row_count;
                    let low_base1 = low_c1 * low_row_count;
                    let mid_base0 = mid_c0 * mid_row_count;
                    let mid_base1 = mid_c1 * mid_row_count;

                    let mut high_cursor = 0usize;
                    for (row, (dst, plan)) in out_col.iter_mut().zip(row_plans.iter()).enumerate() {
                        let mut mag = 0.0f32;
                        if plan.low_weight > 0.0 {
                            let slot = low_row_slot[row];
                            let v0 = low_band.data[low_base0 + slot];
                            let v1 = low_band.data[low_base1 + slot];
                            mag += plan.low_weight * (v0 + (v1 - v0) * low_t);
                        }
                        if plan.mid_weight > 0.0 {
                            let slot = mid_row_slot[row];
                            let v0 = mid_band.data[mid_base0 + slot];
                            let v1 = mid_band.data[mid_base1 + slot];
                            mag += plan.mid_weight * (v0 + (v1 - v0) * mid_t);
                        }
                        if plan.high_weight > 0.0 {
                            mag += plan.high_weight * high_vals[high_cursor];
                            high_cursor += 1;
                        }
                        let db = 20.0 * mag.max(SPECTROGRAM_FLOOR_EPSILON).log10() + plan.tilt_db;
                        let norm = ((db - floor_db) * inv_range).clamp(0.0, 1.0);
                        *dst = (norm * 255.0 + 0.5) as u8;
                    }
                    Ok(())
                },
            )?;
    }

    // Build horizontal max-pooled mipmap levels so sharp transients never wash out when zoomed out.
    let mut levels: Vec<(u32, Vec<u8>)> = Vec::new();
    levels.push((base_cols as u32, base_level));

    while let Some(&(prev_cols, _)) = levels.last() {
        let prev_cols_usize = prev_cols as usize;
        if prev_cols_usize <= SPECTROGRAM_MIN_MIP_COLUMNS {
            break;
        }
        let next_cols = prev_cols_usize.div_ceil(2);
        let prev = match levels.last() {
            Some((_, data)) => data,
            None => break,
        };
        let mut next = vec![0u8; next_cols * SPECTROGRAM_BINS];
        next.par_chunks_mut(SPECTROGRAM_BINS)
            .enumerate()
            .for_each(|(col, dst)| {
                let left = col * 2;
                let right = (left + 1).min(prev_cols_usize - 1);
                let l_slice = &prev[left * SPECTROGRAM_BINS..(left + 1) * SPECTROGRAM_BINS];
                let r_slice = &prev[right * SPECTROGRAM_BINS..(right + 1) * SPECTROGRAM_BINS];
                for ((out, &a), &b) in dst.iter_mut().zip(l_slice).zip(r_slice) {
                    *out = a.max(b);
                }
            });
        levels.push((next_cols as u32, next));
    }

    let bytes = encode_spectrogram(
        duration_seconds,
        base_cols_per_second as f32,
        SPECTROGRAM_BINS as u32,
        &levels,
    );
    Ok(SpectrogramPyramid {
        duration_seconds,
        bytes,
    })
}

fn encode_spectrogram(
    duration_seconds: f64,
    base_cols_per_second: f32,
    bins: u32,
    levels: &[(u32, Vec<u8>)],
) -> Vec<u8> {
    let header_size = 28 + levels.len() * 8;
    let payload_size: usize = levels.iter().map(|(_, data)| data.len()).sum();
    let mut out = Vec::with_capacity(header_size + payload_size);
    out.extend_from_slice(b"DSPC");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&duration_seconds.to_le_bytes());
    out.extend_from_slice(&base_cols_per_second.to_le_bytes());
    out.extend_from_slice(&bins.to_le_bytes());
    out.extend_from_slice(&(levels.len() as u32).to_le_bytes());
    let mut offset = header_size as u32;
    for (cols, data) in levels {
        out.extend_from_slice(&cols.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset = offset.saturating_add(data.len() as u32);
    }
    for (_, data) in levels {
        out.extend_from_slice(data);
    }
    out
}

/// 4-term exact Blackman-Harris window (-92 dB sidelobe attenuation).
fn blackman_harris_window(size: usize) -> Vec<f32> {
    let denom = size as f64;
    (0..size)
        .map(|i| {
            let phase = 2.0 * PI * i as f64 / denom;
            let v = 0.35875 - 0.48829 * phase.cos() + 0.14128 * (2.0 * phase).cos()
                - 0.01168 * (3.0 * phase).cos();
            v as f32
        })
        .collect()
}

/// Low-pass filter and decimate by 4x using a 25-tap Blackman-windowed sinc FIR.
/// Cutoff is `0.10 * fs` (well above the 380 Hz low-band ceiling and cleanly below `fs / 8`).
fn decimate_by_4(mono: &[f32]) -> Vec<f32> {
    const TAPS: usize = 25;
    const HALF: isize = (TAPS / 2) as isize;
    const CUTOFF: f64 = 0.10;

    let mut kernel = [0.0f32; TAPS];
    let mut sum = 0.0f64;
    for (i, slot) in kernel.iter_mut().enumerate() {
        let n = i as isize - HALF;
        let sinc = if n == 0 {
            2.0 * CUTOFF
        } else {
            let x = 2.0 * PI * CUTOFF * n as f64;
            x.sin() / (PI * n as f64)
        };
        let phase = 2.0 * PI * i as f64 / (TAPS - 1) as f64;
        let window = 0.42 - 0.5 * phase.cos() + 0.08 * (2.0 * phase).cos();
        let coeff = sinc * window;
        *slot = coeff as f32;
        sum += coeff;
    }
    let norm = (1.0 / sum) as f32;
    for coeff in &mut kernel {
        *coeff *= norm;
    }

    let out_len = mono.len().div_ceil(LOW_DECIMATION);
    let len = mono.len();
    let mut out = vec![0.0f32; out_len];
    out.par_chunks_mut(4096)
        .enumerate()
        .for_each(|(chunk_idx, chunk)| {
            let base = chunk_idx * 4096;
            for (offset, dst) in chunk.iter_mut().enumerate() {
                let center = ((base + offset) * LOW_DECIMATION) as isize;
                let mut acc = 0.0f32;
                if center >= HALF && (center + HALF) < len as isize {
                    let start = (center - HALF) as usize;
                    let slice = &mono[start..start + TAPS];
                    for (&s, &k) in slice.iter().zip(kernel.iter()) {
                        acc += s * k;
                    }
                } else {
                    for (t, &k) in kernel.iter().enumerate() {
                        let idx = center + t as isize - HALF;
                        if idx >= 0 && (idx as usize) < len {
                            acc += mono[idx as usize] * k;
                        }
                    }
                }
                *dst = acc;
            }
        });
    out
}

fn build_row_plans(min_hz: f64, max_hz: f64, low_fs: f64, fs: f64) -> Vec<RowPlan> {
    let ratio = max_hz / min_hz;
    let inv_last = 1.0 / (SPECTROGRAM_BINS - 1) as f64;
    let low_bin_hz = low_fs / LOW_FFT_SIZE as f64;
    let mid_bin_hz = fs / MID_FFT_SIZE as f64;
    let high_bin_hz = fs / HIGH_FFT_SIZE as f64;
    let low_max_bin = LOW_FFT_SIZE / 2;
    let mid_max_bin = MID_FFT_SIZE / 2;
    let high_max_bin = HIGH_FFT_SIZE / 2;

    (0..SPECTROGRAM_BINS)
        .map(|r| {
            let t = r as f64 * inv_last;
            let f_center = min_hz * ratio.powf(t);
            let f_lo = min_hz * ratio.powf(((r as f64 - 0.5) * inv_last).max(0.0));
            let f_hi = min_hz * ratio.powf(((r as f64 + 0.5) * inv_last).min(1.0));

            let (low_weight, mid_weight, high_weight) = band_weights(f_center);
            let tilt_db =
                SPECTRAL_TILT_DB_PER_OCTAVE * (f_center / SPECTRAL_TILT_REF_HZ).log2() as f32;

            RowPlan {
                low_weight,
                mid_weight,
                high_weight,
                tilt_db,
                low_map: build_bin_map(f_lo, f_center, f_hi, low_bin_hz, low_max_bin),
                mid_map: build_bin_map(f_lo, f_center, f_hi, mid_bin_hz, mid_max_bin),
                high_map: build_bin_map(f_lo, f_center, f_hi, high_bin_hz, high_max_bin),
            }
        })
        .collect()
}

fn band_weights(hz: f64) -> (f32, f32, f32) {
    if hz <= LOW_MID_CROSSOVER_START_HZ {
        (1.0, 0.0, 0.0)
    } else if hz < LOW_MID_CROSSOVER_END_HZ {
        let t = (hz - LOW_MID_CROSSOVER_START_HZ)
            / (LOW_MID_CROSSOVER_END_HZ - LOW_MID_CROSSOVER_START_HZ);
        let mid = smoothstep(t) as f32;
        (1.0 - mid, mid, 0.0)
    } else if hz <= MID_HIGH_CROSSOVER_START_HZ {
        (0.0, 1.0, 0.0)
    } else if hz < MID_HIGH_CROSSOVER_END_HZ {
        let t = (hz - MID_HIGH_CROSSOVER_START_HZ)
            / (MID_HIGH_CROSSOVER_END_HZ - MID_HIGH_CROSSOVER_START_HZ);
        let high = smoothstep(t) as f32;
        (0.0, 1.0 - high, high)
    } else {
        (0.0, 0.0, 1.0)
    }
}

fn smoothstep(t: f64) -> f64 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn build_bin_map(f_lo: f64, f_center: f64, f_hi: f64, bin_hz: f64, max_bin: usize) -> BandBinMap {
    let b_lo = (f_lo / bin_hz).clamp(0.0, max_bin as f64);
    let b_hi = (f_hi / bin_hz).clamp(0.0, max_bin as f64);
    if b_hi - b_lo <= 1.0 {
        let b_c = (f_center / bin_hz).clamp(0.0, max_bin as f64);
        let start = (b_c.floor() as usize).min(max_bin);
        let end = (start + 1).min(max_bin);
        let frac = (b_c - start as f64) as f32;
        BandBinMap {
            start,
            end,
            frac,
            interpolate: true,
        }
    } else {
        let start = (b_lo.floor() as usize).min(max_bin);
        let end = (b_hi.ceil() as usize).min(max_bin);
        BandBinMap {
            start,
            end: end.max(start),
            frac: 0.0,
            interpolate: false,
        }
    }
}

#[inline]
fn sample_band_mag(mags: &[f32], map: BandBinMap) -> f32 {
    if map.interpolate {
        let a = mags[map.start];
        let b = mags[map.end];
        a + (b - a) * map.frac
    } else {
        let mut peak = 0.0f32;
        for &v in &mags[map.start..=map.end] {
            if v > peak {
                peak = v;
            }
        }
        peak
    }
}

fn fill_windowed_frame(signal: &[f32], start: isize, window: &[f32], dst: &mut [f32]) {
    let len = signal.len() as isize;
    let size = window.len();
    if start >= 0 && start + size as isize <= len {
        let offset = start as usize;
        for ((out, &sample), &w) in dst
            .iter_mut()
            .zip(&signal[offset..offset + size])
            .zip(window)
        {
            *out = sample * w;
        }
        return;
    }
    for (i, (out, &w)) in dst.iter_mut().zip(window).enumerate() {
        let idx = start + i as isize;
        let sample = if idx >= 0 && idx < len {
            signal[idx as usize]
        } else {
            0.0
        };
        *out = sample * w;
    }
}

fn compute_band_grid(
    signal: &[f32],
    sample_rate: f64,
    fft_size: usize,
    cols: usize,
    cols_per_second: f64,
    rows: &[usize],
    maps: &[BandBinMap],
) -> Result<BandSlice, AnalysisError> {
    let row_count = rows.len();
    if row_count == 0 || cols == 0 {
        return Ok(BandSlice {
            rows: rows.to_vec(),
            cols,
            data: Vec::new(),
        });
    }

    let window = blackman_harris_window(fft_size);
    let inv_gain = 2.0 / window.iter().copied().sum::<f32>();
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(fft_size);
    let half = fft_size / 2;
    let bins = half + 1;
    let mut data = vec![0.0f32; cols * row_count];

    data.par_chunks_mut(row_count)
        .enumerate()
        .try_for_each_init(
            || {
                (
                    fft.make_input_vec(),
                    fft.make_output_vec(),
                    fft.make_scratch_vec(),
                    vec![0.0f32; bins],
                )
            },
            |(fft_in, fft_out, scratch, mags), (col, out_row)| -> Result<(), AnalysisError> {
                let time_s = (col as f64 + 0.5) / cols_per_second;
                let center = (time_s * sample_rate).round() as isize;
                fill_windowed_frame(signal, center - half as isize, &window, fft_in);
                fft.process_with_scratch(fft_in, fft_out, scratch)
                    .map_err(|error| AnalysisError::Spectrogram(error.to_string()))?;
                for (dst, c) in mags.iter_mut().zip(fft_out.iter()) {
                    *dst = c.norm() * inv_gain;
                }
                for (dst, &map) in out_row.iter_mut().zip(maps.iter()) {
                    *dst = sample_band_mag(mags, map);
                }
                Ok(())
            },
        )?;

    Ok(BandSlice {
        rows: rows.to_vec(),
        cols,
        data,
    })
}

#[inline]
fn interp_column(base_col: usize, stride: usize, band_cols: usize) -> (usize, usize, f32) {
    if band_cols <= 1 {
        return (0, 0, 0.0);
    }
    let pos = (base_col as f32 + 0.5) / stride as f32 - 0.5;
    let clamped = pos.clamp(0.0, (band_cols - 1) as f32);
    let c0 = clamped.floor() as usize;
    let c1 = (c0 + 1).min(band_cols - 1);
    (c0, c1, clamped - c0 as f32)
}

#[allow(clippy::too_many_arguments)]
fn estimate_peak_db(
    mono: &[f32],
    fs: f64,
    base_cols: usize,
    base_cols_per_second: f64,
    row_plans: &[RowPlan],
    low_band: &BandSlice,
    mid_band: &BandSlice,
    low_row_slot: &[usize; SPECTROGRAM_BINS],
    mid_row_slot: &[usize; SPECTROGRAM_BINS],
    high_rows: &[usize],
    high_maps: &[BandBinMap],
    high_window: &[f32],
    high_inv_gain: f32,
    high_fft: &std::sync::Arc<dyn realfft::RealToComplex<f32>>,
) -> Result<f32, AnalysisError> {
    let sample_count = base_cols.min(PEAK_SAMPLE_COLUMNS);
    let mut fft_in = high_fft.make_input_vec();
    let mut fft_out = high_fft.make_output_vec();
    let mut scratch = high_fft.make_scratch_vec();
    let high_half = HIGH_FFT_SIZE / 2;
    let mut mags = vec![0.0f32; high_half + 1];
    let mut high_vals = vec![0.0f32; high_rows.len()];
    let mut hist = [0u64; HIST_BINS];
    let mut total_values = 0u64;
    let mut max_db = f32::NEG_INFINITY;
    let hist_scale = (HIST_BINS - 1) as f32 / (HIST_MAX_DB - HIST_MIN_DB);

    let low_row_count = low_band.rows.len();
    let mid_row_count = mid_band.rows.len();

    for i in 0..sample_count {
        let col = if sample_count <= 1 {
            0
        } else {
            (i * (base_cols - 1)) / (sample_count - 1)
        };
        let time_s = (col as f64 + 0.5) / base_cols_per_second;
        let center = (time_s * fs).round() as isize;
        fill_windowed_frame(mono, center - high_half as isize, high_window, &mut fft_in);
        high_fft
            .process_with_scratch(&mut fft_in, &mut fft_out, &mut scratch)
            .map_err(|error| AnalysisError::Spectrogram(error.to_string()))?;
        for (dst, c) in mags.iter_mut().zip(fft_out.iter()) {
            *dst = c.norm() * high_inv_gain;
        }
        for (dst, &map) in high_vals.iter_mut().zip(high_maps.iter()) {
            *dst = sample_band_mag(&mags, map);
        }

        let (low_c0, low_c1, low_t) = interp_column(col, 4, low_band.cols);
        let (mid_c0, mid_c1, mid_t) = interp_column(col, 2, mid_band.cols);
        let low_base0 = low_c0 * low_row_count;
        let low_base1 = low_c1 * low_row_count;
        let mid_base0 = mid_c0 * mid_row_count;
        let mid_base1 = mid_c1 * mid_row_count;

        let mut high_cursor = 0usize;
        for (row, plan) in row_plans.iter().enumerate() {
            let mut mag = 0.0f32;
            if plan.low_weight > 0.0 {
                let slot = low_row_slot[row];
                let v0 = low_band.data[low_base0 + slot];
                let v1 = low_band.data[low_base1 + slot];
                mag += plan.low_weight * (v0 + (v1 - v0) * low_t);
            }
            if plan.mid_weight > 0.0 {
                let slot = mid_row_slot[row];
                let v0 = mid_band.data[mid_base0 + slot];
                let v1 = mid_band.data[mid_base1 + slot];
                mag += plan.mid_weight * (v0 + (v1 - v0) * mid_t);
            }
            if plan.high_weight > 0.0 {
                mag += plan.high_weight * high_vals[high_cursor];
                high_cursor += 1;
            }
            let db = 20.0 * mag.max(SPECTROGRAM_FLOOR_EPSILON).log10() + plan.tilt_db;
            if db > max_db {
                max_db = db;
            }
            let idx = ((db - HIST_MIN_DB) * hist_scale).clamp(0.0, (HIST_BINS - 1) as f32) as usize;
            hist[idx] += 1;
            total_values += 1;
        }
    }

    if total_values == 0 || !max_db.is_finite() {
        return Ok(SPECTROGRAM_SILENCE_PEAK_DB);
    }

    // 99.6th percentile ignores isolated clipping impulses while keeping bright peaks crisp.
    let target = (total_values * 996) / 1000;
    let mut cumulative = 0u64;
    for (idx, &count) in hist.iter().enumerate() {
        cumulative += count;
        if cumulative >= target {
            let db = HIST_MIN_DB + idx as f32 / hist_scale;
            return Ok(db.min(max_db));
        }
    }
    Ok(max_db)
}
