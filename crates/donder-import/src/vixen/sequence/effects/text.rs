//! Vixen's Text: lines of text in a system font, still, moving, turning,
//! exploding or falling, or one word or mark label at a time by a mark
//! collection. Each line, and each mark's text, is a clip of the library's
//! Text, one block moving together; the font is the installed font file of
//! Vixen's font name, copied into the project's `fonts` folder.

use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::{ClipSpec, Value};
use crate::vixen::sequence::values::{self, VixenCurve};
use camino::{Utf8Path, Utf8PathBuf};
use donder_language::{values::Color, values::Gradient};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::OnceLock;
use std::time::Duration;

/// Vixen's `System.Drawing` named colors that its defaults use.
pub(super) const RED: Color = Color {
    red: 1.0,
    green: 0.0,
    blue: 0.0,
};
pub(super) const LIME: Color = Color {
    red: 0.0,
    green: 1.0,
    blue: 0.0,
};
pub(super) const YELLOW: Color = Color {
    red: 1.0,
    green: 1.0,
    blue: 0.0,
};

/// The most characters a Donder text holds.
const TEXT_LENGTH: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Left,
    Right,
    Up,
    Down,
    Rotate,
    None,
    Explode,
    Fall,
}

impl Direction {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "Left" => Self::Left,
            "Right" => Self::Right,
            "Up" => Self::Up,
            "Down" => Self::Down,
            "Rotate" => Self::Rotate,
            "None" => Self::None,
            "Explode" => Self::Explode,
            "Fall" => Self::Fall,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextMode {
    Normal,
    Rotated,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextSource {
    None,
    MarkCollection,
    MarkCollectionLabels,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextFade {
    None,
    In,
    Out,
    InOut,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextDuration {
    AutoFit,
    MarkDuration,
    UserDefined,
}

/// Where a gradient runs, as Vixen's `GradientMode` names it: over the
/// text or the whole grid, in one of four directions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct GradientMode {
    pub(super) over_text: bool,
    pub(super) direction: &'static str,
}

pub(super) fn gradient_mode(text: &str) -> Option<GradientMode> {
    let (over_text, direction) = match text {
        "AcrossText" => (true, "Across"),
        "AcrossElement" => (false, "Across"),
        "VerticalAcrossText" => (true, "Down"),
        "VerticalAcrossElement" => (false, "Down"),
        "DiagonalAcrossText" => (true, "Diagonal"),
        "DiagonalAcrossElement" => (false, "Diagonal"),
        "BackwardDiagonalAcrossText" => (true, "BackDiagonal"),
        "BackwardDiagonalAcrossElement" => (false, "BackDiagonal"),
        _ => return None,
    };
    Some(GradientMode {
        over_text,
        direction,
    })
}

pub(super) fn orientation(text: &str) -> Option<&'static str> {
    match text {
        "Vertical" => Some("Vertical"),
        "Horizontal" => Some("Horizontal"),
        _ => None,
    }
}

/// The grid a pixel effect draws on: the library's positioning value, its
/// width and height in Vixen's cells (on Locations, which the importer does
/// not lay out, a nominal 100 by 100), and the target's string count.
pub(super) struct Grid {
    pub(super) positioning: Value,
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) locations: bool,
    pub(super) strings: usize,
}

pub(super) fn grid(cx: &mut Context<'_>, orientation: &'static str) -> Grid {
    let positioning = cx.positioning(orientation);
    let strings = cx
        .target_node()
        .map(|node| cx.targets.strings(node))
        .unwrap_or_default();
    let count = strings.len().max(1) as f64;
    let length = strings
        .iter()
        .map(|(_, leaves)| leaves.len())
        .max()
        .unwrap_or(1) as f64;
    let locations = positioning == Value::Option("Locations");
    let (width, height) = if locations {
        (100.0, 100.0)
    } else if orientation == "Horizontal" {
        (length, count)
    } else {
        (count, length)
    };
    Grid {
        positioning,
        width,
        height,
        locations,
        strings: strings.len().max(1),
    }
}

/// A curve over the effect read over the window `a..b` of it (shares of
/// the effect), mapped by `map` and multiplied by `fade`, a piecewise
/// linear factor over the window: a number when it is constant, else a
/// number over the clip.
pub(super) fn windowed(
    curve: &VixenCurve,
    (a, b): (f64, f64),
    map: impl Fn(f64) -> f64,
    fade: &[(f64, f64)],
) -> Value {
    let span = b - a;
    let mut positions: Vec<f64> = vec![0.0, 1.0];
    positions.extend(fade.iter().map(|(x, _)| *x));
    if span > 0.0 {
        positions.extend(curve.0.iter().map(|(x, _)| (x / 100.0 - a) / span));
    }
    positions.retain(|x| (0.0..=1.0).contains(x));
    positions.sort_by(f64::total_cmp);
    positions.dedup();
    let factor = |x: f64| match fade {
        [] => 1.0,
        [only] => only.1,
        _ => {
            let after = fade
                .iter()
                .position(|(px, _)| *px >= x)
                .unwrap_or(fade.len() - 1)
                .max(1);
            let ((x0, y0), (x1, y1)) = (fade[after - 1], fade[after]);
            if x1 > x0 {
                y0 + (y1 - y0) * ((x - x0) / (x1 - x0)).clamp(0.0, 1.0)
            } else {
                y1
            }
        }
    };
    let points: Vec<(f64, f64)> = positions
        .into_iter()
        .map(|x| (x, map(curve.at(100.0 * (a + x * span))) * factor(x)))
        .collect();
    if points.iter().all(|(_, y)| *y == points[0].1) {
        Value::Float(points[0].1)
    } else {
        Value::Over(points)
    }
}

/// A font Vixen names, as `System.Drawing.FontConverter` writes it:
/// `Arial, 8.25pt, style=Bold, Italic`.
pub(super) struct FontName {
    pub(super) family: String,
    pub(super) points: f64,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) underline: bool,
    pub(super) strikeout: bool,
}

