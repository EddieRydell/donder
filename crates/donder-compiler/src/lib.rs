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

#[path = "../../rules/surface/show.rs"]
mod composition;
mod console;
#[cfg(feature = "assets")]
mod derive;
#[path = "../../rules/ir/show.rs"]
mod extraction;
#[path = "../../rules/vm/show.rs"]
mod image;
#[path = "../../rules/ir/instance.rs"]
mod instance;
mod ir;
mod lower;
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
        self.compile_show(project, id, retain, None)
    }

    /// As in [Self::compile], also list the IR, its equivalence classes,
    /// the extracted applications and the resulting VM programs.
    pub fn compile_with_listing(
        &mut self,
        project: &DonderProject,
        id: ShowId,
        retain: Retain<'_>,
    ) -> Option<(PreparedShow, String)> {
        let mut listing = String::new();
        let show = self.compile_show(project, id, retain, Some(&mut listing))?;
        Some((show, listing))
    }

    fn compile_show(
        &mut self,
        project: &DonderProject,
        id: ShowId,
        retain: Retain<'_>,
        listing: Option<&mut String>,
    ) -> Option<PreparedShow> {
        let selected = selection::resolve(project, id, retain)?;
        let plan =
            matches!(id, ShowId::Console(_)).then(|| console::RoutingPlan::new(selected.show));
        Some(stage::build(&selected, self, plan.as_ref(), listing))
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
        let prepared = stage::build(&selected, self, Some(&plan), None);
        Some(ArmedConsole {
            prepared,
            controls: plan.controls,
        })
    }
}

#[cfg(test)]
mod tests;
