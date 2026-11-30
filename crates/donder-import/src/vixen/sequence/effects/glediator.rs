//! Vixen's Glediator: a `.gled` recording of raw RGB frames played over the
//! target's grid. The recording becomes an animated GIF of the grid's size
//! in the project's `images` folder, which the library's Picture stretches
//! over the grid, its frames following the clip as Vixen steps them.

use super::picture;
use super::text::{self, windowed};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{self, VixenCurve, WHITE};
use camino::Utf8Path;
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, Rgba, RgbaImage};

/// Show memory past which a recording is reported, in bytes.
const LARGE: usize = 4 << 20;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let speed = cx.int("Speed", 2) as f64;
    let iterations = cx.int("Iterations", 1) as f64;
    let file_name = cx.text("FileName").unwrap_or_default().to_string();
    let orientation = cx.choice("Orientation", "Vertical", text::orientation);
    let by_speed = cx.choice("MovementType", false, |text| match text {
        "Iterations" => Some(false),
        "Speed" => Some(true),
        _ => None,
    });
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));

    let grid = text::grid(cx, orientation);
    if grid.locations {
        cx.approximate("Glediator on Locations: the recording stretched over the grid of strings");
    }
    let strings = cx
        .target_node()
        .map(|node| cx.targets.strings(node))
        .unwrap_or_default();
    let count = strings.len().max(1);
    let length = strings
        .iter()
        .map(|(_, leaves)| leaves.len())
        .max()
        .unwrap_or(1);
    let (width, height) = if orientation == "Horizontal" {
        (length, count)
    } else {
        (count, length)
    };
    let Some(source) = picture::module_file(cx, "Glediator", &file_name) else {
        cx.approximate(&format!(
            "FileName {file_name}: not in the profile; drawn blank"
        ));
        return Ok(Vec::new());
    };
    let bytes = match fs_err::read(&source) {
        Ok(bytes) => bytes,
        Err(error) => {
            cx.approximate(&format!("FileName {file_name}: {error}; drawn blank"));
            return Ok(Vec::new());
        }
    };
    // Headerless frames of the grid, the top row first.
    let frame_bytes = width * height * 3;
    let periods = bytes.len() / frame_bytes;
    if periods == 0 {
        return Ok(Vec::new());
    }
    if bytes.len() > LARGE {
        cx.approximate("Glediator: a long recording costs show memory");
    }
    let frames = bytes.chunks_exact(frame_bytes).map(|chunk| {
        let image = RgbaImage::from_fn(width as u32, height as u32, |x, y| {
            let at = (y as usize * width + x as usize) * 3;
            Rgba([chunk[at], chunk[at + 1], chunk[at + 2], 255])
        });
        Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(20, 1))
    });
    let mut gif = Vec::new();
    let encoded = {
        let mut encoder = GifEncoder::new_with_speed(&mut gif, 10);
        encoder
            .set_repeat(Repeat::Infinite)
            .and_then(|()| encoder.encode_frames(frames))
    };
    if let Err(error) = encoded {
        cx.approximate(&format!("FileName {file_name}: {error}; drawn blank"));
        return Ok(Vec::new());
    }
    let stem = Utf8Path::new(&file_name).file_stem().unwrap_or("glediator");
    let Some(relative) = cx.write_asset(
        &Utf8Path::new("images")
            .join("glediator")
            .join(format!("{stem}.gif")),
        &gif,
    ) else {
        return Ok(Vec::new());
    };
    let Some((image, native)) = picture::image(cx, &relative) else {
        return Ok(Vec::new());
    };
    cx.approximate("Glediator frames: a GIF's palette of 256 colors a frame");
    // Speed is file frames per Vixen frame; Iterations plays the recording
    // that many times over the effect.
    let vixen_frames = cx.node.duration.as_secs_f64() / cx.frame.as_secs_f64();
    let loops = if by_speed {
        speed * vixen_frames / periods as f64
    } else {
        iterations
    };
    Ok(vec![cx.clip(
        target,
        "Picture",
        vec![
            ("picture", image),
            ("native_size", Value::Float(f64::from(native))),
            ("fit", Value::Option("Stretch")),
            ("gif_speed", Value::Float(loops)),
            (
                "intensity",
                windowed(&level, (0.0, 1.0), |c| c / 100.0, &[]),
            ),
            ("positioning", grid.positioning),
            ("gradient", Value::Gradient(values::solid(WHITE))),
        ],
    )])
}
