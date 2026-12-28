mod vm;

#[cfg(feature = "host")]
pub(crate) use vm::NoSignals;
pub(crate) use vm::{
    Bound, Contributions, Extent, OUTSIDE, Pixels, QueryBypass, RunContext, STRIP, ScanQuery,
    Strip, StripSignals, StripSlots, StripWorkspace,
};
