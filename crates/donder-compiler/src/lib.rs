//! Compile checked scripts and a selected show into portable VM programs.
//! Reuse a Compiler across editor snapshots to reuse unchanged lexical terms and their proofs.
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

mod listing;
mod optimize;
mod script;
mod show;
mod store;
mod vm;
#[cfg(feature = "tooling")]
pub mod tooling {
    pub use crate::vm::cost::{Bounds, Schedule, Storage, Strip, Work};
}

mod compose;
mod database;
mod gpu;
#[cfg(any(test, feature = "tooling"))]
mod semantics;
#[cfg(any(test, feature = "tooling"))]
pub use semantics::{Observation, Reference, reference};

pub use gpu::{GpuProgram, PreparedGpuShow, emit_gpu_programs};
pub use optimize::dag_extract::TargetProfile;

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

/// Hard limits in bytes, inclusive. None leaves a resource unconstrained.
#[derive(Clone, Copy, Debug, Default)]
pub struct VmTarget {
    pub image_limit: Option<usize>,
    pub workspace_limit: Option<usize>,
}

/// The native lexical database can outlive a single show. The current
/// builder owns event identities, VM schedules and physical addresses.
pub struct Compiler {
    pub(crate) target: VmTarget,
    pub(crate) db: database::Database,
    pub(crate) show: show::Addresses,
}
impl Default for Compiler {
    fn default() -> Self {
        Self::new(VmTarget::default())
    }
}

impl Compiler {
    pub fn new(target: VmTarget) -> Self {
        Self {
            target,
            db: database::Database::default(),
            show: Default::default(),
        }
    }
    pub(crate) fn finish(&mut self) {
        // Drop all builder-local show state. Function bodies in `self.db`
        // have no edges back into a show and stay cached across edits.
        self.show = Default::default();
    }
}
