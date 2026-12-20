//! Vixen's Morph effect: the library's Morph, one clip for each shape Vixen
//! draws, y up as Vixen's buffer. Corners become shares of the display
//! element Vixen saved them on, its margin taken off. Wipes run the head and
//! tail on Vixen's cubic, a pixel's place along the wipe its position between
//! the shape's start and end edges; Vixen's stepped Bresenham sweep and GDI's
//! 1-pixel outlines are not reproduced. Polygons of more than four corners are
//! drawn as triangles fanned from their first corner, or their edges as lines.

use super::whirlpool::{gradient_or, within};
use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::{ClipSpec, Value};
use crate::vixen::sequence::values::VixenCurve;
use crate::xml::Element;
use donder_language::values::Gradient;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Polygon,
    Line,
    Ellipse,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fill {
    Wipe,
    Solid,
    Outline,
}

impl Fill {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "Wipe" => Some(Self::Wipe),
            "Solid" => Some(Self::Solid),
            "Outline" => Some(Self::Outline),
            _ => None,
        }
    }

    fn option(self) -> &'static str {
        match self {
            Self::Wipe => "Wipe",
            Self::Solid => "Solid",
            Self::Outline => "Outline",
        }
    }
}

/// A morph polygon's settings and shape, its points in Vixen's cells.
#[derive(Clone)]
struct Polygon {
    fill: Fill,
    head_length: f64,
    head_duration: f64,
    acceleration: f64,
    head_color: Gradient,
    tail_color: Gradient,
    fill_color: Gradient,
    time: f64,
    kind: Kind,
    points: Vec<(f64, f64)>,
    start_offset: f64,
    head_level: VixenCurve,
    tail_level: VixenCurve,
    fill_level: VixenCurve,
}

fn points(shape: &Element) -> Vec<(f64, f64)> {
    let number = |point: &Element, name: &str| {
        contract::text(point, name).and_then(|text| text.trim().parse::<f64>().ok())
    };
    contract::field(shape, "Points")
        .map(|list| {
            list.children("PolygonPoint")
                .filter_map(|point| Some((number(point, "X")?, number(point, "Y")?)))
                .collect()
        })
        .unwrap_or_default()
}

fn polygon(cx: &mut Context<'_>) -> Option<Polygon> {
    let fill = cx.choice("FillType", Fill::Wipe, Fill::parse);
    // Labels and ids only name shapes in Vixen's editor.
    let _ = cx.text("Label");
    let data = cx.data;
    let (kind, shape) = if let Some(shape) = contract::field(data, "Polygon") {
        (Kind::Polygon, shape)
    } else if let Some(shape) = contract::field(data, "Line") {
        (Kind::Line, shape)
    } else {
        (Kind::Ellipse, contract::field(data, "Ellipse")?)
    };
    // An ellipse's points are its rotated bounding rectangle's corners, which
    // Donder draws it in; its center, size and angle say the same. The
    // shape's own fill type and start side are the editor's.
    let _ = within(cx, shape, |shape| {
        (
            shape.text("ID").map(str::to_string),
            shape.double("Angle", 0.0),
            shape.double("Width", 0.0),
            shape.double("Height", 0.0),
            shape.int("StartSideRotation", 0),
            shape.choice("FillType", Fill::Wipe, Fill::parse),
        )
    });
    Some(Polygon {
        fill,
        head_length: cx.int("HeadLength", 4) as f64,
        head_duration: cx.int("HeadDuration", 20) as f64,
        acceleration: cx.int("Acceleration", 0) as f64,
        head_color: gradient_or(cx, "HeadColor", [255, 255, 255]),
        tail_color: gradient_or(cx, "TailColor", [255, 0, 0]),
        fill_color: gradient_or(cx, "FillColor", [255, 0, 0]),
        time: cx.double("Time", 0.0),
        kind,
        points: points(shape),
        start_offset: cx.int("StartOffset", 0) as f64,
        head_level: cx.curve("HeadBrightness", VixenCurve::flat(100.0)),
        tail_level: cx.curve("TailBrightness", VixenCurve::flat(100.0)),
        fill_level: cx.curve("FillBrightness", VixenCurve::flat(100.0)),
    })
}

