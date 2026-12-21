//! Project setup. Form IDs are one-based ordinals in the accepted revision.
//! Edits operate on the workspace candidate and return its model repair plan.
use crate::{
    dto::Reference,
    fresh,
    show::{Result, color, hex, invalid, link},
};
use donder_model::{
    data::{self as d, Declaration, Id, MemberRef, Target},
    edit::{Changes, Edit, Item, Member, Site},
};
use donder_project_io::{ProjectSession, State};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet};

macro_rules! dto {
    ($(struct $ty:ident {$($n:ident:$t:ty),* $(,)?})*) => {$(
        #[derive(Clone,Debug,PartialEq,Serialize,Deserialize,Type)]
        #[serde(rename_all="camelCase")]
        pub struct $ty {$(pub $n:$t),*}
    )*}
}
macro_rules! tagged {
    ($(enum $name:ident {$($variants:tt)*})*) => {$(
        #[derive(Clone,Debug,PartialEq,Serialize,Deserialize,Type)]
        #[serde(tag="type",rename_all="camelCase",rename_all_fields="camelCase")]
        pub enum $name {$($variants)*}
    )*}
}

mod controller;
mod diagnostics;
pub(crate) use diagnostics::problem_site;
mod input;
mod patch;
#[cfg(test)]
mod tests;
pub use controller::{
    ControllerGuiDocument, SetupController, SetupControllerConfig, SetupControllerPort,
    SetupDonderOutput, SetupUniverses,
};
pub(crate) use controller::{controller, controller_edit};
pub use input::{
    GuiControlInput, GuiInputControl, GuiInputControlKind, GuiInputDriver, GuiInputLimits,
    InputDeviceGuiDocument, SetupInputDevice, input_device,
};
pub(crate) use input::{control_input, input_device_edit};
pub use patch::{
    GuiPixelRoute, GuiPixelSpan, GuiRouteEncoding, GuiRouteStart, PatchFixture, PatchGuiDocument,
    RoutePlace, RoutePlacement,
};
pub(crate) use patch::{patch, patch_edit};

dto! {
    struct ProjectGuiDocument {
        path:String, object_key:String, description:Option<String>,
        layout_ref:Reference, controllers:Vec<SetupController>,
        input_devices:Vec<SetupInputDevice>, outputs:PatchGuiDocument,
        consoles:Vec<Reference>, sequences:Vec<Reference>,
        new_console_name:String, new_controller_name:String,
        new_input_device_name:String, new_sequence_name:String,
        key_codes:Vec<String>, input_limits:GuiInputLimits
    }
}
tagged! {
    enum ProjectGuiEdit {
        AddSequence{name:String,initial_color:String},
        AddConsole{name:String,initial_color:String},
        AddController{name:String,config:SetupControllerConfig,ports:Vec<SetupControllerPort>},
        AddInputDevice{name:String,driver:GuiInputDriver,controls:Vec<GuiInputControl>},
    }
}

fn reference(s: &ProjectSession, id: Id) -> Result<Reference> {
    let doc = s
        .owner(id)
        .and_then(|d| s.document(d))
        .ok_or_else(|| invalid("Missing document"))?;
    Ok(Reference {
        path: doc.path.clone(),
        object_key: s.project.names[&id].clone(),
    })
}

pub(crate) fn project(s: &ProjectSession) -> Result<ProjectGuiDocument> {
    let mut consoles = Vec::new();
    let mut sequences = Vec::new();
    let mut input_devices = Vec::new();
    for (_, doc) in s.documents() {
        for &id in &doc.declarations {
            match (doc.state, s.project.target(id)) {
                (State::Deferred, _) | (_, Some(Target::Sequence)) => {
                    sequences.push(reference(s, id)?)
                }
                (_, Some(Target::Console)) => consoles.push(reference(s, id)?),
                (_, Some(Target::InputDevice)) => input_devices.push(input::view(s, id)?),
                _ => {}
            }
        }
    }
    let outputs = patch(s)?;
    let name = |stem: &str| fresh(stem, |n| s.project.names.values().any(|t| t == n));
    let settings = s.project.settings().map_err(|e| invalid(e.message))?;
    let Reference { path, object_key } = reference(s, s.project.root)?;
    Ok(ProjectGuiDocument {
        path,
        object_key,
        description: settings.description.clone(),
        layout_ref: reference(s, settings.layout.id)?,
        controllers: outputs.controllers.clone(),
        outputs,
        input_devices,
        sequences,
        consoles,
        new_controller_name: name("controller"),
        new_console_name: name("console"),
        new_input_device_name: name("input_device"),
        new_sequence_name: name("sequence"),
        key_codes: input::keys(),
        input_limits: input::LIMITS,
    })
}

