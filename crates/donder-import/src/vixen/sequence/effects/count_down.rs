//! Vixen's Countdown: the seconds left, or a count down or up from a time,
//! one number a second in a system font, with Vixen's film spinner. One
//! clip of the library's Countdown.

use super::text::{self, RED};
use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{self, VixenCurve};
use donder_language::values::Color;

/// .NET's `Color.LightSalmon`.
const LIGHT_SALMON: Color = Color {
    red: 1.0,
    green: 160.0 / 255.0,
    blue: 122.0 / 255.0,
};

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    // Old files had one gradient for the text and the spinner.
    let legacy = contract::field(cx.data, "Colors")
        .is_some()
        .then(|| cx.gradient("Colors"));
    let fallback = |color| vec![legacy.clone().unwrap_or_else(|| values::solid(color))];
    let colors = cx.gradients("GradientColors", fallback(RED));
    let colors = if colors.is_empty() {
        fallback(RED)
    } else {
        colors
    };
    let spinner_colors = cx.gradients("SpinnerColors", fallback(LIGHT_SALMON));
    let spinner_colors = if spinner_colors.is_empty() {
        fallback(LIGHT_SALMON)
    } else {
        spinner_colors
    };
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let direction = cx.choice("Direction", "None", |text| match text {
        "Left" => Some("Left"),
        "Right" => Some("Right"),
        "Up" => Some("Up"),
        "Down" => Some("Down"),
        "Rotate" => Some("Turn"),
        "None" => Some("None"),
        "Random" => Some("Random"),
        _ => None,
    });
    let minutes = cx.choice("TimeFormat", false, |text| match text {
        "Minutes" => Some(true),
        "Seconds" => Some(false),
        _ => None,
    });
    // Vixen reads the time with Convert.ToInt16; anything else counts from 0.
    let start_at = cx
        .text("CountDownTime")
        .map_or(10, |text| text.parse::<i16>().unwrap_or(0));
    let speed = cx.int("Speed", 1) as f64;
    let center_stop = cx.boolean("CenterStop", false);
    // Fade and TextMode are fields rendering does not read.
    let _ = cx.boolean("Fade", true);
    let _ = cx.text("TextMode");
    let per_second = cx.boolean("PerIteration", false);
    let mode = cx.choice(
        "GradientMode",
        text::gradient_mode("AcrossElement").unwrap_or_else(|| unreachable!()),
        text::gradient_mode,
    );
    let spinner_direction = cx.choice("SpinnerGradientMode", "Across", |text| match text {
        "Horizontal" => Some("Across"),
        "Vertical" => Some("Down"),
        "Diagonal" => Some("Diagonal"),
        "ReverseDiagonal" => Some("BackDiagonal"),
        _ => None,
    });
    let y_curve = cx.curve("YOffsetCurve", VixenCurve::flat(50.0));
    let x_curve = cx.curve("XOffsetCurve", VixenCurve::flat(50.0));
    let font_scale = cx.curve("FontScaleCurve", VixenCurve::flat(100.0));
    let angle = cx.curve("AngleCurve", VixenCurve(vec![(0.0, 0.0), (100.0, 100.0)]));
    let font = text::read_font(cx, "Font", "Arial, 20pt");
    let orientation = cx.choice("Orientation", "Vertical", text::orientation);
    let count = cx.choice("CountDownType", "ToEnd", |text| match text {
        "Effect" => Some("ToEnd"),
        "CountDown" => Some("Down"),
        "CountUp" => Some("Up"),
        _ => None,
    });
    let fade = cx.choice("CountDownFade", "InOut", |text| match text {
        "None" | "In" | "Out" | "InOut" => Some(match text {
            "None" => "None",
            "In" => "In",
            "Out" => "Out",
            _ => "InOut",
        }),
        _ => None,
    });
    let sizing = cx.choice("SizeMode", "Fixed", |text| match text {
        "None" => Some("Fixed"),
        "Shrink" => Some("Shrink"),
        "Grow" => Some("Grow"),
        _ => None,
    });
    let spinner = cx.boolean("Spinner", false);

    let grid = text::grid(cx, orientation);
    if grid.locations {
        cx.approximate("Locations: the font sized on a nominal 100-cell grid");
    }
    let points = if grid.locations {
        (font.points * grid.height / grid.strings as f64).floor()
    } else {
        font.points
    };
    let line = text::line_cells(points);
    let size = line / grid.height;
    let file = text::font_file(cx, &font);
    let Some(font) = text::font_value(file, line) else {
        return Ok(Vec::new());
    };
    let whole = (0.0, 1.0);
    // Vixen halves the offsets of the axis the text does not move along.
    let x_share = if matches!(direction, "Up" | "Down") {
        0.5
    } else {
        1.0
    };
    let y_share = 0.5 * (1.0 + size / 2.0);
    if direction == "Random"
        && (x_curve.constant() != Some(50.0) || y_curve.constant() != Some(50.0))
    {
        cx.approximate("Direction Random with offsets: offsets as for still text");
    }
    if spinner && sizing != "Fixed" {
        cx.approximate("Spinner with SizeMode Grow or Shrink: the spinner keeps its size");
    }
    if grid.locations && (x_curve.constant() != Some(50.0) || y_curve.constant() != Some(50.0)) {
        cx.approximate("Offsets on Locations: shares of a nominal 100-cell grid");
    }
    let size = if sizing == "Fixed" {
        text::windowed(&font_scale, whole, |c| size * (1.0 + 0.99 * c) / 100.0, &[])
    } else {
        Value::Float(size)
    };
    let seed = (cx.node.start.as_millis() % 1_000_000) as f64;
    Ok(vec![cx.clip(
        target,
        "Countdown",
        vec![
            ("font", font),
            ("colors", Value::Gradients(colors)),
            ("count", Value::Option(count)),
            ("start_at", Value::Float(f64::from(start_at.max(0)))),
            ("minutes", Value::Bool(minutes)),
            ("fade", Value::Option(fade)),
            ("sizing", Value::Option(sizing)),
            ("size", size),
            ("positioning", grid.positioning),
            ("movement", Value::Option(direction)),
            ("speed", Value::Float(speed)),
            ("per_second", Value::Bool(per_second)),
            ("center_stop", Value::Bool(center_stop)),
            (
                "x_offset",
                text::windowed(
                    &x_curve,
                    whole,
                    |c| x_share * (2.0 * c - 100.0) / 100.0,
                    &[],
                ),
            ),
            (
                "y_offset",
                text::windowed(
                    &y_curve,
                    whole,
                    |c| y_share * (2.0 * c - 100.0) / 100.0,
                    &[],
                ),
            ),
            ("angle", text::windowed(&angle, whole, |c| c * 3.6, &[])),
            (
                "intensity",
                text::windowed(&level, whole, |c| c / 100.0, &[]),
            ),
            (
                "gradient_over",
                Value::Option(if mode.over_text { "Text" } else { "Target" }),
            ),
            ("gradient_direction", Value::Option(mode.direction)),
            ("spinner", Value::Bool(spinner)),
            ("spinner_colors", Value::Gradients(spinner_colors)),
            ("spinner_direction", Value::Option(spinner_direction)),
            ("random_seed", Value::Float(seed)),
        ],
    )])
}
