//! Deterministic VM lowering shared by resource analysis and final encoding.
use crate::LowerError;
use donder_language::ir::structural_operands;
mod compact;
mod cull;
mod emit;
pub(crate) mod facts;
mod fields;
pub(crate) mod fold;
mod function;
mod kernel;
mod pointwise;
mod premises;
mod projection;
mod schedule;
mod search;
mod seed;
mod spatial;
mod stencil;
pub(crate) use compact::compact;
pub(crate) use cull::cull;
pub(crate) use function::Choice;
pub(crate) use kernel::pair_factors;
pub(crate) use stencil::tap;

pub(crate) use schedule::{baseline, schedule, share_loop_index};
/// Execution annotations on a closed body preserve its observable value.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Execution {
    pub(crate) baseline: bool,
    pub(crate) store: bool,
    pub(crate) search: bool,
    /// Factor pure reduction terms through quantized pixel coordinates.
    pub(crate) keyed: bool,
    pub(crate) tiled: bool,
    /// Visit pixel blocks intersecting a reduction's disk, in source order.
    pub(crate) spatial: bool,
    pub(crate) product: bool,
    pub(crate) vector: bool,
    pub(crate) fuse: bool,
}

/// The live store words a console invocation's live binding reads: its live
/// automation's first word (its value; its integral's base and the time
/// that base holds from follow), and the word holding that integral at the
/// invocation's start, or none for an operator, which starts with the
/// session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LiveWords {
    pub value: u32,
    pub snapshot: Option<u32>,
}

impl LiveWords {
    pub(crate) fn fields(&self, mut input: impl FnMut(u32) -> u32) -> crate::show::LiveInput {
        crate::show::LiveInput {
            value: input(self.value),
            base: input(self.value + 1),
            since: input(self.value + 2),
            snapshot: self.snapshot.map(input),
        }
    }
}
