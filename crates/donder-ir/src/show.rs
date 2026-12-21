use crate::{ClipId, ResourceId};
use core::num::NonZeroU32;
use donder_values::{Color, Number, Tick};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Pixel {
    pub fixture: u32,
    pub local: u32,
    pub position: [Number; 3],
    pub strand: u32,
    pub along: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Scope {
    PerFixture,
    WholeTarget,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Clock {
    Timed { start: Tick, duration: Tick },
    Played,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Control(pub u32);
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Edge {
    Press,
    Release,
    Move,
}

#[derive(Clone, Copy, Debug)]
pub struct Event {
    pub tick: Tick,
    pub control: Control,
    pub note: Option<u8>,
    pub edge: Edge,
    pub value: Number,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Length {
    Fixed(Tick),
    Scaled {
        axis: Option<Control>,
        shortest: Tick,
        longest: Tick,
    },
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Action {
    Play(ClipId, u8, Length),
    Start(ClipId, Tick),
    Stop(ClipId),
    Toggle(ClipId, Tick),
    Mark(ResourceId),
    Set(Control, Number, Number),
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Transition {
    pub edge: Edge,
    pub control: Control,
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Encoding {
    Rgb([u8; 3]),
    Rgbw([u8; 4]),
    Channels(Vec<Color>),
}

impl Encoding {
    pub fn width(&self) -> usize {
        match self {
            Self::Rgb(_) => 3,
            Self::Rgbw(_) => 4,
            Self::Channels(c) => c.len(),
        }
    }
    pub(super) fn valid(&self) -> bool {
        fn permutation<const N: usize>(mut order: [u8; N]) -> bool {
            order.sort_unstable();
            order == core::array::from_fn(|i| i as u8)
        }
        match self {
            Self::Rgb(order) => permutation(*order),
            Self::Rgbw(order) => permutation(*order),
            Self::Channels(colors) => {
                (1..=4).contains(&colors.len())
                    && colors.iter().all(|color| {
                        color
                            .0
                            .iter()
                            .all(|x| x.get().is_some_and(|v| (0.0..=1.0).contains(&v)))
                            && color.0.iter().any(|x| x.get().is_some_and(|v| v > 0.))
                    })
            }
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Route {
    pub encoding: Encoding,
    pub gamma: Number,
    pub brightness: Number,
    pub dither: bool,
    pub output: usize,
    pub offset: usize,
    pub pixels: Vec<usize>,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Show {
    pub duration: Tick,
    pub rate: NonZeroU32,
    pub outputs: Vec<usize>,
    pub routes: Vec<Route>,
    pub always: Vec<(ClipId, Tick)>,
    pub transitions: Vec<Transition>,
}
