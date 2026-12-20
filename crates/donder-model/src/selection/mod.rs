//! Resolve authoring identities once, before lowering anything for playback.

mod composition;
mod console;
mod retention;
mod routing;
mod stage;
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

#[derive(Debug)]
pub struct SelectionError;
impl std::fmt::Display for SelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("show or selected output could not be resolved")
    }
}
impl std::error::Error for SelectionError {}
pub struct SelectedShow<'a> {
    selection: Selection<'a>,
    plan: Option<console::RoutingPlan<'a>>,
}
impl DonderProject {
    pub fn show(&self, id: ShowId, retain: Retain<'_>) -> Result<SelectedShow<'_>, SelectionError> {
        let selection = resolve(self, id, retain).ok_or(SelectionError)?;
        let plan =
            matches!(id, ShowId::Console(_)).then(|| console::RoutingPlan::new(selection.show));
        Ok(SelectedShow { selection, plan })
    }
}
impl<'a> SelectedShow<'a> {
    pub fn timing(&self) -> &donder_language::SequenceTiming {
        self.selection.show.timing()
    }
    pub fn program(&self) -> donder_language::surface::show::CheckedShow<'a> {
        stage::build(&self.selection, self.plan.as_ref())
    }
    pub fn outputs(&self) -> impl ExactSizeIterator<Item = (u32, &ControllerId, ControllerOutput)> {
        self.selection
            .outputs
            .iter()
            .map(|o| (o.controller_index, o.controller, o.output))
    }
    pub fn controls(&self) -> &[crate::ControlRef] {
        self.plan.as_ref().map_or(&[], |p| &p.controls)
    }
}

use crate::Layout;
use crate::PixelRoute;
use crate::{AcceptedShow, DonderProject, ShowId};
use crate::{ControllerId, ControllerOutput};
use indexmap::IndexSet;

/// One output record of the prepared show, and its width in bytes.
pub(crate) struct SelectedOutput<'a> {
    pub(crate) controller_index: u32,
    pub(crate) controller: &'a ControllerId,
    pub(crate) output: ControllerOutput,
    pub(crate) width: u32,
}

/// What plays, a sequence or a console, and the parts of the project it
/// plays on.
pub(crate) struct Selection<'a> {
    pub(crate) show: AcceptedShow<'a>,
    pub(crate) compact: bool,
    pub(crate) layout: &'a Layout,
    pub(crate) geometry: &'a [(crate::FixtureId, donder_language::FixtureGeometry)],
    pub(crate) pixel_routes: &'a [PixelRoute],
    pub(crate) routes: &'a indexmap::IndexMap<crate::PixelRouteId, crate::PlaybackRoute>,
    pub(crate) outputs: Vec<SelectedOutput<'a>>,
}

/// `show` on the project's layout and controllers.
pub(crate) fn resolve<'a>(
    project: &'a DonderProject,
    show: ShowId,
    retain: Retain<'_>,
) -> Option<Selection<'a>> {
    let show = project.accepted(show)?;
    let layout = project.layout();
    // Project admission proves every controller index fits u32.
    let controllers = project
        .reusable::<crate::Controller>()
        .iter()
        .enumerate()
        .map(|(index, (id, controller))| (index as u32, id, controller))
        .collect::<Vec<_>>();
    let mut outputs = Vec::new();
    let all = |controller_index, id: &'a crate::ControllerId, controller: &'a crate::Controller| {
        controller
            .outputs()
            .into_iter()
            .map(move |(output, width)| SelectedOutput {
                controller_index,
                controller: id,
                output,
                width,
            })
    };
    match retain {
        Retain::All => {
            for (controller_index, id, controller) in controllers {
                outputs.extend(all(controller_index, id, controller));
            }
        }
        Retain::Controllers(requested) => {
            let mut seen = IndexSet::new();
            for id in requested {
                if !seen.insert(id) {
                    continue;
                }
                let (controller_index, id, controller) = controllers
                    .iter()
                    .copied()
                    .find(|(_, candidate, _)| *candidate == id)?;
                outputs.extend(all(controller_index, id, controller));
            }
        }
        Retain::Outputs(requested) => {
            let mut seen = IndexSet::new();
            for (id, output) in requested {
                if !seen.insert((id, output)) {
                    continue;
                }
                let (controller_index, id, controller) = controllers
                    .iter()
                    .copied()
                    .find(|(_, candidate, _)| *candidate == id)?;
                outputs.push(SelectedOutput {
                    controller_index,
                    controller: id,
                    output: *output,
                    width: controller.output_width(*output)?,
                });
            }
        }
    }
    Some(Selection {
        show,
        compact: !matches!(retain, Retain::All),
        layout: layout.object(),
        geometry: layout.playback_geometry(),
        pixel_routes: &project.root().routes,
        routes: project.playback_routes(),
        outputs,
    })
}
