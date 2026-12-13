//! Inputs a console's playback takes while it runs. A host reads its input
//! devices and turns what they send into input events on the console's
//! controls; every device that plays the console routes the same events
//! itself, so a frame depends only on the time and the events applied before
//! it.

use crate::SampleTime;

/// What happened to a control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputHappening {
    Press,
    Release,
    Move,
}

/// What a copy of a console clip takes a parameter from: how the press that
/// started it was played.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlayedSource {
    /// How hard a note was struck; a computer key or a pedal plays at 1, an
    /// OSC button at its first argument up to 1.
    Velocity,
    /// The note's name, from C at 0 up the chromatic scale to B at 11/12.
    PitchClass,
}

/// One input on one of a console's controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputEvent {
    /// The control, by index in the console's controls.
    pub control: u16,
    /// The note of a control reading notes; every note is its own press.
    pub note: Option<u8>,
    pub happening: InputHappening,
    /// A press's velocity, an axis's position, or 0 for a release, in `0..=1`.
    pub value: f32,
}

/// An input at its time on the session clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConsoleEvent {
    pub time: SampleTime,
    pub input: InputEvent,
}
