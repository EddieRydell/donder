//! Vixen's Candle Flicker: each block of GroupLevel elements walks at random
//! over MinLevel..MaxLevel, a step of about ChangePercentage per flicker,
//! ramping linearly from one flicker to the next. The likeness is a pure
//! function of time: a slow drift over the range plus a hashed step at each
//! flicker, both ramped, with Vixen's jitter of flicker lengths and step
//! sizes.

use super::twinkle::{color_or_white, seed};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let change = cx.double("ChangePercentage", 0.2);
    let change_cap = cx.double("ChangePercentageDeviationCap", 0.5);
    let color = color_or_white(cx, "Color");
    let frequency = cx.int("FlickerFrequency", 20);
    let frequency_cap = cx.double("FlickerFrequencyDeviationCap", 0.25);
    let mut group = cx.int("GroupLevel", 1);
    if group <= 0 {
        group = 1;
    }
    let max_level = cx.double("MaxLevel", 1.0);
    let min_level = cx.double("MinLevel", 0.1);
    if frequency <= 0 || max_level <= 0.0 {
        return Ok(Vec::new());
    }
    if frequency > 100 {
        cx.approximate("FlickerFrequency above 100: played at 100");
    }
    Ok(vec![cx.clip(
        target,
        "Candle",
        vec![
            ("light_color", Value::Color(color)),
            ("flicker_frequency", Value::Float(frequency as f64)),
            // Vixen varies each flicker's length by up to the cap either way;
            // the likeness shifts each flicker by half that.
            ("flicker_variation", Value::Float(frequency_cap)),
            ("change_percentage", Value::Float(change)),
            ("change_variation", Value::Float(change_cap)),
            ("min_level", Value::Float(min_level)),
            ("max_level", Value::Float(max_level)),
            ("group_level", Value::Int(group)),
            ("random_seed", Value::Float(seed(cx))),
        ],
    )])
}