pub(super) fn font_name(text: &str) -> Option<FontName> {
    let mut parts = text.split(',').map(str::trim);
    let family = parts
        .next()
        .filter(|family| !family.is_empty())?
        .to_string();
    let size = parts.next()?;
    let digits = size.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let value: f64 = digits.trim().parse().ok()?;
    let points = match &size[digits.len()..] {
        "pt" | "" => value,
        "px" | "world" => value * 72.0 / 96.0,
        "in" => value * 72.0,
        "mm" => value * 72.0 / 25.4,
        "doc" => value * 72.0 / 300.0,
        _ => return None,
    };
    let mut font = FontName {
        family,
        points,
        bold: false,
        italic: false,
        underline: false,
        strikeout: false,
    };
    for part in parts {
        let style = part.strip_prefix("style=").unwrap_or(part).trim();
        match style {
            "Bold" => font.bold = true,
            "Italic" => font.italic = true,
            "Underline" => font.underline = true,
            "Strikeout" => font.strikeout = true,
            "Regular" => {}
            _ => return None,
        }
    }
    Some(font)
}

/// The font field `name` (a `SerializableFont`), or `default` when it is
/// missing or unreadable.
pub(super) fn read_font(cx: &mut Context<'_>, name: &str, default: &str) -> FontName {
    let fallback = || font_name(default).unwrap_or_else(|| unreachable!("the defaults are fonts"));
    let Some(text) = contract::field(cx.data, name)
        .and_then(|field| contract::text(field, "SerializeFontAttribute"))
    else {
        return fallback();
    };
    match font_name(text.trim()) {
        Some(font) => font,
        None => {
            let text = text.trim().to_string();
            cx.report.unreadable(&cx.effect, name, &text);
            fallback()
        }
    }
}

/// An installed font face: its family and style names and its file.
struct Face {
    family: String,
    style: String,
    file: std::path::PathBuf,
}

