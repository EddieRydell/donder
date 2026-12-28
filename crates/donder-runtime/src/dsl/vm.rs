mod context;
pub(crate) use context::NoSignals;
mod assets;
#[cfg(not(feature = "iram"))]
mod row;
mod strip;
mod workspace;

pub(crate) use strip::{
    Bound, Contributions, Extent, Pixels, QueryBypass, STRIP, ScanQuery, Strip, StripSignals,
};
pub(crate) use workspace::{OUTSIDE, StripSlots, StripWorkspace};

use donder_language::{time::SampleDuration, time::SampleTime};

#[derive(Clone, Copy, Debug)]
pub(crate) struct RunContext {
    pub time: SampleDuration,
    pub duration: SampleDuration,
    /// The sequence's frames per second.
    pub frame_rate: f32,
    pub pixel_count: i32,
    /// The show time its time counts from.
    pub origin: SampleTime,
}
