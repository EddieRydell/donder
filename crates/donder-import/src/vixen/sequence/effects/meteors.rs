//! Vixen's Meteors: the library's Meteors, with Vixen's stepped directions,
//! per-string meteors, movements, start positions and ground. Speeds and
//! sizes keep Vixen's sliders; the X and Y speeds of Speed movement become
//! cells a second at the profile's frame time.

use super::plasma::{orientation, present, red_lime_blue};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{VixenCurve, solid};
use donder_language::{values::Color, values::Gradient};

/// `MeteorMovement` and `SnowFlakeMovement`, which share their members.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Movement {
    None,
    Bounce,
    Wrap,
    Speed,
    Wobble,
    Wobble2,
}

impl Movement {
    pub(super) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "None" => Self::None,
            "Bounce" => Self::Bounce,
            "Wrap" => Self::Wrap,
            "Speed" => Self::Speed,
            "Wobble" => Self::Wobble,
            "Wobble2" => Self::Wobble2,
            _ => return None,
        })
    }

    pub(super) fn option(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Bounce => "Bounce",
            Self::Wrap => "Wrap",
            Self::Speed => "Speed",
            Self::Wobble => "Wobble",
            Self::Wobble2 => "Wobble2",
        }
    }
}

/// The X and Y speed and wobble curves Meteors and Snowflakes share, as the
/// library's parameters: speeds from cells a frame to cells a second, wobble
/// as a share of half the larger side.
pub(super) fn motion_curves(cx: &mut Context<'_>, defaults: bool) -> Vec<(&'static str, Value)> {
    let frames_a_second = 1000.0 / (cx.frame.as_secs_f64() * 1000.0);
    let read = |cx: &Context<'_>, name: &str, default: VixenCurve| {
        if defaults {
            default
        } else {
            cx.curve(name, default)
        }
    };
    let x_center = read(cx, "XCenterSpeedCurve", VixenCurve::flat(50.0));
    let y_center = read(cx, "YCenterSpeedCurve", VixenCurve::flat(50.0));
    let x_variation = read(cx, "XSpeedVariationCurve", VixenCurve::flat(0.0));
    let y_variation = read(cx, "YSpeedVariationCurve", VixenCurve::flat(0.0));
    let wobble = read(
        cx,
        "WobbleCurve",
        VixenCurve(vec![(0.0, 30.0), (33.0, 70.0), (66.0, 30.0), (100.0, 70.0)]),
    );
    let wobble_variation = read(cx, "WobbleVariationCurve", VixenCurve::flat(10.0));
    vec![
        (
            "x_speed",
            Value::follow(&x_center, |v| (v / 10.0 - 5.0) * frames_a_second),
        ),
        (
            "x_speed_variation",
            Value::follow(&x_variation, |v| v / 10.0 * frames_a_second),
        ),
        (
            "y_speed",
            Value::follow(&y_center, |v| (v / 10.0 - 5.0) * frames_a_second),
        ),
        (
            "y_speed_variation",
            Value::follow(&y_variation, |v| v / 10.0 * frames_a_second),
        ),
        ("wobble", Value::follow(&wobble, |v| v / 50.0 - 1.0)),
        (
            "wobble_variation",
            Value::follow(&wobble_variation, |v| v / 100.0),
        ),
    ]
}

/// Vixen's `Si`: a whole-number setting on `min..max` as a curve value.
pub(super) fn slider(value: f64, max: f64, min: f64) -> f64 {
    ((value - min) / (max - min) * 100.0).clamp(0.0, 100.0)
}

