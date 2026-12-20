use crate::{InputHappening, PlayedSource, SampleDuration};
use alloc::vec::Vec;
/// How a console routes its inputs, by index of its controls, its clips, and
/// the voices, live mark collections and live automations in the show.
#[derive(Debug)]
pub struct ConsoleRouting {
    /// How many controls it reads.
    pub controls: u16,
    /// How many live mark collections its clips read.
    pub collections: u16,
    pub clips: Vec<RoutedClip>,
    pub ons: Vec<RoutedOn>,
    /// The clips that play from the session's start, each with the length it
    /// repeats every.
    pub always: Vec<(u16, SampleDuration)>,
}

/// A console clip: its voices, and the parameters each copy takes from the
/// press that started it.
#[derive(Debug)]
pub struct RoutedClip {
    pub voices: Vec<u16>,
    pub values: Vec<RoutedValue>,
}

/// The actions a happening of a control runs, in order.
#[derive(Debug)]
pub struct RoutedOn {
    pub control: u16,
    pub happening: InputHappening,
    pub actions: Vec<RoutedAction>,
}

#[derive(Debug)]
pub enum RoutedAction {
    Play {
        clip: u16,
        copies: u16,
        length: RoutedLength,
    },
    /// Play one copy until stopped, repeating every `length`.
    Start {
        clip: u16,
        length: SampleDuration,
    },
    Stop {
        clip: u16,
    },
    Toggle {
        clip: u16,
        length: SampleDuration,
    },
    Mark {
        collection: u16,
    },
    /// Write the event's value, through the `(low, high)` window, into a live
    /// automation.
    Set {
        automation: u16,
        window: (f32, f32),
    },
}

#[derive(Debug)]
pub enum RoutedLength {
    Fixed(SampleDuration),
    Scaled {
        by: LengthSource,
        shortest: SampleDuration,
        longest: SampleDuration,
    },
}

#[derive(Debug)]
pub enum LengthSource {
    Velocity,
    /// A control's axis.
    Axis(u16),
}

/// A parameter a copy takes from the press that started it.
#[derive(Debug)]
pub struct RoutedValue {
    pub source: PlayedSource,
    pub window: (f32, f32),
    /// The live automation that sets it on each of the clip's voices.
    pub automations: Vec<u16>,
}
