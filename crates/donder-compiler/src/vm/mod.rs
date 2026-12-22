//! Deterministic VM lowering shared by resource analysis and final encoding.
use crate::LowerError;
use donder_language::ir::structural_operands;
pub(crate) mod candidates;
mod compact;
#[cfg_attr(
    not(any(test, feature = "tooling")),
    expect(unreachable_pub, reason = "exported only by compiler tooling")
)]
pub(crate) mod cost;
mod cull;
mod emit;
pub(crate) mod extract;
pub(crate) mod extraction;
pub(crate) mod facts;
mod fields;
mod fixed;
pub(crate) use fixed::frontier;
pub(crate) mod fold;
mod function;
pub(crate) mod image;
mod kernel;
pub(crate) mod layout;
pub(crate) mod pipeline;
mod pointwise;
mod premises;
mod prepare;
mod projection;
mod schedule;
mod search;
mod seed;
mod spatial;
mod specialize;
mod stencil;
pub(crate) use compact::compact;
pub(crate) use cull::cull;
pub(crate) use function::Choice;
pub(crate) use kernel::pair_factors;
pub(crate) use stencil::tap;

#[cfg(any(test, feature = "tooling"))]
pub(crate) use schedule::baseline;
pub(crate) use schedule::{schedule, share_loop_index};
/// Execution annotations on a closed body preserve its observable value.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Execution {
    pub(crate) baseline: bool,
    /// Place body-only literals with their consumers instead of in the query.
    pub(crate) local_literals: bool,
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
#[cfg_attr(
    not(any(test, feature = "tooling")),
    expect(unreachable_pub, reason = "exported only by compiler tooling")
)]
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
