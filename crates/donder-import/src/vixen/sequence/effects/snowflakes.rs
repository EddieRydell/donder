//! Vixen's Snowflakes: the library's Snowflakes, with Vixen's directions,
//! grids, movements and fades. Version 2 data goes through Vixen's own 2 to 3
//! migration, which keeps the colors and drops the count and speed: Vixen
//! plays such flakes at count 10 and speed 11, and so does the import.

use super::meteors::{Movement, motion_curves, slider, varies};
use super::plasma::{orientation, present};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{VixenCurve, solid};
use donder_language::values::Color;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    None,
    RandomDirection,
    Explode,
    Grid,
    GridOffset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorType {
    Range,
    Palette,
    RainBow,
    Alternate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fade {
    None,
    In,
    Out,
    InOut,
}

const FLAKE_TYPES: [&str; 10] = [
    "Random",
    "Single",
    "Three",
    "Five",
    "Nine",
    "Thirteen",
    "ThirteenV2",
    "Seventeen",
    "TwentyNine",
    "FortyFive",
];

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let version_2 = present(cx, "OuterColor");
    let white = || vec![solid(Color::from_bytes([255, 255, 255]))];
    let blue = || vec![solid(Color::from_bytes([0, 0, 255]))];
    let (outer_colors, inner_colors) = if version_2 {
        let outer = color_list_one(cx, "OuterColor");
        let inner = color_list_one(cx, "CenterColor");
        (outer.unwrap_or_else(white), inner.unwrap_or_else(blue))
    } else {
        (
            cx.gradients("OutSideColor", white()),
            cx.gradients("InnerColor", blue()),
        )
    };
    let flake_type = cx.choice("SnowflakeType", "Random", |name| {
        FLAKE_TYPES.iter().copied().find(|kind| *kind == name)
    });
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    // Saved but never read.
    let _ = cx.int("PixelCount", 15);
    // Legacy whole numbers, which `[OnDeserialized]` converts when the
    // build-up speed curve is missing; the 2 to 3 migration writes every
    // curve, so its count and speed are lost.
    let legacy = !version_2 && !present(cx, "BuildUpSpeedCurve");
    let speed = cx.int("Speed", 0) as f64;
    let flake_count = cx.int("FlakeCount", 0) as f64;
    let max_speed = cx.int("MaxSpeed", 0) as f64;
    let min_speed = cx.int("MinSpeed", 0) as f64;
    let random_speed = cx.boolean("RandomSpeed", false);
    let (count, center_speed, speed_variation, build_up_speed) = if legacy {
        (
            VixenCurve::flat(slider(flake_count, 100.0, 1.0)),
            VixenCurve::flat(slider(
                if random_speed {
                    (max_speed + min_speed) / 2.0
                } else {
                    speed
                },
                60.0,
                1.0,
            )),
            VixenCurve::flat(slider(
                if random_speed {
                    max_speed - min_speed
                } else {
                    0.0
                },
                60.0,
                1.0,
            )),
            VixenCurve::flat(15.0),
        )
    } else if version_2 {
        (
            VixenCurve::flat(10.0),
            VixenCurve::flat(11.0),
            VixenCurve::flat(8.0),
            VixenCurve::flat(15.0),
        )
    } else {
        (
            cx.curve("FlakeCountCurve", VixenCurve::flat(10.0)),
            cx.curve("CenterSpeedCurve", VixenCurve::flat(11.0)),
            cx.curve("SpeedVariationCurve", VixenCurve::flat(8.0)),
            cx.curve("BuildUpSpeedCurve", VixenCurve::flat(15.0)),
        )
    };
    let min_direction = cx.int("MinDirection", 145);
    let max_direction = cx.int("MaxDirection", 215);
    let random_brightness = !version_2 && cx.boolean("RandomBrightness", true);
    let forty_five = !version_2 && cx.boolean("PointFlake45", false);
    let effect = cx.choice("SnowflakeEffect", Effect::None, |name| match name {
        "None" => Some(Effect::None),
        "RandomDirection" => Some(Effect::RandomDirection),
        "Explode" => Some(Effect::Explode),
        "Grid" => Some(Effect::Grid),
        "GridOffset" => Some(Effect::GridOffset),
        _ => None,
    });
    let color_type = cx.choice("ColorType", ColorType::Palette, |name| match name {
        "Range" => Some(ColorType::Range),
        "Palette" => Some(ColorType::Palette),
        "RainBow" => Some(ColorType::RainBow),
        "Alternate" => Some(ColorType::Alternate),
        _ => None,
    });
    let orientation = orientation(cx);
    let build_up = cx.boolean("SnowBuildUp", false);
    let initial_build_up = cx.int("InitialBuildUp", 0) as f64;
    let movement = cx.choice("SnowFlakeMovement", Movement::None, Movement::parse);
    // Missing X curves: `[OnDeserialized]` defaults them, with a flat 50
    // wobble and no wobble variation.
    let defaults = version_2 || !present(cx, "XCenterSpeedCurve");
    let mut motion = motion_curves(cx, defaults);
    if defaults && !version_2 {
        for (name, value) in &mut motion {
            match *name {
                "wobble" => *value = Value::Float(0.0),
                "wobble_variation" => *value = Value::Float(0.0),
                _ => {}
            }
        }
    }
    let columns = cx.int("HFlakeCount", 4);
    let rows = cx.int("VFlakeCount", 4);
    let fade = cx.choice("FadeType", Fade::None, |name| match name {
        "None" => Some(Fade::None),
        "In" => Some(Fade::In),
        "Out" => Some(Fade::Out),
        "InOut" => Some(Fade::InOut),
        _ => None,
    });
    let fade_speed = cx.curve("FadeSpeed", VixenCurve::flat(40.0));
    let cycle_color = cx.boolean("CycleColor", true);
    let positioning = cx.positioning(orientation);

    let grid = matches!(effect, Effect::Grid | Effect::GridOffset);
    let snowflake_effect = match effect {
        Effect::None => Value::Option("Falling"),
        Effect::RandomDirection => Value::Variant(
            "RandomDirection",
            vec![
                ("min_direction", Value::Int(min_direction)),
                ("max_direction", Value::Int(max_direction)),
            ],
        ),
        Effect::Explode => Value::Option("Explode"),
        Effect::Grid | Effect::GridOffset => Value::Variant(
            if effect == Effect::Grid {
                "Grid"
            } else {
                "GridOffset"
            },
            vec![("columns", Value::Int(columns)), ("rows", Value::Int(rows))],
        ),
    };
    if build_up {
        cx.approximate("SnowBuildUp: a rising band, without landed flakes or mounds");
    }
    if grid && !matches!(movement, Movement::None | Movement::Wrap | Movement::Speed) {
        cx.approximate("SnowFlakeMovement with a grid: flakes move by the X and Y speeds only");
    }
    let x_or_y_varies = motion.iter().any(|(name, value)| {
        matches!(*name, "x_speed_variation" | "y_speed_variation") && *value != Value::Float(0.0)
    });
    if grid && x_or_y_varies {
        cx.approximate("Speed variation with a grid: all flakes move together");
    }
    if matches!(fade, Fade::Out | Fade::InOut) {
        cx.approximate("FadeType: every flake fades so, not only the first ones");
    }
    if matches!(
        color_type,
        ColorType::Palette | ColorType::Range | ColorType::Alternate
    ) && varies(&outer_colors)
    {
        cx.approximate("Colors: sampled as the clip runs, not at each flake's start");
    }
    // Vixen raises the pile `S(BuildUpSpeed, 80, 1) * 10 / F` rows a second;
    // the library `(1 + 0.79 b) / 5`.
    let frame_ms = cx.frame.as_secs_f64() * 1000.0;
    let build_up_speed = Value::follow(&build_up_speed, |v| {
        ((1.0 + 0.79 * v) * 50.0 / frame_ms - 1.0) / 0.79
    });
    let color_type = match color_type {
        ColorType::Range => "Range",
        ColorType::Palette => "Palette",
        ColorType::RainBow => "Rainbow",
        ColorType::Alternate => "Alternate",
    };
    let fade = match fade {
        Fade::None => "None",
        Fade::In => "In",
        Fade::Out => "Out",
        Fade::InOut => "InOut",
    };
    let mut params = vec![
        ("outer_colors", Value::Gradients(outer_colors)),
        ("inner_colors", Value::Gradients(inner_colors)),
        ("flake_type", Value::Option(flake_type)),
        ("forty_five", Value::Bool(forty_five)),
        ("color_type", Value::Option(color_type)),
        ("snowflake_effect", snowflake_effect),
        ("movement", Value::Option(movement.option())),
        ("speed", Value::follow(&center_speed, |v| v)),
        ("speed_variation", Value::follow(&speed_variation, |v| v)),
        ("count", Value::follow(&count, |v| v)),
        ("fade", Value::Option(fade)),
        ("fade_speed", Value::follow(&fade_speed, |v| v)),
        ("cycle_color", Value::Bool(cycle_color)),
        ("random_brightness", Value::Bool(random_brightness)),
        ("snow_build_up", Value::Bool(build_up)),
        ("initial_build_up", Value::Float(initial_build_up / 100.0)),
        ("build_up_speed", build_up_speed),
        ("intensity", Value::follow(&level, |v| v / 100.0)),
        ("positioning", positioning),
    ];
    params.extend(motion);
    Ok(vec![cx.clip(target, "Snowflakes", params)])
}

/// A version 2 single `Color` field as a one-gradient list.
fn color_list_one(
    cx: &mut Context<'_>,
    name: &str,
) -> Option<Vec<donder_language::values::Gradient>> {
    present(cx, name).then(|| vec![solid(cx.color(name, Color::from_bytes([255, 255, 255])))])
}