/// Vixen's display element: its size in cells without the margin, and the
/// margin on each side.
struct Frame {
    width: f64,
    height: f64,
    margin_x: f64,
    margin_y: f64,
}

impl Frame {
    /// A point in Vixen's virtual cells (y down) as shares of the grid, y up.
    fn share(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let virtual_height = self.height + 2.0 * self.margin_y;
        (
            (x - self.margin_x) / (self.width - 1.0).max(1.0),
            (virtual_height - 1.0 - y - self.margin_y) / (self.height - 1.0).max(1.0),
        )
    }
}

/// One drawn piece: the library's shape and its four corners.
type Piece = (&'static str, [(f64, f64); 4]);

/// The pieces of a shape drawn with `fill`; none for a shape Vixen does
/// not draw that way.
fn pieces(cx: &mut Context<'_>, kind: Kind, points: &[(f64, f64)], fill: Fill) -> Vec<Piece> {
    let line = |a: (f64, f64), b: (f64, f64)| ("Line", [a, a, b, b]);
    match (kind, points) {
        (Kind::Line, [a, b, ..]) => vec![line(*a, *b)],
        (Kind::Ellipse, [a, b, c, d, ..]) => vec![("Ellipse", [*a, *b, *c, *d])],
        (Kind::Polygon, [a, b, c]) => vec![("Polygon", [*a, *b, *c, *c])],
        (Kind::Polygon, [a, b, c, d]) => vec![("Polygon", [*a, *b, *c, *d])],
        // Vixen wipes only lines, ellipses and polygons of 3 or 4 points.
        _ if fill == Fill::Wipe => Vec::new(),
        (Kind::Polygon, [a, b]) => vec![line(*a, *b)],
        (Kind::Polygon, [first, rest @ ..]) if rest.len() >= 4 => {
            if fill == Fill::Outline {
                points
                    .iter()
                    .zip(points.iter().cycle().skip(1))
                    .map(|(a, b)| line(*a, *b))
                    .collect()
            } else {
                if !convex(points) {
                    cx.approximate("Solid polygon of more than 4 points: concave, filled as a fan of triangles");
                }
                rest.windows(2)
                    .map(|pair| ("Polygon", [*first, pair[0], pair[1], pair[1]]))
                    .collect()
            }
        }
        _ => Vec::new(),
    }
}

fn convex(points: &[(f64, f64)]) -> bool {
    let turns: Vec<f64> = (0..points.len())
        .map(|i| {
            let (a, b, c) = (
                points[i],
                points[(i + 1) % points.len()],
                points[(i + 2) % points.len()],
            );
            (b.0 - a.0) * (c.1 - b.1) - (b.1 - a.1) * (c.0 - b.0)
        })
        .filter(|turn| *turn != 0.0)
        .collect();
    turns.iter().all(|turn| *turn > 0.0) || turns.iter().all(|turn| *turn < 0.0)
}

/// A wipe's length in Vixen's cells: the longer of its two sides, a cell a
/// step.
fn wipe_length(corners: &[(f64, f64); 4]) -> f64 {
    let steps = |a: (f64, f64), b: (f64, f64)| {
        (a.0.trunc() - b.0.trunc())
            .abs()
            .max((a.1.trunc() - b.1.trunc()).abs())
            + 1.0
    };
    steps(corners[1], corners[2]).max(steps(corners[0], corners[3]))
}

/// How the wipes of a polygon run, as shares of the clip.
struct Timing {
    start: f64,
    time: f64,
    copies: i64,
    delay: f64,
    offset: (f64, f64),
}

const STILL: Timing = Timing {
    start: 0.0,
    time: 1.0,
    copies: 0,
    delay: 0.0,
    offset: (0.0, 0.0),
};

fn corners(frame: &Frame, piece: &[(f64, f64); 4]) -> Vec<(&'static str, Value)> {
    let [p0, p1, p2, p3] = piece.map(|point| frame.share(point));
    vec![
        ("x0", Value::Float(p0.0)),
        ("y0", Value::Float(p0.1)),
        ("x1", Value::Float(p1.0)),
        ("y1", Value::Float(p1.1)),
        ("x2", Value::Float(p2.0)),
        ("y2", Value::Float(p2.1)),
        ("x3", Value::Float(p3.0)),
        ("y3", Value::Float(p3.1)),
    ]
}

/// The clips of one polygon drawn with `fill`.
fn shape_clips(
    cx: &mut Context<'_>,
    frame: &Frame,
    polygon: &Polygon,
    fill: Fill,
    timing: &Timing,
    positioning: &Value,
) -> Vec<ClipSpec> {
    let Ok(target) = cx.target() else {
        return Vec::new();
    };
    let pieces = pieces(cx, polygon.kind, &polygon.points, fill);
    pieces
        .into_iter()
        .map(|(shape, piece)| {
            let mut params = vec![
                ("shape", Value::Option(shape)),
                ("fill", Value::Option(fill.option())),
            ];
            params.extend(corners(frame, &piece));
            params.extend([
                ("head_color", Value::Gradient(polygon.head_color.clone())),
                ("tail_color", Value::Gradient(polygon.tail_color.clone())),
                ("fill_color", Value::Gradient(polygon.fill_color.clone())),
                (
                    "head_level",
                    Value::follow(&polygon.head_level, |v| v / 100.0),
                ),
                (
                    "tail_level",
                    Value::follow(&polygon.tail_level, |v| v / 100.0),
                ),
                (
                    "fill_level",
                    Value::follow(&polygon.fill_level, |v| v / 100.0),
                ),
                (
                    "head_length",
                    Value::Float(polygon.head_length / wipe_length(&piece)),
                ),
                ("head_time", Value::Float(polygon.head_duration / 100.0)),
                ("acceleration", Value::Float(polygon.acceleration / 10.0)),
                ("wipe_start", Value::Float(timing.start)),
                ("wipe_time", Value::Float(timing.time)),
                ("copies", Value::Int(timing.copies)),
                ("copy_offset_x", Value::Float(timing.offset.0)),
                ("copy_offset_y", Value::Float(timing.offset.1)),
                ("copy_delay", Value::Float(timing.delay)),
                ("positioning", positioning.clone()),
            ]);
            cx.clip(target, "Morph", params)
        })
        .collect()
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let orientation = cx.choice("Orientation", "Horizontal", |name| match name {
        "Vertical" => Some("Vertical"),
        "Horizontal" => Some("Horizontal"),
        _ => None,
    });
    let polygon_type = cx.choice("PolygonType", "Pattern", |name| match name {
        "Pattern" => Some("Pattern"),
        "FreeForm" => Some("FreeForm"),
        "TimeBased" => Some("TimeBased"),
        _ => None,
    });
    let fill_type = cx.choice("PolygonFillType", Fill::Wipe, Fill::parse);
    let repeat_count = cx.int("RepeatCount", 0).max(0);
    let repeat_direction = cx.choice("RepeatDirection", (0.0, 1.0), |name| match name {
        "Left" => Some((-1.0, 0.0)),
        "Right" => Some((1.0, 0.0)),
        "Up" => Some((0.0, 1.0)),
        "Down" => Some((0.0, -1.0)),
        _ => None,
    });
    let repeat_skip = cx.int("RepeatSkip", 0) as f64;
    let stagger = cx.int("Stagger", 0) as f64;
    let head_length = cx.int("HeadLength", 4) as f64;
    let head_duration = cx.int("HeadDuration", 20) as f64;
    let acceleration = cx.int("Acceleration", 0) as f64;
    let head_color = gradient_or(cx, "HeadColor", [255, 255, 255]);
    let tail_color = gradient_or(cx, "TailColor", [255, 0, 0]);
    let fill_color = gradient_or(cx, "FillColor", [255, 0, 0]);
    let fill_polygon = cx.boolean("FillPolygon", true);
    // Pattern polygons keep their own brightness curves, which these set.
    let _ = (
        cx.curve("TailBrightness", VixenCurve::flat(100.0)),
        cx.curve("HeadBrightness", VixenCurve::flat(100.0)),
    );
    let fill_level = cx.curve("FillBrightness", VixenCurve::flat(100.0));
    let saved_width = cx.int("DisplayElementWidth", 0) as f64;
    let saved_height = cx.int("DisplayElementHeight", 0) as f64;
    let margin = cx.int("Margin", 0) as f64;
    let positioning = cx.positioning(orientation);

    let data = cx.data;
    let mut polygons: Vec<Polygon> = match contract::field(data, "MorphPolygonData") {
        Some(list) => list
            .children("MorphPolygonData")
            .filter_map(|entry| within(cx, entry, polygon))
            .collect(),
        None => Vec::new(),
    };
    // The display element Vixen saved the points on, or the target's Strings
    // layout when it saved none.
    let (width, height) = if saved_width > 0.0 && saved_height > 0.0 {
        (saved_width, saved_height)
    } else {
        let node = cx.target_node().unwrap_or_default();
        let strings = cx.targets.strings(node);
        let count = strings.len().max(1) as f64;
        let length = strings
            .iter()
            .map(|(_, leaves)| leaves.len())
            .max()
            .unwrap_or(1) as f64;
        if positioning == Value::Option("Locations") {
            cx.approximate(
                "DisplayElementWidth/Height unsaved on Locations: points read on the Strings grid",
            );
        }
        if orientation == "Horizontal" {
            (length, count)
        } else {
            (count, length)
        }
    };
    let frame = Frame {
        width,
        height,
        margin_x: (width * margin / 100.0).round(),
        margin_y: (height * margin / 100.0).round(),
    };
    if polygons.is_empty() {
        // Vixen's first shape fills the display element, wiped top down.
        let (right, bottom) = (frame.width - 1.0, frame.height - 1.0);
        polygons.push(Polygon {
            fill: Fill::Wipe,
            head_length,
            head_duration,
            acceleration,
            head_color: head_color.clone(),
            tail_color: tail_color.clone(),
            fill_color: fill_color.clone(),
            time: 0.0,
            kind: Kind::Polygon,
            points: vec![(0.0, 0.0), (right, 0.0), (right, bottom), (0.0, bottom)],
            start_offset: 0.0,
            head_level: VixenCurve::flat(100.0),
            tail_level: VixenCurve::flat(100.0),
            fill_level: VixenCurve::flat(100.0),
        });
    }
    let skip = (
        repeat_direction.0 * repeat_skip / (frame.width - 1.0).max(1.0),
        repeat_direction.1 * repeat_skip / (frame.height - 1.0).max(1.0),
    );

    let mut clips = Vec::new();
    match polygon_type {
        "Pattern" => {
            // The effect's head, tail and timing settings belong to the first
            // polygon.
            let first = &mut polygons[0];
            first.head_length = head_length;
            first.head_duration = head_duration;
            first.acceleration = acceleration;
            first.head_color = head_color;
            first.tail_color = tail_color;
            if fill_type == Fill::Wipe {
                let stagger = if stagger * repeat_count as f64 > 100.0 {
                    (100.0 / repeat_count as f64).trunc()
                } else {
                    stagger
                } / 100.0;
                for polygon in polygons.iter().filter(|polygon| polygon.fill == Fill::Wipe) {
                    let timing = if repeat_count == 0 && polygon.start_offset != 0.0 {
                        Timing {
                            start: stagger,
                            time: 1.0 - stagger,
                            ..STILL
                        }
                    } else {
                        Timing {
                            time: 1.0 - stagger * repeat_count as f64,
                            copies: repeat_count,
                            delay: stagger,
                            offset: skip,
                            ..STILL
                        }
                    };
                    clips.extend(shape_clips(
                        cx,
                        &frame,
                        polygon,
                        Fill::Wipe,
                        &timing,
                        &positioning,
                    ));
                }
            } else {
                let polygon = Polygon {
                    fill_color,
                    ..polygons[0].clone()
                };
                let timing = Timing {
                    copies: repeat_count,
                    offset: skip,
                    ..STILL
                };
                clips.extend(shape_clips(
                    cx,
                    &frame,
                    &polygon,
                    fill_type,
                    &timing,
                    &positioning,
                ));
            }
        }
        "TimeBased" if polygons.len() > 1 => {
            let first = &polygons[0];
            let (kind, count) = (first.kind, first.points.len());
            let mut keys: Vec<&Polygon> = polygons
                .iter()
                .filter(|polygon| {
                    polygon.kind == kind && (kind != Kind::Polygon || polygon.points.len() == count)
                })
                .collect();
            keys.sort_by(|a, b| a.time.total_cmp(&b.time));
            if kind == Kind::Ellipse {
                cx.approximate(
                    "TimeBased ellipses: corners move straight between keyframes, not turning",
                );
            }
            let fill = if fill_polygon {
                Fill::Solid
            } else {
                Fill::Outline
            };
            let shaped: Vec<Vec<Piece>> = keys
                .iter()
                .map(|key| pieces(cx, kind, &key.points, fill))
                .collect();
            let times: Vec<f64> = keys.iter().map(|key| key.time.clamp(0.0, 1.0)).collect();
            for index in 0..shaped[0].len() {
                let (shape, _) = shaped[0][index];
                let mut params = vec![
                    ("shape", Value::Option(shape)),
                    ("fill", Value::Option(fill.option())),
                ];
                let names = ["x0", "y0", "x1", "y1", "x2", "y2", "x3", "y3"];
                for (slot, name) in names.into_iter().enumerate() {
                    let path: Vec<(f64, f64)> = shaped
                        .iter()
                        .zip(&times)
                        .map(|(pieces, time)| {
                            let point = frame.share(pieces[index].1[slot / 2]);
                            (*time, if slot % 2 == 0 { point.0 } else { point.1 })
                        })
                        .collect();
                    params.push((name, Value::Over(path)));
                }
                params.extend([
                    ("head_color", Value::Gradient(fill_color.clone())),
                    ("tail_color", Value::Gradient(fill_color.clone())),
                    ("fill_color", Value::Gradient(fill_color.clone())),
                    ("fill_level", Value::follow(&fill_level, |v| v / 100.0)),
                    ("shown_from", Value::Float(times[0])),
                    ("shown_until", Value::Float(times[times.len() - 1])),
                    ("positioning", positioning.clone()),
                ]);
                clips.push(cx.clip(target, "Morph", params));
            }
        }
        _ => {
            // Free form, and time based with one shape, which Vixen draws free
            // form in the effect's fill color, solid or outlined.
            if polygon_type == "TimeBased" {
                let first = &mut polygons[0];
                first.fill_color = fill_color;
                first.fill = if fill_polygon {
                    Fill::Solid
                } else {
                    Fill::Outline
                };
            }
            for polygon in &polygons {
                let timing = if polygon.fill == Fill::Wipe && polygon.start_offset != 0.0 {
                    let start = polygon.start_offset / 100.0;
                    Timing {
                        start,
                        time: 1.0 - start,
                        ..STILL
                    }
                } else {
                    STILL
                };
                clips.extend(shape_clips(
                    cx,
                    &frame,
                    polygon,
                    polygon.fill,
                    &timing,
                    &positioning,
                ));
            }
        }
    }
    Ok(clips)
}
