//! Deterministic VM lowering shared by resource analysis and final encoding.
use crate::LowerError;
pub(crate) use crate::optimize::Name;
pub(crate) mod candidates;
#[cfg_attr(
    not(any(test, feature = "tooling")),
    expect(unreachable_pub, reason = "exported only by compiler tooling")
)]
pub(crate) mod cost;
mod emit;
pub(crate) mod extraction;
pub(crate) mod facts;
mod fields;
pub(crate) mod fold;
mod function;
pub(crate) mod image;
mod kernel;
pub(crate) mod layout;
pub(crate) mod pipeline;
mod pointwise;
mod prepare;
mod projection;
mod registers;
mod schedule;
mod search;
pub(crate) use registers::{
    Loop, LoopId, LoopSet, Registers, SignalSlots, Slots, Stage1Guard, TheoryExtractView, VReg,
};
mod seed;
mod spatial;
pub(crate) use function::Choice;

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
