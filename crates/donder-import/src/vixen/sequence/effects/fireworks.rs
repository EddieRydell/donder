//! Vixen's Fireworks: the library's Fireworks on Vixen's Strings layout, its
//! explosions random, at marks or where the audio is loud. Vixen moves
//! particles a fixed step a frame, so their life, reach and fall come from
//! the profile's frame time: a particle lives `L = min(ParticleFade / 2,
//! maxFlakes / 20)` frames, where maxFlakes is the explosions times their
//! most particles, travels its velocity each frame and falls `4e-5 L³ / 3`
//! cells (Vixen's gravity, `Cycles² / 1e7` with Cycles rising 20 a frame).

use super::plasma::{present, red_lime_blue};
use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::report::Drop;
use crate::vixen::sequence::values::{self, VixenCurve, solid};
use crate::xml::Element;
use donder_language::values::Gradient;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorType {
    Standard,
    RainBow,
    Range,
    Palette,
    Random,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    None,
    MarkCollection,
    Audio,
}

/// An element and its children, copied.
fn copy(element: &Element) -> Element {
    Element {
        name: element.name.clone(),
        attributes: element.attributes.clone(),
        children: element.children.iter().map(copy).collect(),
        text: element.text.clone(),
    }
}

/// A version 2 `List<Color>` field, each color a solid gradient as the
/// 2 to 3 migration makes them.
fn color_list(cx: &mut Context<'_>, name: &str) -> Vec<Gradient> {
    let Some(list) = contract::field(cx.data, name) else {
        return Vec::new();
    };
    let mut gradients = Vec::new();
    let mut bad = Vec::new();
    for color in &list.children {
        let holder = Element {
            name: String::new(),
            attributes: Vec::new(),
            children: vec![copy(color)],
            text: String::new(),
        };
        match values::drawing_color(&holder, &color.name) {
            Ok(color) => gradients.push(solid(color)),
            Err(error) => bad.push(error),
        }
    }
    for error in bad {
        cx.report.unreadable(&cx.effect, &error.field, &error.value);
    }
    gradients
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    // Version 2 kept plain colors in `Colors` and no particle ranges.
    let version_2 = !present(cx, "ColorGradients") && present(cx, "Colors");
    let colors = if version_2 {
        color_list(cx, "Colors")
    } else {
        cx.gradients("ColorGradients", red_lime_blue())
    };
    let colors = if colors.is_empty() {
        red_lime_blue()
    } else {
        colors
    };
    let color_type = cx.choice("ColorType", ColorType::Standard, |name| match name {
        "Standard" => Some(ColorType::Standard),
        "RainBow" => Some(ColorType::RainBow),
        "Range" => Some(ColorType::Range),
        "Palette" => Some(ColorType::Palette),
        "Random" => Some(ColorType::Random),
        _ => None,
    });
    let explosions = cx.int("Explosions", 10);
    let random_velocity = !version_2 && cx.boolean("RandomVelocity", false);
    let velocity = cx.int("Velocity", 5) as f64;
    let min_velocity = cx.int("MinVelocity", 1) as f64;
    let max_velocity = cx.int("MaxVelocity", 10) as f64;
    let random_particles = !version_2 && cx.boolean("RandomParticles", true);
    let particles = cx.int("Particles", 40);
    let min_particles = cx.int("MinParticles", 10);
    let max_particles = cx.int("MaxParticles", 50);
    let particle_fade = cx.int("ParticleFade", 50) as f64;
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    // `[OnDeserialized]`: no decay time means the audio settings were never
    // saved, and they take their defaults.
    let audio_saved = cx.int("DecayTime", 0) != 0;
    let audio_int = |cx: &mut Context<'_>, name: &str, default: i64| {
        if audio_saved {
            cx.int(name, default)
        } else {
            default
        }
    };
    let explosion_sensitivity = audio_int(cx, "ExplosionSensitivity", 5);
    let sensitivity = audio_int(cx, "Sensitivity", -70) as f64;
    let low_pass = cx.boolean("LowPass", false);
    let low_pass_freq = audio_int(cx, "LowPassFreq", 1000) as f64;
    let high_pass = cx.boolean("HighPass", false);
    let high_pass_freq = audio_int(cx, "HighPassFreq", 500) as f64;
    let normalize = !audio_saved || cx.boolean("Normalize", true);
    let decay_time = audio_int(cx, "DecayTime", 1500) as f64;
    let attack_time = audio_int(cx, "AttackTime", 52) as f64;
    let gain = cx.int("Gain", 0) as f64;
    let enable_audio = cx.boolean("EnableAudio", false);
    let source = cx.choice("FireworksSource", Source::None, |name| match name {
        "None" => Some(Source::None),
        "MarkCollection" => Some(Source::MarkCollection),
        "Audio" => Some(Source::Audio),
        _ => None,
    });
    let source = if enable_audio { Source::Audio } else { source };
    let marks = cx.mark_collection("MarkCollectionId").map(|marks| {
        let (start, end) = (cx.node.start, cx.node.start + cx.node.duration);
        (
            marks.id,
            marks
                .marks
                .iter()
                .filter(|(at, _, _)| *at >= start && *at <= end)
                .count(),
        )
    });
    let positioning = cx.positioning("Vertical");
    // Vixen draws nothing on a single string.
    if matches!(&positioning, Value::Variant(_, fields) if fields.iter().any(|(name, value)| *name == "string_count" && *value == Value::Int(1)))
    {
        return Err(Drop::Dark);
    }

    let count = match source {
        Source::None => explosions as f64,
        Source::MarkCollection => marks.map_or(0, |(_, count)| count) as f64,
        // Unknown until the audio is heard: the cap is left out.
        Source::Audio => f64::INFINITY,
    };
    if count == 0.0 || particle_fade <= 0.0 {
        return Err(Drop::Dark);
    }
    let most = if random_particles {
        max_particles
    } else {
        particles
    } as f64;
    let life = (particle_fade / 2.0).min(count * most / 20.0).max(1.0);
    let frame_seconds = cx.frame.as_secs_f64();
    if source == Source::Audio {
        cx.approximate("FireworksSource Audio: a level threshold on 50 ms steps, life not capped by the explosion count");
        if !normalize {
            cx.approximate("Normalize off: thresholds against the loudest sound");
        }
    }
    let color_type = match color_type {
        ColorType::Standard => "Standard",
        ColorType::RainBow => "Rainbow",
        ColorType::Range => "Range",
        ColorType::Palette => "Palette",
        ColorType::Random => "Random",
    };
    let source_option = match source {
        Source::None => "RandomExplosions",
        Source::MarkCollection => "MarkCollection",
        Source::Audio => "Audio",
    };
    Ok(vec![cx.clip(
        target,
        "Fireworks",
        vec![
            ("colors", Value::Gradients(colors)),
            ("color_type", Value::Option(color_type)),
            ("source", Value::Option(source_option)),
            ("explosion_marks", Value::Marks(marks.map(|(id, _)| id))),
            ("explosions", Value::Int(explosions)),
            // Vixen's level in dB of the loudest, as a share of it.
            (
                "audio_threshold",
                Value::Float(10f64.powf((sensitivity / 10.0 - gain) / 20.0)),
            ),
            (
                "audio_low",
                Value::Float(if high_pass { high_pass_freq } else { 0.0 }),
            ),
            (
                "audio_high",
                Value::Float(if low_pass { low_pass_freq } else { 100_000.0 }),
            ),
            ("audio_attack", Value::Float(attack_time / 1000.0)),
            ("audio_decay", Value::Float(decay_time / 1000.0)),
            ("audio_skip", Value::Int(explosion_sensitivity)),
            ("random_reach", Value::Bool(random_velocity)),
            ("reach", Value::Float(velocity * life)),
            ("min_reach", Value::Float(min_velocity * life)),
            ("max_reach", Value::Float(max_velocity * life)),
            ("random_particles", Value::Bool(random_particles)),
            ("particles", Value::Int(particles)),
            ("min_particles", Value::Int(min_particles)),
            ("max_particles", Value::Int(max_particles)),
            ("particle_life", Value::Float(life * frame_seconds)),
            ("fade", Value::Float(life / (particle_fade / 2.0))),
            ("fall", Value::Float(4e-5 * life.powi(3) / 3.0)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
