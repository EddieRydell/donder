//! Vixen's Pulse: every element of the target follows the level curve in the
//! gradient's colors over the effect. Exact.

use super::chase::ramp;
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let gradient = cx.gradient("ColorGradient");
    let level = cx.curve("LevelCurve", ramp());
    Ok(vec![cx.clip(
        target,
        "Pulse",
        vec![
            ("gradient", Value::Gradient(gradient)),
            ("pulse_shape", Value::Curve(level.normalized())),
        ],
    )])
}
