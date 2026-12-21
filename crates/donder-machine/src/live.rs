use crate::{Error, Executable, Instruction};
use alloc::collections::{BTreeMap, BTreeSet};
use core::num::NonZeroU32;
use donder_values::{Kind, Number, Tick};

pub const MARK_LIMIT: usize = 1024;
pub const VOICE_WORDS: u32 = 4;
pub const CONTROL_WORDS: u32 = 7; // value, last write, 129 held bits

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edge {
    Press,
    Release,
    Move,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Play {
        copies: u8,
        short: Tick,
        long: Tick,
        axis: Option<u32>,
    },
    Start(Tick),
    Toggle(Tick),
    Stop,
    Append,
    Set(Number, Number),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Setup {
    Control {
        slot: u32,
        id: u32,
    },
    Marks {
        slot: u32,
    },
    Pool {
        slot: u32,
        copies: u8,
    },
    Track {
        slot: u32,
        axis: u32,
        origin: crate::Origin,
    },
    Always {
        slot: u32,
        length: Tick,
    },
    On {
        source: u32,
        edge: Edge,
        target: u32,
        command: Command,
    },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sense {
    Axis,
    Count,
    At,
    Last,
    Active,
    Time,
    Progress,
    Duration,
    Frame(NonZeroU32),
    Velocity,
    PitchClass,
}

impl Setup {
    pub(super) fn words(self, mut put: impl FnMut(u32)) {
        match self {
            Self::Track { slot, axis, origin } => {
                put(7);
                put(slot);
                put(axis);
                match origin {
                    crate::Origin::Timed(t, d) => {
                        put(0);
                        put(t.0);
                        put(d.0)
                    }
                    crate::Origin::Played(s) => {
                        put(1);
                        put(s)
                    }
                }
            }
            Self::Control { slot, id } => {
                put(0);
                put(slot);
                put(id);
            }
            Self::Marks { slot } => {
                put(1);
                put(slot);
            }
            Self::Pool { slot, copies } => {
                put(2);
                put(slot);
                put(u32::from(copies));
            }
            Self::Always { slot, length } => {
                put(3);
                put(slot);
                put(length.0);
            }
            Self::On {
                source,
                edge,
                target,
                command,
            } => {
                put(match edge {
                    Edge::Press => 4,
                    Edge::Release => 5,
                    Edge::Move => 6,
                });
                put(source);
                put(target);
                match command {
                    Command::Play {
                        copies,
                        short,
                        long,
                        axis,
                    } => {
                        put(0);
                        put(u32::from(copies));
                        put(short.0);
                        put(long.0);
                        put(axis.unwrap_or(u32::MAX));
                    }
                    Command::Start(d) => {
                        put(1);
                        put(d.0);
                    }
                    Command::Toggle(d) => {
                        put(2);
                        put(d.0);
                    }
                    Command::Stop => put(3),
                    Command::Append => put(4),
                    Command::Set(a, b) => {
                        put(5);
                        put(a.get().unwrap_or(f32::NAN).to_bits());
                        put(b.get().unwrap_or(f32::NAN).to_bits());
                    }
                }
            }
        }
    }
    pub(super) fn decode(mut next: impl FnMut() -> Result<u32, Error>) -> Result<Self, Error> {
        let tag = next()?;
        let slot = next()?;
        let count = |n: u32| u8::try_from(n).map_err(|_| Error::Encoding);
        Ok(match tag {
            7 => Self::Track {
                slot,
                axis: next()?,
                origin: match next()? {
                    0 => crate::Origin::Timed(Tick(next()?), Tick(next()?)),
                    1 => crate::Origin::Played(next()?),
                    _ => return Err(Error::Encoding),
                },
            },
            0 => Self::Control { slot, id: next()? },
            1 => Self::Marks { slot },
            2 => Self::Pool {
                slot,
                copies: count(next()?)?,
            },
            3 => Self::Always {
                slot,
                length: Tick(next()?),
            },
            4..=6 => {
                let target = next()?;
                let edge = match tag {
                    4 => Edge::Press,
                    5 => Edge::Release,
                    _ => Edge::Move,
                };
                let command = match next()? {
                    0 => Command::Play {
                        copies: count(next()?)?,
                        short: Tick(next()?),
                        long: Tick(next()?),
                        axis: match next()? {
                            u32::MAX => None,
                            s => Some(s),
                        },
                    },
                    1 => Command::Start(Tick(next()?)),
                    2 => Command::Toggle(Tick(next()?)),
                    3 => Command::Stop,
                    4 => Command::Append,
                    5 => Command::Set(
                        Number::new(f32::from_bits(next()?)),
                        Number::new(f32::from_bits(next()?)),
                    ),
                    _ => return Err(Error::Encoding),
                };
                Self::On {
                    source: slot,
                    edge,
                    target,
                    command,
                }
            }
            _ => return Err(Error::Encoding),
        })
    }
}
impl Sense {
    pub(super) fn words(self, mut put: impl FnMut(u32)) {
        put(match self {
            Self::Axis => 0,
            Self::Count => 1,
            Self::At => 2,
            Self::Last => 3,
            Self::Active => 4,
            Self::Time => 5,
            Self::Progress => 6,
            Self::Duration => 7,
            Self::Frame(_) => 8,
            Self::Velocity => 9,
            Self::PitchClass => 10,
        });
        if let Self::Frame(rate) = self {
            put(rate.get())
        }
    }
    pub(super) fn decode(mut next: impl FnMut() -> Result<u32, Error>) -> Result<Self, Error> {
        Ok(match next()? {
            0 => Self::Axis,
            1 => Self::Count,
            2 => Self::At,
            3 => Self::Last,
            4 => Self::Active,
            5 => Self::Time,
            6 => Self::Progress,
            7 => Self::Duration,
            8 => Self::Frame(NonZeroU32::new(next()?).ok_or(Error::Encoding)?),
            9 => Self::Velocity,
            10 => Self::PitchClass,
            _ => return Err(Error::Encoding),
        })
    }
}

// A repeating clip has a single voice. A play action uses the shared
// polyphonic pool instead. Stop may target either kind.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Repeat,
    Play,
}

struct Pool {
    copies: u8,
    mode: Option<Mode>,
    always: bool,
}
impl Pool {
    fn claim(&mut self, mode: Mode, copies: u8) -> bool {
        if self.mode.is_some_and(|m| m != mode)
            || copies == 0
            || copies > self.copies
            || (mode == Mode::Repeat && self.copies != 1)
        {
            return false;
        }
        self.mode = Some(mode);
        true
    }
}

#[derive(Default)]
pub(super) struct Schema {
    controls: BTreeSet<u32>,
    ids: BTreeSet<u32>,
    marks: BTreeSet<u32>,
    pools: BTreeMap<u32, Pool>,
    voices: BTreeSet<u32>,
    pub(super) tracks: BTreeMap<u32, (u32, crate::Origin)>,
    pub(super) words: u32,
    pub(super) end: u32,
}

impl Schema {
    pub(super) fn apply(&mut self, setup: Setup) -> Result<(), Error> {
        let invalid = Error::DataFlow;
        let size = match setup {
            Setup::Control { slot, id } if slot == self.words && self.ids.insert(id) => {
                self.controls.insert(slot);
                CONTROL_WORDS
            }
            Setup::Marks { slot } if slot == self.words => {
                self.marks.insert(slot);
                MARK_LIMIT as u32 + 1
            }
            Setup::Pool { slot, copies } if slot == self.words && (1..=16).contains(&copies) => {
                self.pools.insert(
                    slot,
                    Pool {
                        copies,
                        mode: None,
                        always: false,
                    },
                );
                for i in 0..u32::from(copies) {
                    self.voices
                        .insert(slot.checked_add(i * VOICE_WORDS).ok_or(Error::Extent)?);
                }
                u32::from(copies) * VOICE_WORDS
            }
            Setup::Track { slot, axis, origin }
                if slot == self.words && self.controls.contains(&axis) =>
            {
                match origin {
                    crate::Origin::Timed(t, d) if d.0 != 0 && t.checked_add(d).is_some() => {
                        self.tracks.insert(slot, (axis, origin));
                        1
                    }
                    crate::Origin::Played(base) => {
                        let count = u32::from(self.pools.get(&base).ok_or(invalid)?.copies);
                        for j in 0..count {
                            self.tracks.insert(
                                slot.checked_add(j).ok_or(Error::Extent)?,
                                (axis, crate::Origin::Played(base + j * VOICE_WORDS)),
                            );
                        }
                        count
                    }
                    _ => return Err(invalid),
                }
            }
            Setup::Always { slot, length } if length.0 != 0 => {
                let pool = self.pools.get_mut(&slot).ok_or(invalid)?;
                if pool.always || !pool.claim(Mode::Repeat, 1) {
                    return Err(invalid);
                }
                pool.always = true;
                return Ok(());
            }
            Setup::On {
                source,
                edge,
                target,
                command,
            } if self.controls.contains(&source) => {
                if edge == Edge::Move && !matches!(command, Command::Set(..)) {
                    return Err(invalid);
                }
                let valid = match command {
                    Command::Play {
                        copies,
                        short,
                        long,
                        axis,
                    } => {
                        short.0 != 0
                            && long >= short
                            && axis.is_none_or(|s| self.controls.contains(&s))
                            && self
                                .pools
                                .get_mut(&target)
                                .is_some_and(|p| p.claim(Mode::Play, copies))
                    }
                    Command::Start(d) | Command::Toggle(d) => {
                        d.0 != 0
                            && self
                                .pools
                                .get_mut(&target)
                                .is_some_and(|p| p.claim(Mode::Repeat, 1))
                    }
                    Command::Stop => self.pools.contains_key(&target),
                    Command::Append => self.marks.contains(&target),
                    Command::Set(a, b) => {
                        self.controls.contains(&target) && a.get().is_some() && b.get().is_some()
                    }
                };
                return if valid { Ok(()) } else { Err(invalid) };
            }
            _ => return Err(invalid),
        };
        self.words = self.words.checked_add(size).ok_or(Error::Extent)?;
        Ok(())
    }
    pub(super) fn sense(&self, slot: u32, field: Sense) -> Result<Kind, Error> {
        use Sense::*;
        let valid = match field {
            Axis => self.controls.contains(&slot),
            Count | At | Last => self.marks.contains(&slot),
            _ => self.voices.contains(&slot),
        };
        if !valid {
            return Err(Error::DataFlow);
        }
        Ok(match field {
            Count | Last | Frame(_) => Kind::Int,
            Active => Kind::Bool,
            _ => Kind::Float,
        })
    }
}
impl<B: AsRef<[u8]>> Executable<B> {
    pub fn setup(&self) -> impl Iterator<Item = Setup> + '_ {
        self.instructions().map_while(|i| {
            if let Instruction::Setup(s) = i {
                Some(s)
            } else {
                None
            }
        })
    }
}
