//! Vixen's Waveform: the song's level scrolling along the target's
//! elements, each element `ScrollSpeed` milliseconds behind the one before
//! it. Clips of the library's MeterHistory, one meter per node
//! `DepthOfEffect` levels down.

use super::vu_meter::{self, Defaults};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let mut params = vu_meter::settings(
        cx,
        &Defaults {
            custom: false,
            rising: false,
        },
    );
    params.push(("inverted", Value::Bool(cx.boolean("Inverted", false))));
    params.push((
        "delay",
        Value::Float(cx.int("ScrollSpeed", 10) as f64 / 1000.0),
    ));
    vu_meter::meters(cx, "MeterHistory", params)
}
