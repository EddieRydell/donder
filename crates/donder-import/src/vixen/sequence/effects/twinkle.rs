//! Vixen's Twinkle: random triangular twinkles on each element, or on all in
//! step. Vixen writes them into frames of the profile's frame time; Donder
//! plays them smoothly. Its LevelVariation has no effect in Vixen (the
//! variation it draws rounds to zero), so it is read and plays as it does
//! there.

use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::WHITE;
use donder_language::values::Color;

/// What an effect's `DepthOfEffect` picks under its target, as the
/// library's `Items`: each pixel, each strand, or each member fixture.
pub(super) fn items(cx: &mut Context<'_>, depth: i64) -> Value {
    let Some(node) = cx.target_node() else {
        return Value::Option("Pixels");
    };
    if depth <= 0 {
        return Value::Option("Pixels");
    }
    let nodes = cx.targets.at_depth(node, depth as u32);
    if nodes.iter().all(|node| cx.targets.is_leaf(node)) {
        return Value::Option("Pixels");
    }
    if nodes.iter().all(|node| cx.fixture(node).is_ok()) {
        return Value::Option("Members");
    }
    let strings: Vec<&str> = cx
        .targets
        .strings(node)
        .into_iter()
        .map(|(string, _)| string)
        .collect();
    if nodes.iter().all(|node| strings.contains(node)) {
        return Value::Option("Strands");
    }
    cx.approximate("DepthOfEffect: groups that are no fixtures played as the target's members");
    Value::Option("Members")
}

/// The `System.Drawing.Color` field `name`, an empty color (no known color
/// and no value) reading white, as Vixen's `[OnDeserialized]` hooks set it.
pub(super) fn color_or_white(cx: &mut Context<'_>, name: &str) -> Color {
    let empty = contract::field(cx.data, name).is_some_and(|field| {
        contract::text(field, "state").is_none_or(|state| state.trim() == "0")
    });
    if empty { WHITE } else { cx.color(name, WHITE) }
}

/// A seed for an effect's randomness, from its Vixen instance id.
pub(super) fn seed(cx: &Context<'_>) -> f64 {
    let id = cx.text("ModuleInstanceId").unwrap_or_default();
    let hash = id.bytes().fold(2_166_136_261_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
    });
    f64::from(hash % 1_000_000)
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let coverage = cx.int("AverageCoverage", 50);
    let pulse_ms = cx.int("AveragePulseTime", 400);
    let gradient = cx.gradient("ColorGradient");
    let handling = cx.choice("ColorHandling", "GradientPerPulse", |name| match name {
        "StaticColor" => Some("SingleColor"),
        "GradientThroughWholeEffect" => Some("GradientThroughEffect"),
        "GradientForEachPulse" => Some("GradientPerPulse"),
        "ColorAcrossItems" => Some("GradientAcrossItems"),
        _ => None,
    });
    let depth = cx.int("DepthOfEffect", 0);
    let individual = cx.boolean("IndividualChannels", true);
    // No effect in Vixen.
    let _level_variation = cx.int("LevelVariation", 50);
    // Stored 0..1; Vixen holds a maximum above 1 to 1.
    let maximum = cx.double("MaximumLevel", 1.0).min(1.0);
    let minimum = cx.double("MinimumLevel", 0.0);
    let variation = cx.int("PulseTimeVariation", 30);
    let static_color = color_or_white(cx, "StaticColor");
    if pulse_ms <= 0 {
        return Ok(Vec::new());
    }
    let items = if individual {
        items(cx, depth)
    } else {
        Value::Option("Pixels")
    };
    let handling = if handling == "SingleColor" {
        Value::Variant(
            "SingleColor",
            vec![("static_color", Value::Color(static_color))],
        )
    } else {
        Value::Option(handling)
    };
    // Vixen spaces twinkles at random, exponentially, and lets them overlap;
    // the likeness spaces them in slots of the same mean gap.
    Ok(vec![cx.clip(
        target,
        "Twinkle",
        vec![
            ("color_handling", handling),
            ("gradient", Value::Gradient(gradient)),
            ("minimum_level", Value::Float(minimum)),
            ("maximum_level", Value::Float(maximum)),
            ("average_pulse_time_ms", Value::Int(pulse_ms)),
            (
                "pulse_time_variation",
                Value::Float(variation as f64 / 100.0),
            ),
            // Vixen twinkles at least 1% of the time.
            (
                "average_coverage",
                Value::Float(coverage.max(1) as f64 / 100.0),
            ),
            ("individual_elements", Value::Bool(individual)),
            ("items", items),
            ("random_seed", Value::Float(seed(cx))),
        ],
    )])
}
