//! Portable values shared by checked programs, observations and playback.
#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types)]

mod clock;

pub use clock::Tick;
mod number;
mod primitive;
pub use number::{Color, Number};
pub use primitive::{Kind, Primitive, Scalar};

/// Maximum Unicode scalar values in one authored text.
pub const TEXT_LIMIT: usize = 64;
