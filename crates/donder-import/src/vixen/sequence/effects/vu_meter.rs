//! Vixen's VU Meter: every element of the target lit by the song's level,
//! in the meter's color and brightness at that level. One clip of the
//! library's Meter. Also the audio settings Vixen's three meters share.
//!
//! Vixen measures decibels of the rectified signal, 0 dB a full-scale
//! sample, its ballistics linear in decibels: 30 dB per attack or decay
//! time. Donder's `audio_level` is linear amplitude with exponential
//! ballistics and 0 dB the song's loudest; a fall of 30 dB per time is about
//! an exponential time constant of time / ln(31.6). Normalize puts the
//! effect's loudest at 0 dB: the importer measures that in Donder's own
//! analysis and folds it into the gain.

use super::text::{self, LIME, RED, YELLOW};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{self, VixenCurve, WHITE};
use camino::{Utf8Path, Utf8PathBuf};
use donder_audio_analysis::{AudioFeature, AudioTrack, DecodedAudio, LEVEL_RATE};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Vixen's ballistics time over Donder's time constant: ln(10^1.5).
const BALLISTICS: f64 = 3454.0;

/// A meter's default colors and brightness, which differ by effect.
pub(super) struct Defaults {
    /// MeterColorStyle: Custom for VU Meter, Linear for the others.
    pub(super) custom: bool,
    /// IntensityCurve: rising with the level, or full.
    pub(super) rising: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Linear,
    Discrete,
    Custom,
}

type Decoded = Option<Arc<DecodedAudio>>;

/// The song, decoded once an import.
fn decoded(path: &Utf8Path) -> Decoded {
    static SONGS: OnceLock<Mutex<HashMap<Utf8PathBuf, Decoded>>> = OnceLock::new();
    let songs = SONGS.get_or_init(Default::default);
    let mut songs = songs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    songs
        .entry(path.to_owned())
        .or_insert_with(|| {
            donder_audio_analysis::decode_audio(path.as_std_path())
                .ok()
                .map(Arc::new)
        })
        .clone()
}

/// The song's level as Donder's `audio_level` reads it with these settings.
fn level_track(path: &Utf8Path, feature: [f64; 4]) -> Option<Arc<AudioTrack>> {
    type Tracks = HashMap<(Utf8PathBuf, [u64; 4]), Option<Arc<AudioTrack>>>;
    static TRACKS: OnceLock<Mutex<Tracks>> = OnceLock::new();
    let key = (path.to_owned(), feature.map(f64::to_bits));
    let tracks = TRACKS.get_or_init(Default::default);
    if let Some(track) = tracks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
    {
        return track.clone();
    }
    let audio = decoded(path)?;
    let [low, high, attack, decay] = feature;
    let track = donder_audio_analysis::analyze_audio(
        &audio,
        &AudioFeature::Level {
            low,
            high,
            attack,
            decay,
        },
    )
    .ok()
    .map(Arc::new);
    tracks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key, track.clone());
    track
}

/// The song's loudest 20 ms, in decibels of full scale, unfiltered.
fn full_scale_peak(path: &Utf8Path) -> Option<f64> {
    let audio = decoded(path)?;
    let channels = audio.channels.max(1);
    let window = (audio.sample_rate as usize / 50).max(1) * channels;
    let loudest = audio
        .samples
        .chunks(window)
        .map(|chunk| {
            (chunk
                .iter()
                .map(|s| f64::from(*s) * f64::from(*s))
                .sum::<f64>()
                / chunk.len() as f64)
                .sqrt()
        })
        .fold(0.0_f64, f64::max);
    (loudest > 0.0).then(|| 20.0 * loudest.log10())
}

