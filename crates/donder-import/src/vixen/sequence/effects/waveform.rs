//! Vixen's Waveform: the song's level scrolling along the target's
//! elements, each element `ScrollSpeed` milliseconds behind the one before
//! it. Clips of the library's MeterHistory, one meter per node
//! `DepthOfEffect` levels down.

use super::{Context, Outcome, vu_meter};
use crate::vixen::sequence::clip::Value;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let mut params = vu_meter::linear_settings(cx);
    params.push((
        "delay",
        Value::Float(cx.int("ScrollSpeed", 10) as f64 / 1000.0),
    ));
    vu_meter::meters(cx, "MeterHistory", params)
}