fn be16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn read_at(file: &mut fs_err::File, at: u64, length: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// The family and style names (name ids 1 and 2) of a TrueType or OpenType
/// file's first face, as Windows names it.
fn face_names(path: &std::path::Path) -> Option<(String, String)> {
    let mut file = fs_err::File::open(path).ok()?;
    let head = read_at(&mut file, 0, 16)?;
    let base = if &head[..4] == b"ttcf" {
        u64::from(be32(&head, 12)?)
    } else {
        0
    };
    let header = read_at(&mut file, base, 12)?;
    let tables = usize::from(be16(&header, 4)?);
    let records = read_at(&mut file, base + 12, tables * 16)?;
    let (offset, length) = (0..tables).find_map(|index| {
        let at = index * 16;
        (records.get(at..at + 4)? == b"name")
            .then(|| Some((be32(&records, at + 8)?, be32(&records, at + 12)?)))?
    })?;
    let table = read_at(&mut file, u64::from(offset), length as usize)?;
    let count = usize::from(be16(&table, 2)?);
    let strings = usize::from(be16(&table, 4)?);
    let mut best: [Option<(u8, String)>; 2] = [None, None];
    for index in 0..count {
        let at = 6 + index * 12;
        let (platform, language, id) = (
            be16(&table, at)?,
            be16(&table, at + 4)?,
            be16(&table, at + 6)?,
        );
        let slot = match id {
            1 => 0,
            2 => 1,
            _ => continue,
        };
        let (size, start) = (
            usize::from(be16(&table, at + 8)?),
            strings + usize::from(be16(&table, at + 10)?),
        );
        let Some(bytes) = table.get(start..start + size) else {
            continue;
        };
        let (rank, text) = match platform {
            3 => {
                let units: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_be_bytes(*pair))
                    .collect();
                (
                    if language == 0x409 { 3 } else { 2 },
                    String::from_utf16_lossy(&units),
                )
            }
            1 => (1, bytes.iter().map(|&byte| char::from(byte)).collect()),
            _ => continue,
        };
        if best[slot].as_ref().is_none_or(|(held, _)| *held < rank) {
            best[slot] = Some((rank, text));
        }
    }
    let [family, style] = best;
    Some((
        family?.1,
        style.map_or_else(|| "Regular".to_string(), |(_, style)| style),
    ))
}

/// The machine's installed fonts.
fn installed() -> &'static [Face] {
    static FACES: OnceLock<Vec<Face>> = OnceLock::new();
    FACES.get_or_init(|| {
        let mut folders = Vec::new();
        if let Some(windows) = std::env::var_os("WINDIR") {
            folders.push(std::path::PathBuf::from(windows).join("Fonts"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            folders.push(
                std::path::PathBuf::from(local)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
        folders.push("/usr/share/fonts".into());
        let mut faces = Vec::new();
        let mut pending = folders;
        while let Some(folder) = pending.pop() {
            let Ok(entries) = fs_err::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                    continue;
                }
                let font = path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| {
                        matches!(
                            extension.to_ascii_lowercase().as_str(),
                            "ttf" | "otf" | "ttc"
                        )
                    });
                if let Some((family, style)) = font.then(|| face_names(&path)).flatten() {
                    faces.push(Face {
                        family: family.to_lowercase(),
                        style: style.to_lowercase(),
                        file: path,
                    });
                }
            }
        }
        faces
    })
}

/// The installed face of `family` closest to the style, and whether its
/// style is the one asked for.
fn find_face(family: &str, bold: bool, italic: bool) -> Option<(&'static Face, bool)> {
    let family = family.to_lowercase();
    let styled = |face: &Face| {
        (
            face.style.contains("bold"),
            face.style.contains("italic") || face.style.contains("oblique"),
        )
    };
    let faces: Vec<&Face> = installed()
        .iter()
        .filter(|face| face.family == family)
        .collect();
    if let Some(face) = faces.iter().find(|face| styled(face) == (bold, italic)) {
        return Some((face, true));
    }
    faces
        .iter()
        .min_by_key(|face| {
            let (b, i) = styled(face);
            usize::from(b != bold) + usize::from(i != italic)
        })
        .map(|face| (*face, false))
}

