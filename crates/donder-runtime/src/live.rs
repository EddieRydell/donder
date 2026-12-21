use donder_machine::{Command, Edge, Executable, MARK_LIMIT, Sense, Setup, Stack, VOICE_WORDS};
use donder_values::{Kind, Number, Scalar, Tick};

#[derive(Clone, Copy, Debug)]
pub struct Event {
    pub tick: Tick,
    pub control: u32,
    pub note: Option<u8>,
    pub edge: Edge,
    pub value: Number,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputError {
    OutOfOrder,
    InvalidNote,
    InvalidValue,
}

const WORDS: usize = VOICE_WORDS as usize;
const REPEAT: u32 = 256;

fn voice(event: Event, length: Tick, repeating: bool) -> [u32; WORDS] {
    [
        event.tick.0,
        length.0,
        event.value.get().unwrap().to_bits(),
        event.note.map_or(128, u32::from) | if repeating { REPEAT } else { 0 },
    ]
}
pub(super) fn age(v: &[u32], now: Tick) -> Option<Tick> {
    let elapsed = now.0.checked_sub(v[0])?;
    if v[1] == 0 {
        None
    } else if v[3] & REPEAT != 0 {
        Some(Tick(elapsed % v[1]))
    } else if elapsed < v[1] {
        Some(Tick(elapsed))
    } else {
        None
    }
}

pub(super) fn init<B: AsRef<[u8]>>(program: &Executable<B>, state: &mut [u32]) {
    state.fill(0);
    for setup in program.setup() {
        match setup {
            Setup::Always { slot, length } => {
                state[slot as usize + 1] = length.0;
                state[slot as usize + 3] = 128 | REPEAT;
            }
            Setup::On {
                target,
                command: Command::Set(a, _),
                ..
            } => state[target as usize] = a.get().unwrap().to_bits(),
            _ => {}
        }
    }
}

pub(super) fn integral(state: &[u32], axis: u32, slot: u32, origin: Tick, time: Tick) -> f32 {
    let control = &state[axis as usize..];
    let last = Tick(control[1]);
    let sum = if origin >= last {
        0.
    } else {
        f32::from_bits(state[slot as usize])
    };
    sum + Tick(time.0.saturating_sub(last.max(origin).0)).seconds() * f32::from_bits(control[0])
}

fn pool_size<B: AsRef<[u8]>>(program: &Executable<B>, base: u32) -> usize {
    program
        .setup()
        .find_map(|s| match s {
            Setup::Pool { slot, copies } if slot == base => Some(copies as usize),
            _ => None,
        })
        .expect("admitted pool")
}

fn write_axis<B: AsRef<[u8]>>(
    program: &Executable<B>,
    state: &mut [u32],
    control: u32,
    tick: Tick,
    value: f32,
) {
    use donder_machine::Origin;
    for setup in program.setup() {
        let Setup::Track { axis, slot, origin } = setup else {
            continue;
        };
        if axis != control {
            continue;
        }
        match origin {
            Origin::Timed(start, _) => {
                state[slot as usize] = integral(state, axis, slot, start, tick).to_bits()
            }
            Origin::Played(base) => {
                for i in 0..pool_size(program, base) {
                    let voice = &state[base as usize + i * WORDS..];
                    let at = slot as usize + i;
                    state[at] = age(voice, tick).map_or(0, |elapsed| {
                        integral(state, axis, at as u32, Tick(tick.0 - elapsed.0), tick).to_bits()
                    });
                }
            }
        }
    }
    state[control as usize] = value.to_bits();
    state[control as usize + 1] = tick.0;
}

fn move_voice<B: AsRef<[u8]>>(
    program: &Executable<B>,
    state: &mut [u32],
    target: u32,
    source: usize,
    dest: usize,
) {
    let base = target as usize;
    state.copy_within(base + source..base + source + WORDS, base + dest);
    for setup in program.setup() {
        if let Setup::Track {
            slot,
            origin: donder_machine::Origin::Played(s),
            ..
        } = setup
            && s == target
        {
            state[slot as usize + dest / WORDS] = state[slot as usize + source / WORDS];
        }
    }
}

pub(super) fn release<B: AsRef<[u8]>>(
    program: &Executable<B>,
    state: &mut [u32],
    tick: Tick,
) -> Result<(), InputError> {
    for setup in program.setup() {
        let Setup::Control { slot, id } = setup else {
            continue;
        };
        for word in 0..5 {
            let mut bits = state[slot as usize + 2 + word];
            while bits != 0 {
                let key = word as u8 * 32 + bits.trailing_zeros() as u8;
                bits &= bits - 1;
                apply(
                    program,
                    state,
                    Event {
                        tick,
                        control: id,
                        note: (key != 128).then_some(key),
                        edge: Edge::Release,
                        value: Number::ZERO,
                    },
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn apply<B: AsRef<[u8]>>(
    program: &Executable<B>,
    state: &mut [u32],
    mut event: Event,
) -> Result<(), InputError> {
    if event.note.is_some_and(|n| n > 127) {
        return Err(InputError::InvalidNote);
    }
    let mut value = event
        .value
        .get()
        .filter(|v| (0.0..=1.0).contains(v))
        .ok_or(InputError::InvalidValue)?;
    let Some(slot) = program.setup().find_map(|d| match d {
        Setup::Control { slot, id } if id == event.control => Some(slot),
        _ => None,
    }) else {
        return Ok(());
    };
    let control = &mut state[slot as usize..];
    let key = event.note.unwrap_or(128);
    let held = &mut control[2 + usize::from(key / 32)];
    let bit = 1 << (key % 32);
    match event.edge {
        Edge::Press if *held & bit != 0 => return Ok(()),
        Edge::Press => *held |= bit,
        Edge::Release if *held & bit == 0 => return Ok(()),
        Edge::Release => {
            *held &= !bit;
            value = 0.;
            event.value = Number::ZERO;
        }
        Edge::Move => write_axis(program, state, slot, event.tick, value),
    }
    for setup in program.setup() {
        let Setup::On {
            source,
            edge,
            target,
            command,
        } = setup
        else {
            continue;
        };
        if source != slot || edge != event.edge {
            continue;
        }
        let start = target as usize;
        match command {
            Command::Set(lo, hi) => {
                let lo = lo.get().unwrap();
                write_axis(
                    program,
                    state,
                    target,
                    event.tick,
                    lo + (hi.get().unwrap() - lo) * value,
                );
            }
            Command::Append => {
                let data = &mut state[start..][..=MARK_LIMIT];
                if data[0] == MARK_LIMIT as u32 {
                    data.copy_within(2.., 1);
                } else {
                    data[0] += 1;
                }
                data[data[0] as usize] = event.tick.0;
            }
            Command::Start(d) | Command::Toggle(d) => {
                let v = &mut state[start..][..WORDS];
                if v[1] == 0 {
                    v.copy_from_slice(&voice(event, d, true));
                } else if matches!(command, Command::Toggle(_)) {
                    v.fill(0);
                }
            }
            Command::Stop | Command::Play { .. } => {
                let size = pool_size(program, target) * WORDS;
                let Command::Play {
                    copies,
                    short,
                    long,
                    axis,
                } = command
                else {
                    state[start..][..size].fill(0);
                    continue;
                };
                let u = axis.map_or(value, |s| f32::from_bits(state[s as usize]));
                let span = long.0 - short.0;
                // Adding half before truncating can round a representable
                // value just below the midpoint up to the next whole tick.
                let scaled = span as f32 * u;
                let whole = scaled as u32;
                let rounded = whole.saturating_add(u32::from(scaled - whole as f32 >= 0.5));
                let length = Tick(short.0 + rounded.min(span));

                let mut tail = 0;
                for offset in (0..size).step_by(WORDS) {
                    if age(&state[start + offset..], event.tick).is_some() {
                        if offset != tail {
                            move_voice(program, state, target, offset, tail)
                        }
                        tail += WORDS;
                    }
                }
                if tail >= copies as usize * WORDS {
                    for src in (WORDS..tail).step_by(WORDS) {
                        move_voice(program, state, target, src, src - WORDS)
                    }
                    tail -= WORDS;
                }
                let pool = &mut state[start..][..size];
                pool[tail..tail + WORDS].copy_from_slice(&voice(event, length, false));
                pool[tail + WORDS..].fill(0);
            }
        }
    }
    Ok(())
}

pub(super) fn voice_parameter(data: &[u32], pitch_class: bool) -> f32 {
    if pitch_class {
        let note = data[3] & 255;
        if note == 128 {
            0.
        } else {
            (note % 12) as f32 / 12.
        }
    } else {
        f32::from_bits(data[2])
    }
}

pub(super) fn read(
    state: &[u32],
    slot: u32,
    field: Sense,
    time: Tick,
    origin: Tick,
    stack: &mut Stack<'_>,
) {
    let data = &state[slot as usize..];
    let float = |v| Scalar::Float(Number::new(v));
    let elapsed = || age(data, time).unwrap_or_default();
    let result = match field {
        Sense::Axis => float(f32::from_bits(data[0])),
        Sense::Count => Scalar::Int(data[0] as i32),
        Sense::At => {
            let Scalar::Int(i) = stack.pop(Kind::Int) else {
                unreachable!()
            };
            if (i as u32) < data[0] {
                float(Tick(data[i as usize + 1]).seconds_since(origin))
            } else {
                Scalar::Float(Number::MISSING)
            }
        }
        Sense::Last => {
            let Scalar::Float(t) = stack.pop(Kind::Float) else {
                unreachable!()
            };
            Scalar::Int(
                data[1..][..data[0] as usize].partition_point(|&v| {
                    t.get().is_some_and(|x| Tick(v).seconds_since(origin) <= x)
                }) as i32
                    - 1,
            )
        }
        Sense::Active => Scalar::Bool(age(data, time).is_some()),
        Sense::Time => float(elapsed().seconds()),
        Sense::Duration => float(Tick(data[1]).seconds()),
        Sense::Progress => float(elapsed().0 as f32 / data[1] as f32),
        Sense::Frame(rate) => Scalar::Int(elapsed().wrapping_frame(rate) as i32),
        Sense::Velocity | Sense::PitchClass => {
            float(voice_parameter(data, field == Sense::PitchClass))
        }
    };
    stack.push(result);
}

#[cfg(test)]
mod tests {
    use super::{Command, Edge, Event, Number, Setup, Tick, WORDS, apply};
    use donder_machine::{CONTROL_WORDS, Encoder, Instruction, LayoutBuilder, Width};
    use donder_values::{Color, Scalar};

    #[test]
    fn scaled_play_rounds_once_before_capturing_duration() {
        for (span, value, expected) in [
            (1, 0.5f32.next_down(), 0),
            (1, 0.5, 1),
            (1, 0.5f32.next_up(), 1),
            (8_388_609, 1.0, 8_388_609),
            (u32::MAX - 1, 1.0, u32::MAX - 1),
        ] {
            let slot = CONTROL_WORDS;
            let ops = [
                Instruction::Setup(Setup::Control { slot: 0, id: 23 }),
                Instruction::Setup(Setup::Pool { slot, copies: 1 }),
                Instruction::Setup(Setup::On {
                    source: 0,
                    target: slot,
                    edge: Edge::Press,
                    command: Command::Play {
                        copies: 1,
                        short: Tick(1),
                        long: Tick(1 + span),
                        axis: None,
                    },
                }),
                Instruction::Load(Scalar::Color(Color::BLACK)),
                Instruction::Paint(Width::One),
            ];
            let mut builder = LayoutBuilder::new(1, 100.try_into().unwrap());
            for op in ops {
                builder.push(op).unwrap();
            }
            let mut encoder = Encoder::new(builder.finish().unwrap());
            for op in ops {
                encoder.push(op);
            }
            let program = encoder.finish().unwrap();
            let mut state = [0; CONTROL_WORDS as usize + WORDS];
            apply(
                &program,
                &mut state,
                Event {
                    control: 23,
                    tick: Tick(0),
                    note: None,
                    edge: Edge::Press,
                    value: Number::new(value),
                },
            )
            .unwrap();
            assert_eq!(state[slot as usize + 1], 1 + expected);
        }
    }
}
