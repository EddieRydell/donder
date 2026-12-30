use crate::PreparedShow;
use alloc::{sync::Arc, vec};

/// Maximum temporal sampling density for timeline clip thumbnails (columns/sec).
const MAX_RASTER_FPS: u32 = 25;
/// Hard cap on columns per clip thumbnail so long clips stay fast and lean.
const MAX_RASTER_COLUMNS: usize = 512;

pub struct RenderedRaster {
    pub columns: u32,
    pub rows: u32,
    pub pixels_rgba: Arc<[u8]>,
}

/// Sampled timeline thumbnail for one clip: at most `MAX_RASTER_FPS` columns
/// per second (capped at `MAX_RASTER_COLUMNS`), and at most `max_rows` rows.
pub fn render_clip_raster(
    sequence: &PreparedShow,
    clip_id: u32,
    max_rows: u32,
    should_continue: &dyn Fn() -> bool,
) -> Option<RenderedRaster> {
    let clip = sequence.clip(clip_id)?;
    let frames = clip.raster_frames();
    let frame_count = frames.len();
    if frame_count == 0 {
        return None;
    }
    let rate = clip.frame_rate().max(1);
    let target_by_rate = if rate <= MAX_RASTER_FPS {
        frame_count
    } else {
        let (quotient, remainder) =
            donder_language::time::mul_div(frame_count as u32, MAX_RASTER_FPS, rate)?;
        (quotient + u32::from(remainder != 0)).max(1) as usize
    };
    let columns = frame_count.min(target_by_rate).min(MAX_RASTER_COLUMNS);
    let rows = clip.target_pixel_count().min(max_rows.max(1) as usize);
    let mut raster = clip.raster(rows);
    let mut pixels_rgba = vec![0u8; rows.checked_mul(columns)?.checked_mul(4)?];
    let last_frame_offset = (frame_count - 1) as u32;
    let last_column = (columns - 1) as u32;
    for column in 0..columns {
        if !should_continue() {
            return None;
        }
        let offset = if last_column == 0 {
            0
        } else {
            let (index, rest) =
                donder_language::time::mul_div(column as u32, last_frame_offset, last_column)?;
            index + u32::from(rest >= last_column - last_column / 2)
        };
        let frame = frames.start + offset;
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