/// The font as a project font file, copied into `fonts`; reported when the
/// machine lacks it or its style.
pub(super) fn font_file(cx: &mut Context<'_>, font: &FontName) -> Option<Utf8PathBuf> {
    let style = match (font.bold, font.italic) {
        (true, true) => " Bold Italic",
        (true, false) => " Bold",
        (false, true) => " Italic",
        (false, false) => "",
    };
    let (face, exact) = match find_face(&font.family, font.bold, font.italic) {
        Some(found) => found,
        None => match find_face("Arial", font.bold, font.italic) {
            Some((face, _)) => {
                cx.approximate(&format!(
                    "Font {}: not installed here, drawn in Arial",
                    font.family
                ));
                (face, true)
            }
            None => {
                cx.approximate(&format!(
                    "Font {}: not installed here, drawn blank",
                    font.family
                ));
                return None;
            }
        },
    };
    if !exact {
        cx.approximate(&format!(
            "Font {}{style}: drawn in its {} face",
            font.family, face.style
        ));
    }
    if font.underline || font.strikeout {
        cx.approximate("Font style Underline or Strikeout: not drawn");
    }
    let source = Utf8PathBuf::from_path_buf(face.file.clone()).ok()?;
    let name = source.file_name()?.to_string();
    cx.copy_asset(&source, "fonts", &name)
}

/// The library's font value: the file, rasterized at `height` pixels.
pub(super) fn font_value(file: Option<Utf8PathBuf>, height: f64) -> Option<Value> {
    file.map(|file| Value::Font {
        file,
        height: height.round().clamp(6.0, 256.0) as u32,
    })
}

/// Vixen's line height of a font in cells: its em at 96 dots an inch, and
/// GDI's line spacing.
pub(super) fn line_cells(points: f64) -> f64 {
    points * 96.0 / 72.0 * 1.15
}

/// One mark's time and text, in the effect's own times.
struct Window {
    start: f64,
    end: f64,
    /// The fade over the window, `(position, factor)`.
    fade: Vec<(f64, f64)>,
    /// The mark's index, for CycleColor.
    index: usize,
    /// Its lines of text.
    lines: Vec<String>,
}

/// The mark windows Vixen's `SetupMarks` makes, in seconds from the
/// effect's start.
fn windows(
    marks: &[(f64, f64, String)],
    texts: &[Vec<String>],
    fade: TextFade,
    duration: TextDuration,
    visible: f64,
    length: f64,
) -> Vec<Window> {
    let count = marks.len();
    let frame = |index: usize| marks[index].0;
    (0..count)
        .map(|index| {
            let at = frame(index);
            let mark_end = (at + marks[index].1).min(length);
            let previous = index.checked_sub(1).map(frame);
            let next = (index + 1 < count).then(|| frame(index + 1));
            let middle_before = previous.map_or(0.0, |previous| (previous + at) / 2.0);
            let middle_after = next.map_or(length, |next| (at + next) / 2.0);
            let rise = |start: f64, end: f64| (start, end, vec![(0.0, 0.0), (1.0, 1.0)]);
            let fall = |start: f64, end: f64, fades: bool| {
                (
                    start,
                    end,
                    if fades {
                        vec![(0.0, 1.0), (1.0, 0.0)]
                    } else {
                        Vec::new()
                    },
                )
            };
            let (start, end, fades) = match (fade, duration) {
                (TextFade::In, TextDuration::AutoFit) => rise(previous.unwrap_or(0.0), at),
                (TextFade::In, TextDuration::MarkDuration) => rise(at, mark_end),
                (TextFade::In, TextDuration::UserDefined) => {
                    rise(at - visible.min(at - previous.unwrap_or(0.0)), at)
                }
                (TextFade::None | TextFade::Out, TextDuration::AutoFit) => {
                    fall(at, next.unwrap_or(length), fade == TextFade::Out)
                }
                (TextFade::None | TextFade::Out, TextDuration::MarkDuration) => {
                    fall(at, mark_end, fade == TextFade::Out)
                }
                (TextFade::None | TextFade::Out, TextDuration::UserDefined) => fall(
                    at,
                    at + visible.min(next.unwrap_or(length) - at),
                    fade == TextFade::Out,
                ),
                (TextFade::InOut, TextDuration::AutoFit) => {
                    let peak = if middle_after > middle_before {
                        (at - middle_before) / (middle_after - middle_before)
                    } else {
                        0.5
                    };
                    (
                        middle_before,
                        middle_after,
                        vec![(0.0, 0.0), (peak, 1.0), (1.0, 0.0)],
                    )
                }
                (TextFade::InOut, TextDuration::MarkDuration) => {
                    (at, mark_end, vec![(0.0, 0.0), (0.5, 0.5), (1.0, 0.0)])
                }
                (TextFade::InOut, TextDuration::UserDefined) => {
                    let before = (visible / 2.0).min(at - previous.unwrap_or(0.0));
                    let after = (visible / 2.0).min(next.unwrap_or(length) - at);
                    let span = before + after;
                    let peak = if span > 0.0 { before / span } else { 0.5 };
                    (
                        at - before,
                        at + after,
                        vec![(0.0, 0.0), (peak, 1.0), (1.0, 0.0)],
                    )
                }
            };
            Window {
                start: start.max(0.0),
                end: end.min(length),
                fade: fades,
                index,
                lines: texts[index].clone(),
            }
        })
        .collect()
}

