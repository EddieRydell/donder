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

pub mod analysis;
pub mod data;
mod imports;
#[path = "../ir/mod.rs"]
pub mod ir;
mod names;
pub mod script;
pub use imports::{ImportAlias, ImportDeclaration, SourceReference};
pub use names::{NameError, NameKind, name_from_text, object_name, unique_name};
mod quantities;
pub use quantities::{
    Distance, DistanceSpan, DonderDuration, DonderTime, NANOS_PER_SECOND, Point3, Rotation3,
    Scale3, SecondsError, sample_duration_from_donder_duration, sample_time_from_donder_time,
    sample_time_from_seconds_f64,
};
