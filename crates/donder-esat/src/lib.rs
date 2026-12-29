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

mod affine;
mod bounds;
pub mod confluent;
mod cull;
pub mod engine;
mod loops;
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

/// Execution-frequency multiplier for an evaluation stage (`0..=4`).
pub const fn stage_weight(stage: u8) -> u128 {
    match stage {
        0 | 1 => 1,
        2 | 3 => 4,
        _ => 128,
    }
}

/// Relative runtime cost of an IR opcode on the target VM / ESP32.
/// Shared by e-saturation extraction and whole-show lexical scoring.
pub fn op_weight(op: Name) -> u128 {
    match op {
        Name::Power => 24,
        Name::Sin | Name::Cos | Name::Tan | Name::Exp | Name::Log | Name::Atan2 => 16,
        Name::Sqrt => 12,
        Name::Hsv => 6,
        Name::Smoothstep => 5,
        Name::Divide | Name::Remainder => 4,
        Name::Mix => 3,
        _ => 1,
    }
}
