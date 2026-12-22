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

#[cfg(any(feature = "surface", feature = "ir"))]
mod expression;
#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
mod imports;
#[cfg(feature = "ir")]
#[allow(clippy::disallowed_types)]
pub mod ir;
#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
mod names;
#[cfg(any(feature = "surface", feature = "ir"))]
#[allow(clippy::disallowed_types)]
pub mod scalar;
#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
pub mod surface;
#[cfg(feature = "surface")]
pub use imports::{ImportAlias, ImportDeclaration, SourceReference};
#[cfg(feature = "surface")]
pub use names::{
    NameError, NameKind, is_pascal_case, is_snake_case, name_from_text, object_name,
    pascal_from_snake, unique_name,
};
#[cfg(feature = "surface")]
#[allow(clippy::disallowed_types)]
mod quantities;
#[cfg(feature = "surface")]
pub use quantities::{
    Distance, DistanceSpan, DonderDuration, DonderTime, NANOS_PER_SECOND, Point3, Rotation3,
    Scale3, SecondsError, sample_duration_from_donder_duration, sample_time_from_donder_time,
    sample_time_from_seconds_f64,
};
#[cfg(feature = "surface")]
pub(crate) use time::SampleTimeError;

extern crate alloc;

// Shared executable values use one pointer policy across compiler and runtime.
#[cfg(not(feature = "atomic"))]
pub use alloc::rc::Rc as Shared;
#[cfg(feature = "atomic")]
pub use alloc::sync::Arc as Shared;

mod bindings;
mod operations;
pub mod time;
pub use operations::{Direction, Edges, FloatBinary, FloatUnary, IntBinary, IntUnary, SignalPixel};
mod console;
mod prepared;
pub mod routing;
pub mod sampling;
mod types;
pub mod values;
#[cfg(feature = "vm")]
pub mod vm;

pub use bindings::{BindingError, BoundParams};
pub use console::{ConsoleEvent, InputEvent, InputHappening, PlayedSource};
pub use prepared::{
    AutomationBinding, AutomationMapping, AutomationSource, ChannelColors, FixtureGeometry,
    MAX_CHANNEL_COLORS, OutputEncoding, PixelEncoding, PixelStructure, SequenceTiming,
    SpatialContext, TargetGeometry, TargetPixel, TargetScope, channel_level,
};
pub(crate) use time::{SampleDuration, SampleTime};
#[cfg(feature = "surface")]
pub(crate) use types::Identifier;
pub(crate) use types::{Type, Value};
#[cfg(any(feature = "surface", feature = "ir"))]
pub(crate) use values::Color;
pub(crate) use values::Curve;

/// The most characters a text holds.
pub const TEXT_LENGTH: usize = 64;

#[cfg(any(feature = "surface", feature = "ir"))]
#[allow(clippy::disallowed_types)]
mod reducer;
#[cfg(any(feature = "surface", feature = "ir"))]
pub use reducer::Reducer;
