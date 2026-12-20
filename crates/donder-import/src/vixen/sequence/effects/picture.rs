//! Vixen's Picture: an image file of the profile's `Module Data
//! Files/Picture` folder (Vixen's built-in tiles are not in the profile and
//! play blank), still, moving,
//! peeking, wiggling or tiling. One clip of the library's Picture, the image
//! copied into the project's `images` folder.

use super::text::{self, windowed};
use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{self, VixenCurve};
use camino::{Utf8Path, Utf8PathBuf};
use donder_language::values::Color;

/// .NET's `Color.DodgerBlue`.
const DODGER_BLUE: Color = Color {
    red: 30.0 / 255.0,
    green: 144.0 / 255.0,
    blue: 1.0,
};

/// The longest side Donder keeps of an image.
const MAX_SIZE: u32 = 256;

/// Vixen's built-in tiles, its `PictureTiles` resources. They ship inside
/// Vixen, not in the profile, so none is imported.
const TILES: [&str; 12] = [
    "BlueGlowDots",
    "Bubbles",
    "Checkers",
    "Rain",
    "Damask",
    "VintageDamask",
    "Diamonds",
    "Snowflakes1",
    "Snowflakes2",
    "Stripes1",
    "Stripes2",
    "TuttiFruitti",
];

/// The library's image value of a project image file, and its longer side
/// in its own pixels; reported when it cannot be read as an image.
pub(super) fn image(cx: &mut Context<'_>, relative: &Utf8Path) -> Option<(Value, u32)> {
    match image::image_dimensions(cx.project.join(relative)) {
        Ok((width, height)) => {
            let native = width.max(height).max(1);
            Some((
                Value::Image {
                    file: relative.to_owned(),
                    size: native.min(MAX_SIZE),
                },
                native,
            ))
        }
        Err(error) => {
            cx.approximate(&format!("image {relative}: {error}; drawn blank"));
            None
        }
    }
}

/// The image file `source` copied into the project's `folder` as
/// `stem` and the extension of its format, which Vixen does not go by (its
/// lip sync maps save PNGs as `.bmp`); reported when it is no image.
pub(super) fn copy_image(
    cx: &mut Context<'_>,
    source: &Utf8Path,
    folder: &str,
    stem: &str,
) -> Option<Utf8PathBuf> {
    let bytes = match fs_err::read(source) {
        Ok(bytes) => bytes,
        Err(error) => {
            cx.approximate(&format!("image {source}: {error}; drawn blank"));
            return None;
        }
    };
    let extension = match image::guess_format(&bytes) {
        Ok(format) => format.extensions_str().first().copied().unwrap_or("png"),
        Err(error) => {
            cx.approximate(&format!("image {source}: {error}; drawn blank"));
            return None;
        }
    };
    cx.write_asset(
        &Utf8Path::new(folder).join(format!("{stem}.{extension}")),
        &bytes,
    )
}

