//! Compile checked scripts and a selected show into portable VM programs.
//! Reuse a Compiler across editor snapshots to keep unchanged clip programs.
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

#[path = "../../rules/ir/application.rs"]
mod application;
#[path = "../../rules/surface/show.rs"]
mod composition;
mod console;
#[cfg(feature = "assets")]
mod derive;
#[path = "../../rules/ir/show.rs"]
mod extraction;
#[path = "../../rules/vm/show.rs"]
mod image;
mod ir;
#[path = "../../rules/ir/layout.rs"]
mod layout;
mod lower;
#[path = "../../rules/surface/application.rs"]
mod operands;
#[path = "../../rules/ir/partial.rs"]
mod partial;
mod programs;
mod retention;
mod routing;
mod script;
mod selection;
mod shape;
#[path = "../../rules/ir/signals.rs"]
mod signals;
#[path = "../../rules/surface/sequence.rs"]
mod stage;
pub mod work;

use donder_model::{ConsoleId, ControllerId, ControllerOutput, DonderProject, SequenceId, ShowId};

pub use application::{LiveWords, ProgramConstants, Residual};
pub use console::ArmedConsole;
#[cfg(feature = "assets")]
pub use derive::derive;
pub use donder_runtime::PreparedShow;
pub use lower::{LowerError, Lowered};
pub use programs::{Compiler, ShowCost};
pub use script::{CompileError, compile_application, compile_baseline, compile_definition};

/// Which hardware outputs a show keeps. Explicit lists preserve first-occurrence
/// order and treat repeated entries as a set. An empty list selects no outputs.
/// Each output is one record of the prepared show: an E1.31 or Art-Net
/// controller's channels across all its universes, or one Donder port.
#[derive(Clone, Copy, Debug)]
pub enum Retain<'a> {
    All,
    Controllers(&'a [ControllerId]),
    Outputs(&'a [(ControllerId, ControllerOutput)]),
}

/// Compile a sequence once. For repeated edits retain a [Compiler] instead.
pub fn compile_sequence(
    project: &DonderProject,
    sequence: &SequenceId,
    retain: Retain<'_>,
) -> Result<PreparedShow, CompileError> {
    Compiler::default().compile(project, ShowId::Sequence(*sequence), retain)
}

impl Compiler {
    /// Compile an accepted show for the selected outputs. A missing show or
    /// unresolved output selection is distinct from a target limitation.
    pub fn compile(
        &mut self,
        project: &DonderProject,
        id: ShowId,
        retain: Retain<'_>,
    ) -> Result<PreparedShow, CompileError> {
        self.compile_show(project, id, retain, None)
    }

    /// As in [Self::compile], also list the IR, its equivalence classes,
    /// the extracted applications and the resulting VM programs.
    pub fn compile_with_listing(
        &mut self,
        project: &DonderProject,
        id: ShowId,
        retain: Retain<'_>,
    ) -> Result<(PreparedShow, String), CompileError> {
        let mut listing = String::new();
        let show = self.compile_show(project, id, retain, Some(&mut listing))?;
        Ok((show, listing))
    }

    fn compile_show(
        &mut self,
        project: &DonderProject,
        id: ShowId,
        retain: Retain<'_>,
        listing: Option<&mut String>,
    ) -> Result<PreparedShow, CompileError> {
        self.frontier.clear();
        let selected = selection::resolve(project, id, retain).ok_or(CompileError::Selection)?;
        let plan =
            matches!(id, ShowId::Console(_)).then(|| console::RoutingPlan::new(selected.show));
        stage::build(&selected, self, plan.as_ref(), listing)
    }

    /// Compile a live console and return the control map for its input events.
    pub fn arm(
        &mut self,
        project: &DonderProject,
        console: &ConsoleId,
        retain: Retain<'_>,
    ) -> Result<ArmedConsole, CompileError> {
        self.frontier.clear();
        let selected = selection::resolve(project, ShowId::Console(*console), retain)
            .ok_or(CompileError::Selection)?;
        let plan = console::RoutingPlan::new(selected.show);
        let prepared = stage::build(&selected, self, Some(&plan), None)?;
        Ok(ArmedConsole {
            prepared,
            controls: plan.controls,
        })
    }
}

#[cfg(test)]
mod tests;
