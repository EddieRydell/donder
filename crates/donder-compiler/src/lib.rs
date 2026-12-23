//! Compile checked scripts and a selected show into portable VM programs.
//! Reuse a Compiler across editor snapshots to keep unchanged clip programs.
//!
//! ~~~compile_fail
//! use donder_compiler::vm::cost::Target;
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
#[cfg(feature = "tooling")]
mod experiment;
mod listing;
mod optimize;
mod script;
mod show;
mod vm;
#[cfg(feature = "tooling")]
pub mod tooling {
    pub use crate::experiment::{SearchConfig, SearchStats, profile, with_config, without_rule};
    pub use crate::vm::cost::{
        Bounds, Estimate, MemoryPolicy, Schedule, Storage, Strip, Target, Totals, Work,
    };
}

mod compose;
mod lower;
mod semantics;
#[cfg(any(test, feature = "tooling"))]
pub use semantics::{Observation, Reference, reference};

#[cfg(any(test, feature = "tooling"))]
pub use cache::ShowCost;
pub use cache::{Compiler, VmTarget};
#[cfg(any(test, feature = "tooling"))]
pub use compose::application::{ProgramConstants, Residual};
#[cfg(not(any(test, feature = "tooling")))]
pub(crate) use compose::application::{ProgramConstants, Residual};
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
