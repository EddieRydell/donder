//! Vixen's Wave effect: one clip of the library's Wave for each of its
//! waveforms, y up as Vixen's buffer. Vixen keeps a queue of columns, each
//! made with that moment's curve values; Donder computes each column from
//! when it appeared, sampling height, thickness and offset there, but the
//! current speed and frequency hold for the whole wave.

use super::plasma::{present, strings_grid};
use super::whirlpool::{gradient_or, rgb, within};
use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;
use donder_language::{
    values::Color, values::Gradient, values::GradientSpace, values::GradientStop,
};

/// One waveform's settings.
struct Waveform {
    speed: VixenCurve,
    thickness: VixenCurve,
    wave_type: &'static str,
    frequency: VixenCurve,
    height: VixenCurve,
    mirror: bool,
    y_offset: VixenCurve,
    direction: &'static str,
    color: Gradient,
    color_handling: &'static str,
    prime: bool,
    movement: &'static str,
    window: f64,
    marks: Option<donder_model::MarkCollectionId>,
    phase: f64,
}

impl Waveform {
    /// Vixen's first default waveform.
    fn first() -> Self {
        Self {
            speed: VixenCurve::flat(10.0),
            thickness: VixenCurve::flat(5.0),
            wave_type: "Sine",
            frequency: VixenCurve::flat(26.0),
            height: VixenCurve::flat(50.0),
            mirror: false,
            y_offset: VixenCurve::flat(50.0),
            direction: "LeftToRight",
            color: rgb([0, 0, 255]),
            color_handling: "Along",
            prime: false,
            movement: "Continuous",
            window: 0.25,
            marks: None,
            phase: 0.0,
        }
    }
}