pub(crate) fn project_edit(s: &mut ProjectSession, edit: ProjectGuiEdit) -> Result<Changes> {
    use ProjectGuiEdit::*;
    let (dir, name, target) = match &edit {
        AddSequence { name, .. } => ("sequences", name, Target::Sequence),
        AddConsole { name, .. } => ("consoles", name, Target::Console),
        AddController { name, .. } => ("controllers", name, Target::Controller),
        AddInputDevice { name, .. } => ("input_devices", name, Target::InputDevice),
    };
    let doc = s.create_document(format!("{dir}/{name}.data.donder"))?;
    let owner = s.reserve(doc, name.clone(), target)?;
    let value = match edit {
        AddController { config, ports, .. } => Declaration::Controller(d::Controller {
            description: None,
            protocol: controller::protocol(config, ports)?,
        }),
        AddInputDevice {
            driver, controls, ..
        } => Declaration::InputDevice(input::device(owner, None, driver, controls)?),
        AddSequence { initial_color, .. } | AddConsole { initial_color, .. } => {
            let name = "default".to_owned();
            let layers = vec![d::Layer {
                name: d::Name(name.clone()),
                description: None,
                color: color(&initial_color)?,
                enabled: true,
            }];
            let graph = d::Graph {
                nodes: vec![
                    d::Node::LayerNode {
                        layer: link(owner, MemberRef::Name(name.clone())),
                        position: (80., 120.),
                    },
                    d::Node::RootNode {
                        position: (720., 120.),
                    },
                ],
                edges: vec![d::Edge {
                    from: link(owner, MemberRef::Layer(name)),
                    to: link(owner, MemberRef::Root),
                }],
            };
            if target == Target::Sequence {
                Declaration::Sequence(d::Sequence {
                    description: None,
                    duration: d::Duration(200_000_000_000),
                    frame_rate: 144,
                    audio: None,
                    marks: vec![],
                    layers,
                    clips: vec![],
                    graph,
                })
            } else {
                Declaration::Console(d::Console {
                    description: None,
                    frame_rate: 144,
                    marks: vec![],
                    layers,
                    clips: vec![],
                    graph,
                    always: vec![],
                    events: vec![],
                })
            }
        }
    };
    s.apply(&[Edit::Insert {
        owner,
        index: None,
        item: Item::Object(value),
    }])
}

fn rejected(site: Site, message: impl Into<Box<str>>) -> donder_project_io::SaveError {
    donder_project_io::SaveError::Rejected(Box::new(donder_model::edit::Rejection {
        site,
        message: message.into(),
    }))
}

fn unique_ids(mut ids: impl Iterator<Item = usize>) -> Result<()> {
    let mut used = BTreeSet::new();
    if ids.any(|i| i == 0 || !used.insert(i)) {
        return Err(invalid("Invalid or repeated form ID"));
    }
    Ok(())
}

/// Rename before replacing the ordered list. Temporary names permit swaps,
/// and prevent a new row reusing a deleted name from inheriting its routes or
/// events. Temporary names exist only within the typed model batch.
fn renames<'a>(
    owner: Id,
    kind: fn(String) -> Member,
    old: impl Iterator<Item = &'a str>,
    new: impl Iterator<Item = (usize, &'a str)>,
) -> Vec<Edit> {
    let new = new.collect::<BTreeMap<_, _>>();
    let old = old.collect::<Vec<_>>();
    let existing = old.iter().copied().collect::<BTreeSet<_>>();
    let mut used = old
        .iter()
        .chain(new.values())
        .map(|v| v.to_string())
        .collect::<BTreeSet<_>>();
    let mut first = Vec::new();
    let mut last = Vec::new();
    for (i, prior) in old.into_iter().enumerate() {
        let next = new.get(&(i + 1));
        if next == Some(&prior) || (next.is_none() && !new.values().any(|&v| v == prior)) {
            continue;
        }
        if let Some(name) = next
            && !existing.contains(name)
        {
            first.push(Edit::Rename(
                Site::member(owner, kind(prior.to_owned())),
                name.to_string(),
            ));
            continue;
        }
        let temp = fresh(&format!("temporary_{i}"), |v| used.contains(v));
        used.insert(temp.clone());
        first.push(Edit::Rename(
            Site::member(owner, kind(prior.to_owned())),
            temp.clone(),
        ));
        if let Some(name) = next {
            last.push(Edit::Rename(
                Site::member(owner, kind(temp)),
                name.to_string(),
            ));
        }
    }
    first.extend(last);
    first
}
