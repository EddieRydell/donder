//! Vixen's Set Level: one color at one level on every element of the target
//! for the whole effect. Exact.

use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::WHITE;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let color = cx.rgb("color", WHITE);
    let level = cx.double("level", 1.0);
    Ok(vec![cx.clip(
        target,
        "SetLevel",
        vec![
            ("light_color", Value::Color(color)),
            ("intensity", Value::Float(level)),
        ],
    )])
}
