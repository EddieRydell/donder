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

mod composition;
mod console;
#[cfg(feature = "assets")]
mod derive;
mod instance;
mod lower;
mod programs;
mod retention;
mod routing;
mod script;
mod selection;
mod shape;
mod stage;
pub mod work;

use donder_model::{ConsoleId, ControllerId, ControllerOutput, DonderProject, SequenceId, ShowId};

pub use console::ArmedConsole;
#[cfg(feature = "assets")]
pub use derive::derive;
pub use donder_runtime::PreparedShow;
pub use instance::{Instance, Instantiate, LiveWords, ProgramConstants};
pub use lower::Lowered;
pub use programs::Compiler;
pub use script::{analyze_script, compile_baseline, compile_script};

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
) -> Option<PreparedShow> {
    Compiler::default().compile(project, ShowId::Sequence(*sequence), retain)
}

impl Compiler {
    /// Compile an accepted show for the selected outputs. A missing show or
    /// unresolved output selection returns None. Script diagnostics belong
    /// to project checking, before any particular show is selected.
    pub fn compile(
        &mut self,
        project: &DonderProject,
        id: ShowId,
        retain: Retain<'_>,
    ) -> Option<PreparedShow> {
        match id {
            ShowId::Sequence(_) => {
                let selected = selection::resolve(project, id, retain)?;
                Some(stage::build(&selected, self, None))
            }
            ShowId::Console(console) => self
                .arm(project, &console, retain)
                .map(|armed| armed.prepared),
        }
    }

    /// Compile a live console and return the control map for its input events.
    pub fn arm(
        &mut self,
        project: &DonderProject,
        console: &ConsoleId,
        retain: Retain<'_>,
    ) -> Option<ArmedConsole> {
        let selected = selection::resolve(project, ShowId::Console(*console), retain)?;
        let plan = console::RoutingPlan::new(selected.show);
        let prepared = stage::build(&selected, self, Some(&plan));
        Some(ArmedConsole {
            prepared,
            controls: plan.controls,
        })
    }
}

#[cfg(test)]
mod tests;
