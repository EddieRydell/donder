//! AOT-compiled `oatlog` equality-saturation engine, interval bounds, and opcode
//! alphabet used by `donder-compiler`.
//!
//! Kept in its own crate so edits to `donder-compiler` do not re-run the
//! `oatlog` proc-macro or recompile the generated Datalog engine.
#![deny(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented,
        clippy::unwrap_used
    )
)]

mod bounds;
pub mod engine;
mod symbol;

pub use bounds::{Band, Interval};
pub use oatlog::runtime;
pub use symbol::{Name, code};

use donder_language::ir::Domain;

/// Evaluation stage of a variation domain (`0 = constant/param`, `1 = time/input`,
/// `2 = target`, `3 = group`, `4 = pixel/signal`).
pub fn stage(d: Domain) -> u8 {
    if d.per_pixel() {
        4
    } else if d.intersects(Domain::GROUP) {
        3
    } else if d.intersects(Domain::TARGET) {
        2
    } else if d.intersects(Domain::INPUT) || d.intersects(Domain::TIME) {
        1
    } else {
        0
    }
}
