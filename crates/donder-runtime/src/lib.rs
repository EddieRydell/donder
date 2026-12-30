#![no_std]
#![recursion_limit = "256"]
#![deny(unsafe_code)]
#![deny(private_interfaces, private_bounds)]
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

extern crate alloc;

// This facade is the complete external API. A prepared show owns its bytes and
// plays it in a buffer it owns; the host feature builds shows. Language values
// and executable definitions belong to donder-language; the VM is an
// implementation detail.
pub use playback::{FixtureFrame, OutputFrame, SequenceFrame};
pub use show::{PreparedShow, RegionPlayback, ShowPlayback, ShowRegion};
pub use size::{ShowPart, ShowSize};
pub use view::{FORMAT_VERSION, LoadError};

pub use crate::format::{Fixture, Output};

#[cfg(feature = "host")]
pub use host::{ClipRaster, GpuShowData, RenderedRaster, ShowClip, gpu, render_clip_raster};
#[cfg(feature = "host")]
pub use view::GPU_FORMAT_VERSION;
#[cfg(feature = "builder")]
pub mod builder {
    pub use crate::host::{
        BindingCost, BindingHandle, ClipHandle, ClipStrip, ConsoleProgram, ConsoleRouting,
        GpuProgramMeta, ImageCost, LengthSource, LiveStore, OutputHandle, PortBlack, ProgramDemand,
        RoutedAction, RoutedClip, RoutedLength, RoutedOn, RoutedValue, ShowBuilder, ShowDomain,
        ShowMemory, SignalHandle, TargetHandle,
    };
}

use donder_language::sampling;

mod arena;
mod console;
mod dsl;
mod evaluation;

#[cfg(feature = "host")]
mod host;
mod size;
// The show format is written by the host builder; a player alone reads only
// part of it.
#[cfg_attr(not(feature = "builder"), allow(dead_code))]
mod format;
mod patch;
mod playback;
mod resources;
mod scan;
mod show;
mod targets;
mod view;
mod workspace;

#[cfg(any(test, feature = "work-trace"))]
extern crate std;
#[cfg(test)]
mod tests;
#[cfg(feature = "work-trace")]
pub mod trace;
