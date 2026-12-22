use crate::PreparedShow;
use alloc::{sync::Arc, vec};

pub struct RenderedRaster {
    pub columns: u32,
    pub rows: u32,
    pub pixels_rgba: Arc<[u8]>,
}

/// One column per frame of the clip; one row per sampled pixel, at most
/// `max_rows`. The resolution depends only on the clip, never on its size on
/// screen.
pub fn render_clip_raster(
    sequence: &PreparedShow,
    clip_id: u32,
    max_rows: u32,
    should_continue: &dyn Fn() -> bool,
) -> Option<RenderedRaster> {
    let clip = sequence.clip(clip_id)?;
    let frames = clip.raster_frames();
    let columns = frames.len();
    let rows = clip.target_pixel_count().min(max_rows.max(1) as usize);
    let mut raster = clip.raster(rows);
    let mut pixels_rgba = vec![0u8; rows.checked_mul(columns)?.checked_mul(4)?];
    for (column, frame) in frames.enumerate() {
        if !should_continue() {
            return None;
        }
        for (row, color) in raster.evaluate(clip.frame_time(frame)).iter().enumerate() {
            let offset = (row * columns + column) * 4;
            pixels_rgba[offset..offset + 3].copy_from_slice(&color.to_bytes());
            pixels_rgba[offset + 3] = 255;
        }
    }
    Some(RenderedRaster {
        columns: columns as u32,
        rows: rows as u32,
        pixels_rgba: pixels_rgba.into(),
    })
}
