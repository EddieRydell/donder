//! Host preparation: shows built from accepted inputs, and their authored
//! clips resolved for rasters.
#[cfg(feature = "builder")]
use donder_language::{SequenceTiming, Shared};

use crate::show::PreparedShow;

#[cfg(feature = "builder")]
mod builder;
mod clip;
pub mod gpu;
pub use gpu::GpuShowData;
mod render;
pub use render::{RenderedRaster, render_clip_raster};

#[cfg(feature = "builder")]
pub use builder::{
    BindingCost, BindingHandle, ClipHandle, ClipStrip, ConsoleProgram, ConsoleRouting,
    GpuProgramMeta, ImageCost, LengthSource, LiveStore, OutputHandle, PortBlack, ProgramDemand,
    RoutedAction, RoutedClip, RoutedLength, RoutedOn, RoutedValue, ShowBuilder, ShowDomain,
    ShowMemory, SignalHandle, TargetHandle,
};
pub use clip::{ClipRaster, ShowClip};

impl PreparedShow {
    /// Lower accepted inputs through owner-branded handles. All graph addresses,
    /// execution slots, and output spans are derived by the builder.
    #[cfg(feature = "builder")]
    pub fn build(
        timing: SequenceTiming,
        build: impl for<'id> FnOnce(&mut ShowBuilder<'id>) -> Option<SignalHandle<'id>>,
    ) -> Self {
        let Ok(show) = Self::try_build::<core::convert::Infallible>(timing, |b| Ok(build(b)));
        show
    }

    /// Abort before packing the image if a retained application fails to compile.
    #[cfg(feature = "builder")]
    pub fn try_build<E>(
        timing: SequenceTiming,
        build: impl for<'id> FnOnce(&mut ShowBuilder<'id>) -> Result<Option<SignalHandle<'id>>, E>,
    ) -> Result<Self, E> {
        let mut builder = ShowBuilder::new(timing);
        let root = build(&mut builder)?;
        let words: Shared<[u32]> = builder.finish(root).into();
        Ok(Self::trusted(words))
    }

    /// Resolve an authored clip without loading or preparing its source again.
    pub fn clip(&self, id: u32) -> Option<ShowClip<'_>> {
        let show = self.show();
        let index = show
            .s
            .clip_index
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()?;
        Some(ShowClip::new(show, show.s.clip_index[index].clip as usize))
    }
}