/// Whether any gradient changes color over the clip.
pub(super) fn varies(gradients: &[Gradient]) -> bool {
    gradients.iter().any(|gradient| {
        gradient
            .stops
            .windows(2)
            .any(|pair| pair[0].color != pair[1].color)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorType {
    RainBow,
    Range,
    Palette,
    Gradient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    None,
    RandomDirection,
    Explode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    Random,
    InitiallyRandom,
    ZeroPosition,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradients("Colors", red_lime_blue());
    let color_type = cx.choice("ColorType", ColorType::Palette, |name| match name {
        "RainBow" => Some(ColorType::RainBow),
        "Range" => Some(ColorType::Range),
        "Palette" => Some(ColorType::Palette),
        "Gradient" => Some(ColorType::Gradient),
        _ => None,
    });
    let direction = cx.int("Direction", 180);
    let min_direction = cx.int("MinDirection", 0);
    let max_direction = cx.int("MaxDirection", 360);
    // Legacy whole-number settings, which `[OnDeserialized]` turns into
    // curves when the file has no ground curve.
    let legacy = !present(cx, "GroundLevelCurve");
    let speed = cx.int("Speed", 0) as f64;
    let pixel_count = cx.int("PixelCount", 0) as f64;
    let max_speed = cx.int("MaxSpeed", 0) as f64;
    let min_speed = cx.int("MinSpeed", 0) as f64;
    let length = cx.int("Length", 0) as f64;
    let random_speed = cx.boolean("RandomSpeed", false);
    // Vixen never reads RandomMeteorPosition.
    let _ = cx.boolean("RandomMeteorPosition", false);
    let (count, speed_variation, center_speed, tail_length) = if legacy {
        (
            VixenCurve::flat(slider(pixel_count, 200.0, 1.0)),
            VixenCurve::flat(slider(
                if random_speed {
                    max_speed - min_speed
                } else {
                    0.0
                },
                200.0,
                1.0,
            )),
            VixenCurve::flat(slider(
                if random_speed {
                    (max_speed + min_speed) / 2.0
                } else {
                    speed
                },
                200.0,
                1.0,
            )),
            VixenCurve::flat(slider(length, 100.0, 1.0)),
        )
    } else {
        (
            cx.curve("PixelCountCurve", VixenCurve::flat(10.0)),
            cx.curve("SpeedVariationCurve", VixenCurve::flat(12.0)),
            cx.curve("CenterSpeedCurve", VixenCurve::flat(14.0)),
            cx.curve("LengthCurve", VixenCurve::flat(5.0)),
        )
    };
    let tail_taper = cx.curve(
        "TailTaperCurve",
        VixenCurve(vec![(0.0, 100.0), (100.0, 0.0)]),
    );
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let enable_ground = cx.boolean("EnableGroundLevel", false);
    let ground_level = cx.curve("GroundLevelCurve", VixenCurve::flat(0.0));
    let ground_color = if present(cx, "GroundColor") {
        cx.gradient("GroundColor")
    } else {
        solid(Color::from_bytes([34, 139, 34]))
    };
    let effect = cx.choice("MeteorEffect", Effect::None, |name| match name {
        "None" => Some(Effect::None),
        "RandomDirection" => Some(Effect::RandomDirection),
        "Explode" => Some(Effect::Explode),
        _ => None,
    });
    let random_brightness = cx.boolean("RandomBrightness", false);
    let orientation = orientation(cx);
    let per_string = cx.boolean("MeteorPerString", false);
    let flip = cx.boolean("FlipDirection", false);
    let count_per_string = cx.boolean("CountPerString", false);
    let start = cx.choice(
        "MeteorStartPosition",
        Start::InitiallyRandom,
        |name| match name {
            "Random" => Some(Start::Random),
            "InitiallyRandom" => Some(Start::InitiallyRandom),
            "ZeroPosition" => Some(Start::ZeroPosition),
            _ => None,
        },
    );
    let movement = cx.choice("MeteorMovement", Movement::None, Movement::parse);
    let motion = motion_curves(cx, !present(cx, "XCenterSpeedCurve"));
    let positioning = cx.positioning(orientation);

    // Vixen's UI turns the ground off for every movement.
    let ground = enable_ground && movement == Movement::None;
    let meteor_effect = match effect {
        Effect::None => Value::Option("Falling"),
        Effect::RandomDirection => Value::Variant(
            "RandomDirection",
            vec![
                ("min_direction", Value::Int(min_direction)),
                ("max_direction", Value::Int(max_direction)),
            ],
        ),
        Effect::Explode => Value::Option("Explode"),
    };
    // A meteor per string runs along the strings, down or flipped up.
    let direction = if per_string {
        if flip { 0 } else { 180 }
    } else {
        direction
    };
    let lanes = effect == Effect::None && matches!(movement, Movement::None | Movement::Wrap);
    if ground {
        cx.approximate("EnableGroundLevel: a ground without craters");
    }
    match start {
        Start::Random => {
            cx.approximate("MeteorStartPosition Random: trips start part way along their paths")
        }
        Start::ZeroPosition if lanes => cx.approximate(
            "MeteorStartPosition ZeroPosition: meteors enter from the edge one after another",
        ),
        _ => {}
    }
    if !lanes && count.0.iter().any(|(_, v)| 1.0 + v * 1.99 > 128.0) {
        cx.approximate("PixelCount: at most 128 meteors with own headings or movement");
    }
    if matches!(color_type, ColorType::Palette | ColorType::Range) && varies(&colors) {
        cx.approximate("Colors: sampled as the clip runs, not at each meteor's start");
    }
    let color_type = match color_type {
        ColorType::RainBow => "Rainbow",
        ColorType::Range => "Range",
        ColorType::Palette => "Palette",
        ColorType::Gradient => "Gradient",
    };
    let start = match start {
        Start::Random => "Random",
        Start::InitiallyRandom => "InitiallyRandom",
        Start::ZeroPosition => "ZeroPosition",
    };
    let mut params = vec![
        ("colors", Value::Gradients(colors)),
        ("tail_taper", Value::Curve(tail_taper.normalized())),
        ("ground_level", Value::Curve(ground_level.normalized())),
        ("ground_color", Value::Gradient(ground_color)),
        ("color_type", Value::Option(color_type)),
        ("meteor_effect", meteor_effect),
        ("direction", Value::Int(direction)),
        ("movement", Value::Option(movement.option())),
        ("start_position", Value::Option(start)),
        ("speed", Value::follow(&center_speed, |v| v)),
        ("speed_variation", Value::follow(&speed_variation, |v| v)),
        ("count", Value::follow(&count, |v| v)),
        (
            "count_per_lane",
            Value::Bool(per_string && count_per_string),
        ),
        ("tail_length", Value::follow(&tail_length, |v| v)),
        ("ground", Value::Bool(ground)),
        ("random_brightness", Value::Bool(random_brightness)),
        ("intensity", Value::follow(&level, |v| v / 100.0)),
        ("positioning", positioning),
    ];
    params.extend(motion);
    Ok(vec![cx.clip(target, "Meteors", params)])
}