/// The profile's module data file `name` in `folder`, found as Windows
/// finds it, regardless of case.
pub(super) fn module_file(cx: &Context<'_>, folder: &str, name: &str) -> Option<Utf8PathBuf> {
    text::find_file(&cx.profile.join("Module Data Files").join(folder), name)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    None,
    Tiles,
    Moving(&'static str),
    Resize,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let present = |cx: &Context<'_>, name: &str| contract::field(cx.data, name).is_some();
    let colors = cx.choice("ColorEffect", "Image", |text| match text {
        "None" => Some("Image"),
        "CustomColor" => Some("Gradient"),
        "GreyScale" => Some("Grey"),
        _ => None,
    });
    let kind = cx.choice("EffectType", Kind::None, |text| {
        Some(match text.strip_prefix("RenderPicture")? {
            "None" => Kind::None,
            "Tiles" => Kind::Tiles,
            "Left" => Kind::Moving("Left"),
            "Right" => Kind::Moving("Right"),
            "Up" => Kind::Moving("Up"),
            "Down" => Kind::Moving("Down"),
            "Upleft" => Kind::Moving("UpLeft"),
            "Downleft" => Kind::Moving("DownLeft"),
            "Upright" => Kind::Moving("UpRight"),
            "Downright" => Kind::Moving("DownRight"),
            "Peekaboo0" => Kind::Moving("Peekaboo"),
            "Peekaboo90" => Kind::Moving("Peekaboo90"),
            "Peekaboo180" => Kind::Moving("Peekaboo180"),
            "Peekaboo270" => Kind::Moving("Peekaboo270"),
            "Wiggle" => Kind::Moving("Wiggle"),
            "Resize" => Kind::Resize,
            _ => return None,
        })
    });
    let file_name = cx.text("FileName").unwrap_or_default().to_string();
    // A file name empty selects the built-in tiles; None, in old files,
    // reads as the first.
    let embedded = cx.choice("Source", true, |text| match text {
        "File" => Some(false),
        "Embedded" => Some(true),
        _ => None,
    }) || file_name.is_empty();
    let tile = cx.choice("TilePictures", "BlueGlowDots", |text| match text {
        "None" => Some("BlueGlowDots"),
        _ => TILES.iter().find(|name| **name == text).copied(),
    });
    let speed = cx.int("Speed", 1) as f64;
    let movement_rate = match cx.int("MovementRate", 4) {
        0 => 4,
        rate => rate,
    } as f64;
    let gif_speed = match cx.int("GifSpeed", 1) {
        0 => 1,
        speed => speed,
    } as f64;
    let scale_to_grid = cx.boolean("ScaleToGrid", true);
    let stretch = cx.boolean("StretchToGrid", false);
    let percent = cx.int("ScalePercent", 50) as f64;
    let zoom = cx.curve("ScalingCurve", VixenCurve::flat(100.0));
    let x_old = cx.int("XOffset", 0) as f64;
    let y_old = cx.int("YOffset", 0) as f64;
    let x_curve = if present(cx, "XOffsetCurve") {
        cx.curve("XOffsetCurve", VixenCurve::flat(50.0))
    } else {
        VixenCurve::flat((x_old + 100.0) / 2.0)
    };
    let y_curve = if present(cx, "YOffsetCurve") {
        cx.curve("YOffsetCurve", VixenCurve::flat(50.0))
    } else {
        VixenCurve::flat((y_old + 100.0) / 2.0)
    };
    let orientation = cx.choice("Orientation", "Vertical", text::orientation);
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let gradient = if present(cx, "Colors") {
        cx.gradient("Colors")
    } else {
        values::solid(DODGER_BLUE)
    };
    let direction = cx.int("Direction", 0) as f64;
    let boost_old = cx.int("IncreaseBrightness", 0) as f64;
    let boost = if present(cx, "IncreaseBrightnessCurve") {
        cx.curve("IncreaseBrightnessCurve", VixenCurve::flat(0.0))
    } else {
        VixenCurve::flat((boost_old - 10.0) / 90.0 * 100.0)
    };
    // FitToTime is a field rendering does not read.
    let _ = cx.boolean("FitToTime", false);
    let center_stop = cx.boolean("CenterStop", false);

    let relative = if embedded {
        cx.approximate(&format!(
            "TilePictures {tile}: Vixen's built-in tile is not in the profile; drawn blank"
        ));
        None
    } else {
        match module_file(cx, "Picture", &file_name) {
            Some(source) => {
                let stem = source.file_stem().unwrap_or(&file_name).to_string();
                copy_image(cx, &source, "images", &stem)
            }
            None => {
                cx.approximate(&format!(
                    "FileName {file_name}: not in the profile; drawn blank"
                ));
                None
            }
        }
    };
    let Some((picture, native)) = relative.and_then(|relative| image(cx, &relative)) else {
        return Ok(Vec::new());
    };
    let grid = text::grid(cx, orientation);
    let whole = (0.0, 1.0);
    let motion = match kind {
        Kind::None | Kind::Resize => "None",
        Kind::Tiles => "Tiles",
        Kind::Moving(motion) => motion,
    };
    let fit = if stretch {
        "Stretch"
    } else if scale_to_grid {
        "Fit"
    } else {
        "Scale"
    };
    let mut params = vec![
        ("picture", picture),
        ("native_size", Value::Float(f64::from(native))),
        ("fit", Value::Option(fit)),
        ("scale", Value::Float(percent / 100.0)),
        ("motion", Value::Option(motion)),
        ("speed", Value::Float(speed)),
        ("center_stop", Value::Bool(center_stop)),
        ("gif_speed", Value::Float(gif_speed)),
        ("colors", Value::Option(colors)),
        ("gradient", Value::Gradient(gradient)),
        ("intensity", windowed(&level, whole, |c| c / 100.0, &[])),
        ("boost", windowed(&boost, whole, |c| 1.0 + 0.09 * c, &[])),
        ("positioning", grid.positioning),
    ];
    if kind == Kind::Resize {
        params.push(("zoom", windowed(&zoom, whole, |c| c / 100.0, &[])));
    }
    if matches!(motion, "UpLeft" | "DownLeft" | "UpRight" | "DownRight") {
        // MovementRate quarter cells a frame.
        params.push((
            "drift",
            Value::Float(movement_rate / 4.0 / cx.frame.as_secs_f64()),
        ));
    }
    if kind == Kind::Tiles {
        // Speed image widths over the effect, heading Direction degrees
        // clockwise from up, each axis linear in the angle and the whole
        // sped up by the angle off the nearest axis, as Vixen moves them.
        let heading = (360.0 - direction).rem_euclid(360.0);
        let heading = if heading == 0.0 { 360.0 } else { heading };
        let off = {
            let to_axis = heading % 90.0;
            if to_axis > 45.0 {
                90.0 - to_axis
            } else {
                to_axis
            }
        };
        let rate = speed / off.to_radians().cos() / cx.node.duration.as_secs_f64();
        let dx = if heading <= 90.0 {
            heading / 90.0
        } else if heading <= 180.0 {
            (heading - 180.0).abs() / 90.0
        } else if heading <= 270.0 {
            -(heading - 180.0).abs() / 90.0
        } else {
            -(heading - 360.0).abs() / 90.0
        };
        let dy = if heading <= 90.0 {
            (heading - 90.0).abs() / 90.0
        } else if heading <= 180.0 {
            -(heading - 90.0).abs() / 90.0
        } else if heading <= 270.0 {
            -(heading - 270.0).abs() / 90.0
        } else {
            (270.0 - heading).abs() / 90.0
        };
        params.push(("tile_x", Value::Float(-dx * rate)));
        params.push(("tile_y", Value::Float(-dy * rate)));
        // Vixen scales the tiles' offsets by the grid twice.
        params.push((
            "x_offset",
            windowed(
                &x_curve,
                whole,
                |c| (c - 50.0) / 50.0 * grid.width / 100.0,
                &[],
            ),
        ));
        params.push((
            "y_offset",
            windowed(
                &y_curve,
                whole,
                |c| (c - 50.0) / 50.0 * grid.height / 100.0,
                &[],
            ),
        ));
    } else {
        params.push((
            "x_offset",
            windowed(&x_curve, whole, |c| (c - 50.0) / 50.0, &[]),
        ));
        params.push((
            "y_offset",
            windowed(&y_curve, whole, |c| (c - 50.0) / 50.0, &[]),
        ));
    }
    Ok(vec![cx.clip(target, "Picture", params)])
}