fn waveform(cx: &mut Context<'_>) -> Waveform {
    let default = Waveform::first();
    let wave_type = cx.choice("WaveType", "Sine", |name| match name {
        "Sine" => Some("Sine"),
        "Triangle" => Some("Triangle"),
        "Square" => Some("Square"),
        "DecayingSine" => Some("DecayingSine"),
        "FractalIvey" => Some("FractalIvey"),
        "Sawtooth" => Some("Sawtooth"),
        _ => None,
    });
    let direction = cx.choice("Direction", "LeftToRight", |name| match name {
        "LeftToRight" => Some("LeftToRight"),
        "RightToLeft" => Some("RightToLeft"),
        "TopToBottom" => Some("TopToBottom"),
        "BottomToTop" => Some("BottomToTop"),
        _ => None,
    });
    let color_handling = cx.choice("ColorHandling", "Along", |name| match name {
        "Along" => Some("Along"),
        "Across" => Some("Across"),
        _ => None,
    });
    let movement = cx.choice("MovementType", "Continuous", |name| match name {
        "Continuous" => Some("Continuous"),
        "Snake" => Some("Snake"),
        "GrowAndShrink" => Some("GrowAndShrink"),
        _ => None,
    });
    // Vixen's render reads the collection, not UseMarks.
    let _ = cx.boolean("UseMarks", false);
    Waveform {
        speed: cx.curve("Speed", default.speed),
        thickness: cx.curve("Thickness", default.thickness),
        wave_type,
        frequency: cx.curve("Frequency", default.frequency),
        height: cx.curve("Height", default.height),
        mirror: cx.boolean("Mirror", false),
        y_offset: cx.curve("YOffset", default.y_offset),
        direction,
        color: gradient_or(cx, "Color", [0, 0, 255]),
        color_handling,
        prime: cx.boolean("PrimeWave", false),
        movement,
        window: cx.int("WindowPercentage", 25) as f64 / 100.0,
        marks: cx.mark_collection("MarkCollectionId").map(|marks| marks.id),
        phase: cx.int("PhaseShift", 0) as f64,
    }
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let orientation = cx.choice("Orientation", "Horizontal", |name| match name {
        "Vertical" => Some("Vertical"),
        "Horizontal" => Some("Horizontal"),
        _ => None,
    });
    // Vixen's color list is read nowhere.
    let _ = cx.gradients("Colors", Vec::new());
    let data = cx.data;
    let waves: Vec<Waveform> = if present(cx, "WaveformData") {
        contract::field(data, "WaveformData")
            .map(|list| {
                list.children("WaveformData")
                    .map(|entry| within(cx, entry, waveform))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        let purple_white = Gradient {
            space: GradientSpace::LinearRgb,
            stops: vec![
                GradientStop {
                    position: 0.0,
                    color: Color::from_bytes([128, 0, 128]),
                },
                GradientStop {
                    position: 1.0,
                    color: Color::from_bytes([255, 255, 255]),
                },
            ],
        };
        vec![
            Waveform::first(),
            Waveform {
                color: purple_white,
                color_handling: "Across",
                phase: 90.0,
                direction: "RightToLeft",
                ..Waveform::first()
            },
        ]
    };
    if waves.len() > 1 {
        cx.approximate("WaveformData: each wave a clip, mixed where they overlap; Vixen draws later waves over earlier");
    }
    let positioning = cx.positioning(orientation);
    // Vixen's speeds count Strings cells, scaled on Locations to its width
    // in string lengths: the same time across either way.
    let strings = match &positioning {
        Value::Option(_) => {
            let node = cx.target_node().unwrap_or_default();
            let strings = cx.targets.strings(node);
            let count = strings.len().max(1) as f64;
            let length = strings
                .iter()
                .map(|(_, leaves)| leaves.len())
                .max()
                .unwrap_or(1) as f64;
            if orientation == "Horizontal" {
                (length, count)
            } else {
                (count, length)
            }
        }
        strings => strings_grid(strings).unwrap_or((1.0, 1.0)),
    };
    let mut clips = Vec::new();
    for wave in waves {
        if wave.speed.constant().is_none() || wave.frequency.constant().is_none() {
            cx.approximate("Speed and Frequency curves: the current value holds for the whole wave, not each column's own");
        }
        if wave.wave_type == "FractalIvey" {
            cx.approximate("FractalIvey: a smooth random vine, not Vixen's random walk");
        }
        let vertical = matches!(wave.direction, "TopToBottom" | "BottomToTop");
        let (length, across) = if vertical {
            (strings.1, strings.0)
        } else {
            strings
        };
        let clip = cx.clip(
            target,
            "Wave",
            vec![
                ("wave_type", Value::Option(wave.wave_type)),
                ("direction", Value::Option(wave.direction)),
                ("movement", Value::Option(wave.movement)),
                ("color", Value::Gradient(wave.color)),
                ("color_handling", Value::Option(wave.color_handling)),
                // Vixen adds `round(v / 10)` columns every 50 ms.
                (
                    "speed",
                    Value::follow(&wave.speed, move |v| {
                        20.0 * (v / 10.0).round().max(1.0) / length
                    }),
                ),
                // Degrees across the wave, 180..3600.
                (
                    "cycles",
                    Value::follow(&wave.frequency, |v| (180.0 + v * 34.2) / 360.0),
                ),
                ("height", Value::Curve(wave.height.normalized())),
                ("thickness", Value::Curve(wave.thickness.normalized())),
                ("y_offset", Value::Curve(wave.y_offset.normalized())),
                ("phase", Value::Float(wave.phase)),
                ("mirror", Value::Bool(wave.mirror)),
                ("prime", Value::Bool(wave.prime)),
                ("window", Value::Float(wave.window)),
                // A cell every 50 ms of half the height.
                ("decay", Value::Float(20.0 / (across / 2.0).max(1.0))),
                ("restarts", Value::Marks(wave.marks)),
                ("positioning", positioning.clone()),
            ],
        );
        clips.push(clip);
    }
    Ok(clips)
}
