#![cfg_attr(not(any(feature = "surface", feature = "ir")), no_std)]
#![deny(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented,
        clippy::unwrap_used
    )
)]

#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
pub mod analysis;
#[cfg(all(feature = "ir", feature = "surface"))]
#[allow(clippy::disallowed_types)]
pub mod checked;
#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
pub mod data;
#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
mod imports;
#[cfg(feature = "ir")]
#[allow(clippy::disallowed_types)]
pub mod ir;
#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
mod names;
#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
pub mod script;
#[cfg(feature = "surface")]
pub use imports::{ImportAlias, ImportDeclaration, SourceReference};
#[cfg(feature = "surface")]
pub use names::{NameError, NameKind, name_from_text, object_name, pascal_from_snake, unique_name};
#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
mod quantities;
#[cfg(feature = "surface")]
pub use quantities::{
    Distance, DistanceSpan, DonderDuration, DonderTime, NANOS_PER_SECOND, Point3, Rotation3,
    Scale3, SecondsError, sample_duration_from_donder_duration, sample_time_from_donder_time,
    sample_time_from_seconds_f64,
};

extern crate alloc;

// Shared executable values use one pointer policy across compiler and runtime.
#[cfg(not(feature = "atomic"))]
pub use alloc::rc::Rc as Shared;
#[cfg(feature = "atomic")]
pub use alloc::sync::Arc as Shared;

mod bindings;
mod operations;
pub use operations::{
    Direction, Edges, FloatBinary, FloatUnary, IntBinary, IntUnary, MAX_ITERATIONS, SignalPixel,
};
mod console;
mod prepared;
pub mod sampling;
mod types;
mod values;
#[cfg(feature = "vm")]
pub mod vm;

pub use bindings::{BindingError, BoundParams};
pub use console::{ConsoleEvent, InputEvent, InputHappening, PlayedSource};
pub use prepared::{
    AutomationMapping, AutomationSource, ChannelColors, FixtureGeometry, MAX_CHANNEL_COLORS,
    OutputEncoding, PixelEncoding, PixelStructure, PreparedAutomation, SequenceTiming,
    SpatialContext, TargetGeometry, TargetPixel, TargetScope, channel_level,
};
pub use types::{Identifier, IdentifierError, Type, Value};
pub use values::{
    Color, Curve, CurvePoint, CurveValidationError, Font, FontView, Glyph, Gradient, GradientSpace,
    GradientStop, GradientValidationError, Image, ImageView, MICROS_PER_SECOND, MarkDurations,
    MarkLabels, MarkTrack, MarkWindow, Marks, SECONDS_PER_TICK, SampleDuration, SampleTime,
    SampleTimeError, Track, TrackView, mul_div, sample_duration_seconds_f32,
    sample_time_from_frame, sample_time_seconds_f32,
};

/// The most characters a text holds.
pub const TEXT_LENGTH: usize = 64;

#[cfg(any(feature = "surface", feature = "ir"))]
#[allow(clippy::disallowed_types)]
mod reducer;
#[cfg(any(feature = "surface", feature = "ir"))]
pub use reducer::Reducer;
