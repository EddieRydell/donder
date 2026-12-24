//! Compile checked scripts and a selected show into portable VM programs.
//! Reuse a Compiler across editor snapshots to keep unchanged clip programs.
//!
//! ~~~compile_fail
//! use donder_compiler::vm::cost::Work;
//! ~~~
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

mod cache;
mod equations;
mod listing;
mod optimize;
mod script;
mod show;
mod vm;
#[cfg(feature = "tooling")]
pub mod tooling {
    pub use crate::vm::cost::{Bounds, Schedule, Storage, Strip, Work};
}

mod compose;
mod lower;
#[cfg(any(test, feature = "tooling"))]
mod semantics;
#[cfg(any(test, feature = "tooling"))]
pub use semantics::{Observation, Reference, reference};

pub use cache::{Compiler, VmTarget};
#[cfg(not(any(test, feature = "tooling")))]
pub(crate) use compose::application::ProgramConstants;
#[cfg(any(test, feature = "tooling"))]
pub use compose::{application::ProgramConstants, residual::Residual};
pub use script::{LowerError, TargetError};
#[cfg(any(test, feature = "tooling"))]
pub use vm::LiveWords;
#[cfg(not(any(test, feature = "tooling")))]
pub(crate) use vm::LiveWords;

#[cfg(any(test, feature = "tooling"))]
pub use script::{Lowered, compile_application, compile_baseline, compile_definition};

#[cfg(test)]
mod exhaustive;
#[cfg(test)]
mod tests;
