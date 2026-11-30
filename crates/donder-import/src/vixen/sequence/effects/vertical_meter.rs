//! Vixen's Vertical Meter: the song's level as a bar along the target's
//! elements, each lit while the level reaches its place, in the meter's
//! color and brightness there. Clips of the library's MeterBar, one meter
//! per node `DepthOfEffect` levels down.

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
    vu_meter::meters(cx, "MeterBar", params)
}
