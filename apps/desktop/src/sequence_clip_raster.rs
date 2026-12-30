//! Desktop adapter for sequence-clip rasters.
//!
//! Visible clips of the open sequence (plus a small nearby lookahead) get
//! sampled thumbnails rendered by one background worker from the shared
//! compiled `PreparedShow`. A clip that is still the allocation of the
//! previous project snapshot, in an unchanged context, keeps its raster, so an
//! edit renders only the clips it changed. Clip evaluation remains in
//! `donder-runtime`; scaling and drawing remain in the frontend.

mod service;
mod worker;

pub(crate) use service::SequenceClipRasterService;