/// The shared settings of Vixen's meters as the library's level
/// parameters, `gradient` and `levels`.
pub(super) fn settings(cx: &mut Context<'_>, defaults: &Defaults) -> Vec<(&'static str, Value)> {
    let decay = cx.int("DecayTime", 1500) as f64;
    let attack = cx.int("AttackTime", 50) as f64;
    let normalize = cx.boolean("Normalize", true);
    let gain = cx.int("Gain", 0) as f64;
    let range = cx.int("Range", 10) as f64;
    let green = cx.int("GreenColorPosition", 25) as f64 / 100.0;
    let red = cx.int("RedColorPosition", 95) as f64 / 100.0;
    let linear = text::stops(&[(0.0, LIME), (0.25, YELLOW), (0.95, RED)]);
    let custom = if crate::vixen::contract::field(cx.data, "MeterColorGradient").is_some() {
        cx.gradient("MeterColorGradient")
    } else if defaults.custom {
        values::solid(WHITE)
    } else {
        linear
    };
    let style = cx.choice(
        "MeterColorStyle",
        if defaults.custom {
            Style::Custom
        } else {
            Style::Linear
        },
        |text| match text {
            "Linear" => Some(Style::Linear),
            "Discrete" => Some(Style::Discrete),
            "Custom" => Some(Style::Custom),
            _ => None,
        },
    );
    let intensity = cx.curve(
        "IntensityCurve",
        if defaults.rising {
            VixenCurve(vec![(0.0, 0.0), (100.0, 100.0)])
        } else {
            VixenCurve::flat(100.0)
        },
    );
    let low_pass = cx.boolean("LowPass", false);
    let low_pass_freq = cx.int("LowPassFreq", 100) as f64;
    let high_pass = cx.boolean("HighPass", false);
    let high_pass_freq = cx.int("HighPassFreq", 500) as f64;

    let gradient = match style {
        Style::Linear => text::stops(&[(0.0, LIME), (green, YELLOW), (red, RED)]),
        Style::Discrete => text::stops(&[
            (0.0, LIME),
            (green, LIME),
            (green, YELLOW),
            (red, YELLOW),
            (red, RED),
            (1.0, RED),
        ]),
        Style::Custom => custom,
    };
    // Vixen's high pass keeps what is above its frequency: Donder's low.
    let low = if high_pass { high_pass_freq } else { 0.0 };
    let high = if low_pass { low_pass_freq } else { 1_000_000.0 };
    let (attack, decay) = (attack / BALLISTICS, decay / BALLISTICS);
    if range <= 0.0 {
        cx.approximate("Range 0: a meter of the least range");
    }
    // 0 dB: the effect's loudest with Normalize, a full-scale sample without.
    let offset = match cx.audio.filter(|song| song.is_file()) {
        None => {
            cx.approximate("Gain: no song in the profile to measure 0 dB by");
            0.0
        }
        Some(song) if normalize => {
            let track = level_track(song, [low, high, attack, decay]);
            let start = (cx.node.start.as_secs_f64() * f64::from(LEVEL_RATE)) as usize;
            let end = ((cx.node.start + cx.node.duration).as_secs_f64() * f64::from(LEVEL_RATE))
                .ceil() as usize;
            let loudest = track.map(|track| {
                let samples =
                    &track.samples[start.min(track.samples.len())..end.min(track.samples.len())];
                f64::from(samples.iter().copied().max().unwrap_or(0)) / 255.0
            });
            match loudest {
                Some(loudest) if loudest > 0.0 => -20.0 * loudest.log10(),
                Some(_) => 0.0,
                None => {
                    cx.approximate("Normalize: the song could not be decoded");
                    0.0
                }
            }
        }
        Some(song) => {
            cx.approximate("Normalize off: full scale from the song's loudest unfiltered level");
            // Vixen's rectified peak reads about 3 dB over Donder's RMS.
            full_scale_peak(song).map_or(0.0, |peak| peak + 3.0)
        }
    };
    vec![
        ("gradient", Value::Gradient(gradient)),
        ("levels", Value::Curve(intensity.normalized())),
        ("gain", Value::Float(gain + offset)),
        ("range", Value::Float(range)),
        ("attack", Value::Float(attack)),
        ("decay", Value::Float(decay)),
        ("low", Value::Float(low)),
        ("high", Value::Float(high)),
    ]
}

/// The clips of a meter that `DepthOfEffect` splits into meters of the
/// target's nodes that many levels down: a clip on each node that is a
/// fixture or group, or one clip whose strands are the meters.
pub(super) fn meters(
    cx: &mut Context<'_>,
    effect: &'static str,
    params: Vec<(&'static str, Value)>,
) -> Outcome {
    let target = cx.target()?;
    let depth = cx.int("DepthOfEffect", 0);
    let node = cx.target_node().unwrap_or_default().to_string();
    if depth <= 0 {
        return Ok(vec![cx.clip(
            target,
            effect,
            [params, vec![("per", Value::Option("Target"))]].concat(),
        )]);
    }
    let nodes = cx.targets.at_depth(&node, depth as u32);
    let fixtures: Option<Vec<_>> = nodes.iter().map(|node| cx.fixture(node).ok()).collect();
    if let Some(fixtures) = fixtures.filter(|fixtures| !fixtures.is_empty()) {
        return Ok(fixtures
            .into_iter()
            .map(|fixture| {
                cx.clip(
                    fixture,
                    effect,
                    [params.clone(), vec![("per", Value::Option("Target"))]].concat(),
                )
            })
            .collect());
    }
    let strings: Vec<&str> = cx
        .targets
        .strings(&node)
        .into_iter()
        .map(|(string, _)| string)
        .collect();
    if strings != nodes {
        cx.approximate(
            "DepthOfEffect: nodes that are no fixtures or strands play as the target's strands",
        );
    }
    Ok(vec![cx.clip(
        target,
        effect,
        [params, vec![("per", Value::Option("Strand"))]].concat(),
    )])
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let params = settings(
        cx,
        &Defaults {
            custom: true,
            rising: true,
        },
    );
    // DepthOfEffect is hidden and does nothing on the VU Meter.
    let _ = cx.int("DepthOfEffect", 0);
    Ok(vec![cx.clip(target, "Meter", params)])
}
