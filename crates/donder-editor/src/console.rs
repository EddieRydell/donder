//! Live console inspector, action grid and per-press parameter links.
//! The timeline and console share composition editing and clip details.
use crate::{
    Focus, Workspace,
    dto::{
        CompositionGuiEdit, GuiField, GuiMember, GuiSite, GuiValue, GuiWindow, Reference,
        SequenceAutomationTarget, SequenceTarget,
    },
    fresh,
    projection::Composition,
    setup::{GuiControlInput, control_input},
    show::{Result, Show, duration, invalid, link, seconds},
};
use donder_model::{
    data::*,
    edit::{Edit, Item, Member, Site},
};
use serde::{Deserialize, Serialize};
use specta::Type;

mod actions;
mod edit;
#[cfg(test)]
mod tests;

const HELD_SECONDS: f64 = 4.0;

macro_rules! records {
    ($(struct $name:ident { $($field:ident : $ty:ty),* $(,)? })*) => {
        $(
            #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
            #[serde(rename_all="camelCase")]
            pub struct $name {$(pub $field:$ty),*}
        )*
    }
}

records! {
    struct ConsolePlayedValue { param:String, from:ConsolePlayedQuantity, window:GuiWindow }
    struct ConsoleControlRef { device:Reference, control:usize }
    struct ConsoleInput { control:ConsoleControlRef, control_name:String }
    struct ConsoleInputControl { control:usize, name:String, notes:bool, input:GuiControlInput }
    struct ConsoleInputDevice { device:Reference, name:String, buttons:Vec<ConsoleInputControl>, axes:Vec<ConsoleInputControl> }
    struct ConsoleOn { id:usize, input:ConsoleInput, event:ConsoleEventKind, actions:Vec<ConsoleAction> }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleGuiDocument {
    #[serde(flatten)]
    pub composition: Composition,
    pub perform_index: usize,
    pub always: Vec<usize>,
    pub events: Vec<ConsoleOn>,
    pub input_devices: Vec<ConsoleInputDevice>,
    pub held_length_seconds: f64,
    pub max_copies: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ConsoleEventKind {
    Press,
    Release,
    Move,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ConsolePlayMode {
    ForTime,
    Held,
    Toggle,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ConsolePlayedQuantity {
    Velocity,
    PitchClass,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum ConsoleParamSource {
    Played { from: ConsolePlayedQuantity },
    Control { control: ConsoleControlRef },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum ConsoleLengthSource {
    Velocity,
    Axis { control: ConsoleControlRef },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum ConsolePlayLength {
    Fixed {
        duration_seconds: f64,
    },
    Scaled {
        by: ConsoleLengthSource,
        shortest_seconds: f64,
        longest_seconds: f64,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum ConsoleAction {
    Play {
        clip_id: usize,
        copies: u32,
        length: ConsolePlayLength,
    },
    Start {
        clip_id: usize,
        length_seconds: f64,
    },
    Stop {
        clip_id: usize,
    },
    Toggle {
        clip_id: usize,
        length_seconds: f64,
    },
    Mark {
        into: usize,
    },
    Set {
        target: SequenceAutomationTarget,
        window: GuiWindow,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum ConsoleGuiEdit {
    Composition {
        edit: CompositionGuiEdit,
    },
    AddEffectAction {
        control: ConsoleControlRef,
        event: ConsoleEventKind,
        mode: ConsolePlayMode,
        initial_color: String,
        effect: Reference,
        target: SequenceTarget,
    },
    AddAlwaysEffect {
        initial_color: String,
        effect: Reference,
        target: SequenceTarget,
    },
    AddAction {
        control: ConsoleControlRef,
        event: ConsoleEventKind,
        action: ConsoleAction,
    },
    ControlParam {
        target: SequenceAutomationTarget,
        source: Option<ConsoleParamSource>,
        window: GuiWindow,
    },
}

pub(crate) fn played(v: &PlayedValue) -> ConsolePlayedValue {
    ConsolePlayedValue {
        param: v.param.0.clone(),
        from: match v.from {
            PlayedQuantity::Velocity => ConsolePlayedQuantity::Velocity,
            PlayedQuantity::PitchClass => ConsolePlayedQuantity::PitchClass,
        },
        window: v.window.into(),
    }
}

fn control_name(c: &InputControl) -> &str {
    match c {
        InputControl::Button { name, .. } | InputControl::Axis { name, .. } => &name.0,
    }
}

impl Workspace {
    pub fn console(&self, id: Id) -> Result<ConsoleGuiDocument> {
        let show = Show::open(
            self.session(),
            &Focus {
                object: Some(id),
                ..Default::default()
            },
        )?;
        let data = show.console_data()?;
        let project = &self.session().project;
        let declarations = || {
            self.session()
                .documents()
                .flat_map(|(_, d)| d.declarations.iter().copied())
        };
        let perform_index = declarations()
            .filter(|&k| project.target(k) == Some(Target::Console))
            .position(|k| k == id)
            .ok_or_else(|| invalid("Unknown console"))?;
        let mut input_devices = vec![];
        for id in declarations() {
            let Some(Declaration::InputDevice(device)) =
                project.objects.get(&id).map(AsRef::as_ref)
            else {
                continue;
            };
            let mut buttons = vec![];
            let mut axes = vec![];
            for (i, c) in device.controls.iter().enumerate() {
                let control = ConsoleInputControl {
                    control: i + 1,
                    name: control_name(c).to_owned(),
                    notes: matches!(
                        c,
                        InputControl::Button {
                            input: ButtonInput::Notes { .. },
                            ..
                        }
                    ),
                    input: control_input(c)?,
                };
                match c {
                    InputControl::Button { .. } => buttons.push(control),
                    InputControl::Axis { .. } => axes.push(control),
                }
            }
            let device = show.reference(id)?;
            input_devices.push(ConsoleInputDevice {
                name: device.object_key.clone(),
                device,
                buttons,
                axes,
            });
        }
        let events = data
            .events
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let input = show.console_input(&e.control)?;
                let actions = e
                    .actions
                    .iter()
                    .map(|a| show.project_action(a))
                    .collect::<Result<_>>()?;
                Ok(ConsoleOn {
                    id: i + 1,
                    input,
                    event: ConsoleEventKind::from(&e.happening),
                    actions,
                })
            })
            .collect::<Result<_>>()?;
        let always = data
            .always
            .iter()
            .map(|a| show.live_clip_id(&a.clip))
            .collect::<Result<_>>()?;
        Ok(ConsoleGuiDocument {
            composition: show.view()?,
            perform_index,
            always,
            events,
            input_devices,
            held_length_seconds: HELD_SECONDS,
            max_copies: 16,
        })
    }
}

impl Show<'_> {
    fn console_data(&self) -> Result<&Console> {
        let Declaration::Console(c) = self
            .session
            .project
            .get(self.id)
            .map_err(|e| invalid(e.message))?
        else {
            return Err(invalid("Expected a console"));
        };
        Ok(c)
    }
    pub(crate) fn always_length(&self, clip: &Clip) -> Option<f64> {
        let c = self.console_data().ok()?;
        c.always
            .iter()
            .find(|a| a.clip.name() == Some(&clip.name.0))
            .map(|a| seconds(a.length))
    }
    fn live_clip_id(&self, link: &Link) -> Result<usize> {
        self.clips
            .iter()
            .position(|c| link.name() == Some(&c.name.0))
            .map(|i| i + 1)
            .ok_or_else(|| invalid("Unknown played clip"))
    }
    fn device(&self, id: Id) -> Result<&InputDevice> {
        let Declaration::InputDevice(device) = self
            .session
            .project
            .get(id)
            .map_err(|e| invalid(e.message))?
        else {
            return Err(invalid("Expected an input device"));
        };
        Ok(device)
    }
    fn console_input(&self, link: &Link) -> Result<ConsoleInput> {
        let device = self.device(link.id)?;
        let (i, c) = device
            .controls
            .iter()
            .enumerate()
            .find(|(_, c)| link.name() == Some(control_name(c)))
            .ok_or_else(|| invalid("Unknown input control"))?;
        Ok(ConsoleInput {
            control: ConsoleControlRef {
                device: self.reference(link.id)?,
                control: i + 1,
            },
            control_name: control_name(c).to_owned(),
        })
    }
    fn control_link(&self, r: &ConsoleControlRef) -> Result<Link> {
        let id = self
            .session
            .find_address(&r.device.path, &r.device.object_key)
            .ok_or_else(|| invalid("Unknown input device"))?;
        let c = self
            .device(id)?
            .controls
            .get(r.control.wrapping_sub(1))
            .ok_or_else(|| invalid("Unknown control"))?;
        Ok(link(id, MemberRef::Name(control_name(c).to_owned())))
    }
}
