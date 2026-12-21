use super::*;
use d::{AxisInput as A, ButtonInput as B, InputControl as C, InputDriver as D};

dto! {
    struct InputDeviceGuiDocument{description:Option<String>,device:SetupInputDevice,key_codes:Vec<String>,input_limits:GuiInputLimits}
    struct SetupInputDevice{source_ref:Reference,name:String,driver:GuiInputDriver,controls:Vec<GuiInputControl>}
    struct GuiInputControl{id:usize,name:String,description:Option<String>,kind:GuiInputControlKind,input:GuiControlInput}
    struct GuiInputLimits{max_channel:u8,max_control_change:u8,max_note:u8,max_osc_argument:u8}
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum GuiInputControlKind {
    Button,
    Axis,
}
tagged! {
    enum GuiInputDriver{Keyboard,Midi{port:Option<String>},Osc{port:u16}}
    enum GuiControlInput{
        Key{code:String},Notes{low:u8,high:u8,channel:Option<u8>},
        ControlChange{number:u8,channel:Option<u8>},PitchBend{channel:Option<u8>},
        Address{path:String,argument:u8},AddressRange{path:String,argument:u8,low:f32,high:f32}
    }
}

pub(super) const LIMITS: GuiInputLimits = GuiInputLimits {
    max_channel: 16,
    max_control_change: 119,
    max_note: 127,
    max_osc_argument: 255,
};

// Project key spellings are the physical browser codes. Derive both directions
// and the selectable list from the same schema that the parser uses.
macro_rules! key_table {
    (enum KeyCode { $($name:ident,)* } $($rest:tt)*)=>{
        const KEYS:&[(&str,d::KeyCode)]=&[$((stringify!($name),d::KeyCode::$name)),*];
    };
    ($(#[$attr:meta])* $kind:ident $t:ident { $($skip:tt)* } $($rest:tt)*)=>{key_table!{$($rest)*}};
}
donder_model::schema!(key_table);
pub(super) fn keys() -> Vec<String> {
    KEYS.iter().map(|(s, _)| s.to_string()).collect()
}

pub(crate) fn control_input(c: &C) -> Result<GuiControlInput> {
    use GuiControlInput::*;
    let channel = |v: Option<i64>| v.map(|n| n as u8);
    Ok(match c {
        C::Button {
            input: B::Key { code },
            ..
        } => Key {
            code: KEYS
                .iter()
                .find(|(_, v)| v == code)
                .ok_or_else(|| invalid("Unknown keyboard key"))?
                .0
                .to_owned(),
        },
        C::Button {
            input:
                B::Notes {
                    low,
                    high,
                    channel: ch,
                },
            ..
        } => Notes {
            low: *low as u8,
            high: *high as u8,
            channel: channel(*ch),
        },
        C::Button {
            input:
                B::ControlChange {
                    number,
                    channel: ch,
                },
            ..
        }
        | C::Axis {
            input:
                A::ControlChange {
                    number,
                    channel: ch,
                },
            ..
        } => ControlChange {
            number: *number as u8,
            channel: channel(*ch),
        },
        C::Button {
            input: B::Address { path, argument },
            ..
        } => Address {
            path: path.clone(),
            argument: *argument as u8,
        },
        C::Axis {
            input: A::PitchBend { channel: ch },
            ..
        } => PitchBend {
            channel: channel(*ch),
        },
        C::Axis {
            input:
                A::Address {
                    path,
                    argument,
                    low,
                    high,
                },
            ..
        } => AddressRange {
            path: path.clone(),
            argument: *argument as u8,
            low: *low,
            high: *high,
        },
    })
}

fn model(s: &ProjectSession, id: Id) -> Result<&d::InputDevice> {
    let Declaration::InputDevice(dev) = s.project.get(id).map_err(|e| invalid(e.message))? else {
        return Err(invalid("Expected input device"));
    };
    Ok(dev)
}

pub(super) fn view(s: &ProjectSession, id: Id) -> Result<SetupInputDevice> {
    project_device(reference(s, id)?, model(s, id)?)
}

fn project_device(source_ref: Reference, dev: &d::InputDevice) -> Result<SetupInputDevice> {
    let driver = match &dev.driver {
        D::Keyboard => GuiInputDriver::Keyboard,
        D::Midi { port } => GuiInputDriver::Midi { port: port.clone() },
        D::Osc { port } => GuiInputDriver::Osc { port: *port as u16 },
    };
    let controls = dev
        .controls
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let (name, description, kind) = match c {
                C::Button {
                    name, description, ..
                } => (name, description, GuiInputControlKind::Button),
                C::Axis {
                    name, description, ..
                } => (name, description, GuiInputControlKind::Axis),
            };
            Ok(GuiInputControl {
                id: i + 1,
                name: name.0.clone(),
                description: description.clone(),
                kind,
                input: control_input(c)?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(SetupInputDevice {
        name: source_ref.object_key.clone(),
        source_ref,
        driver,
        controls,
    })
}
pub fn input_device(s: &ProjectSession, id: Id) -> Result<InputDeviceGuiDocument> {
    let dev = model(s, id)?;
    Ok(InputDeviceGuiDocument {
        description: dev.description.clone(),
        device: project_device(reference(s, id)?, dev)?,
        key_codes: keys(),
        input_limits: LIMITS,
    })
}

fn control(c: GuiInputControl) -> Result<C> {
    use GuiControlInput::*;
    let name = d::Name(c.name);
    let description = c.description;
    Ok(match c.kind {
        GuiInputControlKind::Button => C::Button {
            name,
            description,
            input: match c.input {
                Key { code } => B::Key {
                    code: KEYS
                        .iter()
                        .find(|(k, _)| *k == code)
                        .ok_or_else(|| invalid("Unknown keyboard key"))?
                        .1
                        .clone(),
                },
                Notes { low, high, channel } => B::Notes {
                    low: low.into(),
                    high: high.into(),
                    channel: channel.map(i64::from),
                },
                ControlChange { number, channel } => B::ControlChange {
                    number: number.into(),
                    channel: channel.map(i64::from),
                },
                Address { path, argument } => B::Address {
                    path,
                    argument: argument.into(),
                },
                _ => return Err(invalid("Expected a button input")),
            },
        },
        GuiInputControlKind::Axis => C::Axis {
            name,
            description,
            input: match c.input {
                PitchBend { channel } => A::PitchBend {
                    channel: channel.map(i64::from),
                },
                ControlChange { number, channel } => A::ControlChange {
                    number: number.into(),
                    channel: channel.map(i64::from),
                },
                AddressRange {
                    path,
                    argument,
                    low,
                    high,
                } => A::Address {
                    path,
                    argument: argument.into(),
                    low,
                    high,
                },
                _ => return Err(invalid("Expected an axis input")),
            },
        },
    })
}
pub(super) fn device(
    id: Id,
    description: Option<String>,
    driver: GuiInputDriver,
    controls: Vec<GuiInputControl>,
) -> Result<d::InputDevice> {
    unique_ids(controls.iter().map(|c| c.id))?;
    Ok(d::InputDevice {
        description,
        driver: match driver {
            GuiInputDriver::Keyboard => D::Keyboard,
            GuiInputDriver::Midi { port } => D::Midi { port },
            GuiInputDriver::Osc { port } => D::Osc { port: port.into() },
        },
        controls: controls
            .into_iter()
            .enumerate()
            .map(|(i, c)| {
                control(c).map_err(|e| {
                    rejected(
                        Site::object(id).at(donder_model::edit::Field::Input(i)),
                        e.to_string(),
                    )
                })
            })
            .collect::<Result<_>>()?,
    })
}
pub(crate) fn input_device_edit(
    s: &mut ProjectSession,
    id: Id,
    driver: GuiInputDriver,
    controls: Vec<GuiInputControl>,
) -> Result<Changes> {
    let dev = model(s, id)?;
    let mut edits = renames(
        id,
        Member::Control,
        dev.controls.iter().map(|c| match c {
            C::Axis { name, .. } | C::Button { name, .. } => name.0.as_str(),
        }),
        controls.iter().map(|c| (c.id, c.name.as_str())),
    );
    let value = device(id, dev.description.clone(), driver, controls)?;
    edits.push(Edit::Put(
        Site::object(id),
        Item::Object(Declaration::InputDevice(value)),
    ));
    s.apply(&edits)
}
