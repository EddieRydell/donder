use super::*;
use crate::edit::{Field, Site};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Midi {
    Note(i64),
    Cc(i64),
    Pitch,
}

pub(super) fn device<'a>(project: &Project, id: Id, d: &'a InputDevice) -> Result<(), Problem> {
    let site = Site::object(id);
    if let InputDriver::Osc { port } = d.driver {
        let invalid = |message| Problem::at(site.at(Field::Port), message);
        require((1..=65535).contains(&port), "Invalid OSC port").map_err(invalid)?;
        let taken=project.objects.iter().any(|(&other,obj)|other!=id && matches!(obj.as_ref(),Declaration::InputDevice(InputDevice{driver:InputDriver::Osc{port:p},..}) if *p==port));
        require(!taken, "Duplicate OSC port").map_err(invalid)?;
    }
    unique_indexed(d.controls.iter().map(|c| match c {
        InputControl::Axis { name, .. } | InputControl::Button { name, .. } => name,
    }))
    .map_err(|(i, m)| Problem::at(site.at(Field::ControlName(i)), m))?;
    let mut keys = Vec::new();
    let mut osc = BTreeSet::new();
    let mut midi = BTreeMap::new();
    // One bit per MIDI channel makes omni and overlapping ranges symmetric.
    let mut insert = |input, channel: Option<i64>| -> Check {
        let mask = match channel {
            None => u16::MAX,
            Some(c @ 1..=16) => 1u16 << (c - 1),
            Some(_) => return Err("Invalid MIDI channel".into()),
        };
        let occupied = midi.entry(input).or_insert(0u16);
        require(*occupied & mask == 0, "Duplicate MIDI input")?;
        *occupied |= mask;
        Ok(())
    };
    let mut check = |c: &'a InputControl| -> Check {
        use InputControl::{Axis, Button};
        use InputDriver::{Keyboard, Midi as MidiPort, Osc};
        match (&d.driver, c) {
            (
                Keyboard,
                Button {
                    input: ButtonInput::Key { code },
                    ..
                },
            ) => {
                require(!keys.contains(&code), "Duplicate keyboard input")?;
                keys.push(code);
            }
            (
                MidiPort { .. },
                Button {
                    input: ButtonInput::Notes { low, high, channel },
                    ..
                },
            ) => {
                require(
                    0 <= *low && low <= high && *high <= 127,
                    "Invalid MIDI note range",
                )?;
                for note in *low..=*high {
                    insert(Midi::Note(note), *channel)?;
                }
            }
            (
                MidiPort { .. },
                Button {
                    input: ButtonInput::ControlChange { number, channel },
                    ..
                },
            )
            | (
                MidiPort { .. },
                Axis {
                    input: AxisInput::ControlChange { number, channel },
                    ..
                },
            ) => {
                require((0..=119).contains(number), "Invalid MIDI control number")?;
                insert(Midi::Cc(*number), *channel)?;
            }
            (
                MidiPort { .. },
                Axis {
                    input: AxisInput::PitchBend { channel },
                    ..
                },
            ) => insert(Midi::Pitch, *channel)?,
            (
                Osc { .. },
                Button {
                    input: ButtonInput::Address { path, argument },
                    ..
                },
            )
            | (
                Osc { .. },
                Axis {
                    input: AxisInput::Address { path, argument, .. },
                    ..
                },
            ) => {
                if let Axis {
                    input: AxisInput::Address { low, high, .. },
                    ..
                } = c
                {
                    require(
                        low.is_finite() && high.is_finite() && low < high,
                        "Invalid OSC axis limits",
                    )?;
                }
                require(
                    path.starts_with('/')
                        && path.len() > 1
                        && path
                            .bytes()
                            .all(|b| b.is_ascii_graphic() && !b"*?[]{}#,".contains(&b)),
                    "Invalid OSC address",
                )?;
                require((0..=255).contains(argument), "Invalid OSC argument index")?;
                require(osc.insert((path, argument)), "Duplicate OSC input")?;
            }
            _ => return Err("Input does not match device driver".into()),
        }
        Ok(())
    };
    for (i, c) in d.controls.iter().enumerate() {
        check(c).map_err(|m| Problem::at(site.at(Field::Input(i)), m))?;
    }
    Ok(())
}
