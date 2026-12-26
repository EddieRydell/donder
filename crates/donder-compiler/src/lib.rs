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

mod equations;
mod ir;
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
    pub(crate) db: lower::Database,
    pub(crate) show: show::Addresses,
    show_tables: Vec<String>,
    row_limit: Option<usize>,
}
impl Default for Compiler {
    fn default() -> Self {
        Self::new(VmTarget::default())
    }
}

impl Compiler {
    pub fn new(target: VmTarget) -> Self {
        let (eg, show_tables) = equations::fresh_show();
        Self {
            target,
            db: lower::Database::from_egraph(eg),
            show: Default::default(),
            show_tables,
            row_limit: None,
        }
    }
    pub(crate) fn finish(&mut self) {
        // Drop all references to the builder at the same time as its
        // native tables. Function bodies have no edges back into a show.
        self.show = Default::default();
        for name in &self.show_tables {
            equations::checked(self.db.eg.clear_function(name));
        }
        // An egglog database retains old terms and their proofs. Bound edit
        // history by one additional show's worth of rows. All native handles
        // die with the database, after the VM has taken its own immutable image.
        let rows = self.db.eg.num_tuples();
        let limit = self.row_limit.get_or_insert_with(|| rows.saturating_mul(2));
        if rows > *limit {
            *self = Self::new(self.target);
        }
    }
}