/// A line held to the most characters a Donder text has.
fn held(cx: &mut Context<'_>, line: &str) -> String {
    if line.chars().count() > TEXT_LENGTH {
        cx.approximate("Text: lines past 64 characters cut short");
        line.chars().take(TEXT_LENGTH).collect()
    } else {
        line.to_string()
    }
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let present = |cx: &Context<'_>, name: &str| contract::field(cx.data, name).is_some();
    let colors = cx.gradients("Colors", vec![values::solid(RED)]);
    let colors = if colors.is_empty() {
        vec![values::solid(RED)]
    } else {
        colors
    };
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let base_color = cx.color("BaseColor", LIME);
    let base_level = cx.curve("BaseLevelCurve", VixenCurve::flat(100.0));
    let use_base = cx.boolean("UseBaseColor", false);
    let direction = cx.choice("Direction", Direction::Left, Direction::parse);
    let speed = cx.int("Speed", 1) as f64;
    // ScaleText is a field of old files that rendering no longer reads.
    let _ = cx.int("ScaleText", 0);
    let center_stop = cx.boolean("CenterStop", false);
    let end_stop = cx.boolean("EndStop", false) && !center_stop;
    let center_text = cx.boolean("CenterText", false);
    let mode = cx.choice(
        "GradientMode",
        gradient_mode("AcrossElement").unwrap_or_else(|| unreachable!()),
        gradient_mode,
    );
    let text_mode = cx.choice("TextMode", TextMode::Normal, |text| match text {
        "Normal" => Some(TextMode::Normal),
        "Rotated" => Some(TextMode::Rotated),
        _ => None,
    });
    // Old files kept offsets as numbers, then curves.
    let position = cx.int("Position", 0) as f64;
    let position_x = cx.int("PositionX", 0) as f64;
    let old_curves = !present(cx, "FontScaleCurve");
    let angle = if old_curves {
        VixenCurve(vec![(0.0, 0.0), (100.0, 100.0)])
    } else {
        cx.curve("AngleCurve", VixenCurve(vec![(0.0, 0.0), (100.0, 100.0)]))
    };
    let font_scale = cx.curve("FontScaleCurve", VixenCurve::flat(100.0));
    let x_curve = if present(cx, "XOffsetCurve") {
        cx.curve("XOffsetCurve", VixenCurve::flat(50.0))
    } else {
        VixenCurve::flat((position_x + 100.0) / 2.0)
    };
    let old_y = if present(cx, "YOffsetCurve") {
        cx.curve("YOffsetCurve", VixenCurve::flat(50.0))
    } else {
        VixenCurve::flat((position + 100.0) / 2.0)
    };
    let y_curve = if present(cx, "YOffSetCurve") {
        cx.curve("YOffSetCurve", VixenCurve::flat(50.0))
    } else {
        old_y.mapped(|y| 100.0 - y)
    };
    let lines: Vec<String> = contract::field(cx.data, "Text")
        .map(|list| {
            list.children("string")
                .map(|line| line.text.clone())
                .collect()
        })
        .unwrap_or_else(|| vec![String::new()]);
    let font = read_font(cx, "Font", "Arial, 8pt");
    let orientation = cx.choice("Orientation", "Vertical", orientation);
    let marks_field = cx.text("MarkCollectionId").map(str::to_string);
    let source = cx.choice("TextSource", TextSource::None, |text| match text {
        "None" => Some(TextSource::None),
        "MarkCollection" => Some(TextSource::MarkCollection),
        "MarkCollectionLabels" => Some(TextSource::MarkCollectionLabels),
        _ => None,
    });
    let fade = cx.choice("TextFade", TextFade::Out, |text| match text {
        "None" => Some(TextFade::None),
        "In" => Some(TextFade::In),
        "Out" => Some(TextFade::Out),
        "InOut" => Some(TextFade::InOut),
        _ => None,
    });
    let visible = match cx.int("TimeVisibleLength", 750) {
        0 => 750,
        millis => millis,
    } as f64
        / 1000.0;
    let per_word = cx.boolean("DirectionPerWord", false);
    let repeat = cx.boolean("RepeatText", false);
    let text_duration = cx.choice("TextDuration", TextDuration::AutoFit, |text| match text {
        "AutoFit" => Some(TextDuration::AutoFit),
        "MarkDuration" => Some(TextDuration::MarkDuration),
        "UserDefined" => Some(TextDuration::UserDefined),
        _ => None,
    });
    let cycle_color = cx.boolean("CycleColor", false);
    let cycle_characters = cx.boolean("CycleCharacterColor", false);
    let explode = if present(cx, "ExplodePosition") {
        cx.curve("ExplodePosition", VixenCurve::flat(50.0))
    } else {
        VixenCurve::flat(50.0)
    };
    let fall = cx.curve("FallSpeedCurve", VixenCurve::flat(10.0));

    let grid = grid(cx, orientation);
    if grid.locations {
        cx.approximate("Locations: the font sized on a nominal 100-cell grid");
    }
    let (w, h) = (grid.width, grid.height);
    // Vixen's font is points on Strings, and points scaled by the grid's
    // height over its string count on Locations.
    let points = if grid.locations {
        (font.points * h / grid.strings as f64).floor()
    } else {
        font.points
    };
    let line = line_cells(points);
    let size = line / h;
    let file = font_file(cx, &font);
    let Some(font_value) = font_value(file, line) else {
        return Ok(Vec::new());
    };

    // The text, as lines, or one set of lines per mark.
    let lines: Vec<String> = lines
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let length = cx.node.duration.as_secs_f64();
    let effect_start = cx.node.start;
    let marked = source != TextSource::None;
    let mut windows = if marked {
        let Some(marks) = marks_field.as_deref().and_then(|id| cx.marks.get(id)) else {
            return Ok(Vec::new());
        };
        let end = effect_start + cx.node.duration;
        let marks: Vec<(f64, f64, String)> = marks
            .marks
            .iter()
            .filter(|(start, _, _)| *start >= effect_start && *start <= end)
            .map(|(start, duration, label)| {
                (
                    (*start - effect_start).as_secs_f64(),
                    duration.as_secs_f64(),
                    label.clone(),
                )
            })
            .collect();
        let words: Vec<Vec<&str>> = lines.iter().map(|line| line.split(' ').collect()).collect();
        let texts: Vec<Vec<String>> = marks
            .iter()
            .enumerate()
            .map(|(index, (_, _, label))| match source {
                TextSource::MarkCollectionLabels => vec![if label.is_empty() {
                    " ".to_string()
                } else {
                    label.clone()
                }],
                _ => words
                    .iter()
                    .map(|words| {
                        let word = if repeat {
                            words.get(index % words.len().max(1))
                        } else {
                            words.get(index)
                        };
                        word.filter(|word| !word.is_empty())
                            .map_or_else(|| " ".to_string(), |word| (*word).to_string())
                    })
                    .collect(),
            })
            .collect();
        windows(&marks, &texts, fade, text_duration, visible, length)
    } else {
        if lines.is_empty() {
            return Ok(Vec::new());
        }
        // TextFade, TextDuration and TimeVisibleLength set only marked text.
        vec![Window {
            start: 0.0,
            end: length,
            fade: Vec::new(),
            index: 0,
            lines: lines.clone(),
        }]
    };
    windows.retain(|window| window.end > window.start);

    let rotated = text_mode == TextMode::Rotated;
    let (movement, horizontal_share) = match direction {
        Direction::Left => ("Left", 0.0),
        Direction::Right => ("Right", 0.0),
        Direction::Up => ("Up", 0.5),
        Direction::Down => ("Down", 0.5),
        Direction::Rotate | Direction::None | Direction::Explode | Direction::Fall => ("None", 1.0),
    };
    let vertical_share = if matches!(direction, Direction::Up | Direction::Down) {
        0.0
    } else {
        1.0
    };
    let animation = match direction {
        Direction::Explode => "Explode",
        Direction::Fall => "Fall",
        _ => "None",
    };
    if direction == Direction::Fall && rotated {
        cx.approximate("Direction Fall with TextMode Stacked: the letters stay put");
    }
    if direction == Direction::Fall && fall.constant().is_none() {
        cx.approximate("FallSpeedCurve: its average speed");
    }
    if grid.locations && (x_curve.constant() != Some(50.0) || y_curve.constant() != Some(50.0)) {
        cx.approximate("Offsets on Locations: shares of a nominal 100-cell grid");
    }
    // Every character drawn in its own gradient only with one gradient.
    let per_character = cycle_characters && direction != Direction::Rotate;
    if per_character && colors.len() > 1 {
        cx.approximate(
            "CycleCharacterColor with several colors: the first gradient across the characters",
        );
    }
    let color_mode = if per_character {
        "PerCharacter"
    } else if mode.over_text {
        "AcrossText"
    } else {
        "AcrossTarget"
    };
    // Mean fall in cells a second: Vixen adds a random 0..1 times the
    // curve's 0..20 cells each frame.
    let frames_per_second = 1.0 / cx.frame.as_secs_f64();
    let mean_fall = (0..=20)
        .map(|step| fall.at(f64::from(step) * 5.0))
        .sum::<f64>()
        / 21.0;
    let fall_speed = mean_fall * 0.2 * 0.5 * frames_per_second / h;
    let seed = (cx.node.start.as_millis() % 1_000_000) as f64;

    let mut clips = Vec::new();
    for window in &windows {
        let span = (window.start / length, window.end / length);
        let own = if per_word { (0.0, 1.0) } else { span };
        // The pass the effect is at, over this window.
        let (window_speed, phase) = if marked && per_word {
            (1.0, 0.0)
        } else {
            (speed * (span.1 - span.0), (speed * span.0).fract())
        };
        let texts: Vec<String> = window.lines.iter().map(|line| held(cx, line)).collect();
        let widest = texts
            .iter()
            .max_by_key(|line| line.chars().count())
            .cloned()
            .unwrap_or_default();
        // Rows of the block: lines, or in Rotated mode characters with a
        // blank row between lines.
        let rows: Vec<usize> = texts
            .iter()
            .map(|line| if rotated { line.chars().count() } else { 1 })
            .collect();
        let total = rows.iter().sum::<usize>()
            + if rotated {
                texts.len().saturating_sub(1)
            } else {
                0
            };
        if total > TEXT_LENGTH {
            cx.approximate("Text: a block past 64 rows overlaps");
        }
        let mut above = 0;
        for (index, text) in texts.iter().enumerate() {
            let gradient: &Gradient = &colors[if cycle_color && marked {
                window.index
            } else {
                index
            } % colors.len()];
            let mut params = vec![
                ("message", Value::Text(text.clone())),
                ("font", font_value.clone()),
                ("gradient", Value::Gradient(gradient.clone())),
                ("positioning", grid.positioning.clone()),
                (
                    "text_mode",
                    Value::Option(if rotated { "Rotated" } else { "Normal" }),
                ),
                ("movement", Value::Option(movement)),
                ("speed", Value::Float(window_speed)),
                ("phase", Value::Float(phase)),
                ("center_stop", Value::Bool(center_stop)),
                ("end_stop", Value::Bool(end_stop)),
                (
                    "size",
                    windowed(&font_scale, span, |c| size * (1.0 + 0.99 * c) / 100.0, &[]),
                ),
                (
                    "x_offset",
                    windowed(
                        &x_curve,
                        span,
                        |c| horizontal_share * (2.0 * c - 100.0) / w,
                        &[],
                    ),
                ),
                (
                    "y_offset",
                    windowed(&y_curve, span, |c| vertical_share * (c - 50.0) / h, &[]),
                ),
                (
                    "intensity",
                    windowed(&level, span, |c| c / 100.0, &window.fade),
                ),
                ("color_mode", Value::Option(color_mode)),
                ("gradient_direction", Value::Option(mode.direction)),
                ("animation", Value::Option(animation)),
                ("random_seed", Value::Float(seed)),
            ];
            if direction == Direction::Rotate {
                params.push(("angle", windowed(&angle, span, |c| c * 3.6, &[])));
            }
            if direction == Direction::Explode {
                params.push((
                    "explode",
                    windowed(&explode, own, |c| (c - 50.0) / 50.0, &[]),
                ));
            }
            if direction == Direction::Fall {
                params.push(("fall", Value::Float(fall_speed)));
            }
            if total > rows[index] {
                params.push(("block", Value::Text(widest.clone())));
                params.push(("lines", Value::Int(total as i64)));
                params.push(("line", Value::Int(above as i64)));
                params.push(("center_lines", Value::Bool(center_text)));
            }
            if use_base {
                params.push(("background", Value::Color(base_color)));
                let background = if grid.locations {
                    Value::Float(1.0)
                } else {
                    windowed(&base_level, span, |c| c / 100.0, &[])
                };
                params.push(("background_level", background));
            }
            above += rows[index] + usize::from(rotated);
            let mut clip: ClipSpec = cx.clip(target, "Text", params);
            clip.start = effect_start + Duration::from_secs_f64(window.start);
            clip.duration = Duration::from_secs_f64(window.end - window.start);
            clips.push(clip);
        }
    }
    Ok(clips)
}

/// Gradient stops Vixen's meters use, for the library's gradient type.
pub(super) fn stops(points: &[(f64, Color)]) -> Gradient {
    Gradient {
        space: donder_language::values::GradientSpace::LinearRgb,
        stops: points
            .iter()
            .map(|(position, color)| donder_language::values::GradientStop {
                position: *position as f32,
                color: *color,
            })
            .collect(),
    }
}

/// The paths of files by name in a folder, case-insensitively, as Windows
/// finds them.
pub(super) fn find_file(folder: &Utf8Path, name: &str) -> Option<Utf8PathBuf> {
    let exact = folder.join(name);
    if exact.is_file() {
        return Some(exact);
    }
    let lower = name.to_lowercase();
    let entries: HashMap<String, Utf8PathBuf> = fs_err::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|entry| Utf8PathBuf::from_path_buf(entry.path()).ok())
        .filter_map(|path| Some((path.file_name()?.to_lowercase(), path)))
        .collect();
    entries.get(&lower).cloned()
}
