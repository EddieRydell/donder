//! Vixen's Vertical Meter: the song's level as a bar along the target's
//! elements, each lit while the level reaches its place, in the meter's
//! color and brightness there. Clips of the library's MeterBar, one meter
//! per node `DepthOfEffect` levels down.

use super::{Context, Outcome, vu_meter};

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let params = vu_meter::linear_settings(cx);
    vu_meter::meters(cx, "MeterBar", params)
}
