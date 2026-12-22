//! Vixen's Whirlpool effect: the library's Whirlpool, a rectangular spiral in
//! each panel of a grid of panels, y up as Vixen's buffer. Each panel's whirl
//! comes from its `WhirlData` entry; identical whirls play as one clip over
//! every panel, others as a clip a panel. Donder's spiral is the arm's
//! closed form: Vixen's mitered leading edge and corner overlaps are not
//! drawn.

use super::plasma::{orientation, present};
use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::{ClipSpec, Value};
use crate::vixen::sequence::values::{VixenCurve, solid};
use crate::xml::Element;
use donder_language::{values::Color, values::Gradient};

/// `f` reading the data element `data` nested in the effect's data, such
/// as an entry of a list of settings.
pub(super) fn within<'b, R>(
    cx: &'b mut Context<'_>,
    data: &'b Element,
    f: impl FnOnce(&mut Context<'b>) -> R,
) -> R {
    let mut nested = Context {
        effect: cx.effect.clone(),
        data,
        node: cx.node,
        targets: cx.targets,
        names: cx.names,
        frame: cx.frame,
        marks: cx.marks,
        profile: cx.profile,
        project: cx.project,
        version: cx.version,
        audio: cx.audio.as_deref_mut(),
        report: &mut *cx.report,
    };
    f(&mut nested)
}

pub(super) fn rgb(bytes: [u8; 3]) -> Gradient {
    solid(Color::from_bytes(bytes))
}

/// The gradient field `name`, or a solid `default` when it is missing.
pub(super) fn gradient_or(cx: &mut Context<'_>, name: &str, default: [u8; 3]) -> Gradient {
    if present(cx, name) {
        cx.gradient(name)
    } else {
        rgb(default)
    }
}

/// One whirl's settings, in the library's terms.
#[derive(Clone, PartialEq)]
struct Whirl {
    enabled: bool,
    mode: &'static str,
    tail_length: i64,
    start_corner: &'static str,
    direction: &'static str,
    rotation: &'static str,
    spacing: i64,
    thickness: i64,
    reverse: bool,
    show_3d: bool,
    color_mode: &'static str,
    band_length: i64,
    single_color: Gradient,
    colors: Vec<Gradient>,
    left: Gradient,
    right: Gradient,
    top: Gradient,
    bottom: Gradient,
}

/// The whirl settings of `cx`'s data: the effect's own, or a `WhirlData`.
fn whirl(cx: &mut Context<'_>) -> Whirl {
    let enabled = cx.boolean("Enabled", true);
    // Vixen recomputes a whirl's place and size at render.
    for name in ["X", "Y", "Width", "Height"] {
        let _ = cx.int(name, 0);
    }
    let mode = cx.choice("WhirlMode", "Continuous", |name| match name {
        "RecurrentWhirls" => Some("Continuous"),
        "SymmetricalWhirls" => Some("Concentric"),
        "Meteor" => Some("Meteor"),
        _ => None,
    });
    let start_corner = cx.choice("StartLocation", "TopLeft", |name| match name {
        "TopLeft" => Some("TopLeft"),
        "BottomLeft" => Some("BottomLeft"),
        "TopRight" => Some("TopRight"),
        "BottomRight" => Some("BottomRight"),
        _ => None,
    });
    let direction = cx.choice("WhirlDirection", "In", |name| match name {
        "In" => Some("In"),
        "Out" => Some("Out"),
        "InAndOut" => Some("InAndOut"),
        _ => None,
    });
    let rotation = cx.choice("Rotation", "Clockwise", |name| match name {
        "Clockwise" => Some("Clockwise"),
        "CounterClockwise" => Some("CounterClockwise"),
        _ => None,
    });
    let color_mode = cx.choice("ColorMode", "SingleColor", |name| match name {
        "GradientOverTime" => Some("SingleColor"),
        "LegColors" => Some("SideColors"),
        "RectangularRings" => Some("ColorRings"),
        "Bands" => Some("ColorBands"),
        _ => None,
    });
    Whirl {
        enabled,
        mode,
        tail_length: cx.int("TailLength", 10),
        start_corner,
        direction,
        rotation,
        spacing: cx.int("Spacing", 2),
        thickness: cx.int("Thickness", 2),
        reverse: cx.boolean("ReverseDraw", false),
        show_3d: cx.boolean("Show3D", false),
        // Vixen's Meteor colors by the single gradient along its tail.
        color_mode: if mode == "Meteor" {
            "SingleColor"
        } else {
            color_mode
        },
        band_length: cx.int("BandLength", 10),
        single_color: gradient_or(cx, "SingleColor", [255, 0, 0]),
        colors: cx.gradients("Colors", vec![rgb([255, 0, 0]), rgb([255, 255, 255])]),
        left: gradient_or(cx, "LeftColor", [0, 0, 255]),
        right: gradient_or(cx, "RightColor", [255, 255, 0]),
        top: gradient_or(cx, "TopColor", [255, 0, 0]),
        bottom: gradient_or(cx, "BottomColor", [0, 128, 0]),
    }
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let orientation = orientation(cx);
    let scale_factor = cx.int("RenderScaleFactor", 1);
    let columns = cx.int("Columns", 1).max(1);
    let rows = cx.int("Rows", 1).max(1);
    let panel_spacing = cx.int("PanelSpacing", 0) as f64;
    // Whirls carry their own settings either way; this only shows them.
    let _ = cx.boolean("IndividualConfiguration", false);
    let iterations = cx.int("Iterations", 1);
    let pause = cx.int("PauseAtEnd", 5) as f64;
    let x_scale = cx.int("XScale", 100) as f64;
    let y_scale = cx.int("YScale", 100) as f64;
    let x_offset = cx.curve("XOffsetCurve", VixenCurve::flat(50.0));
    let y_offset = cx.curve("YOffsetCurve", VixenCurve::flat(50.0));
    let level = cx.curve("Intensity", VixenCurve::flat(100.0));
    let own = whirl(cx);
    let data = cx.data;
    let mut whirls: Vec<Whirl> = match contract::field(data, "WhirlData") {
        Some(list) => list
            .children("WhirlData")
            .map(|entry| within(cx, entry, whirl))
            .collect(),
        None => Vec::new(),
    };
    if whirls.is_empty() {
        whirls.push(own);
    }
    // Vixen fits the list to the panels: extras dropped, missing ones copies
    // of the last.
    let panels = (rows * columns) as usize;
    whirls.truncate(panels);
    while whirls.len() < panels {
        let last = whirls[whirls.len() - 1].clone();
        whirls.push(last);
    }
    let positioning = cx.positioning(orientation);
    if scale_factor != 1 && positioning == Value::Option("Locations") {
        cx.approximate("RenderScaleFactor: drawn on Donder's location grid, not coarsened");
    }
    let shared = whirls
        .iter()
        .all(|whirl| whirl.enabled && *whirl == whirls[0]);
    let drawn: Vec<(i64, &Whirl)> = if shared {
        vec![(-1, &whirls[0])]
    } else {
        whirls
            .iter()
            .enumerate()
            .filter(|(_, whirl)| whirl.enabled)
            .map(|(index, whirl)| (index as i64, whirl))
            .collect()
    };
    let clips: Vec<ClipSpec> = drawn
        .into_iter()
        .map(|(panel, whirl)| {
            cx.clip(
                target,
                "Whirlpool",
                vec![
                    ("mode", Value::Option(whirl.mode)),
                    ("direction", Value::Option(whirl.direction)),
                    ("rotation", Value::Option(whirl.rotation)),
                    ("start_corner", Value::Option(whirl.start_corner)),
                    ("reverse", Value::Bool(whirl.reverse)),
                    ("color_mode", Value::Option(whirl.color_mode)),
                    ("single_color", Value::Gradient(whirl.single_color.clone())),
                    ("colors", Value::Gradients(whirl.colors.clone())),
                    ("left_color", Value::Gradient(whirl.left.clone())),
                    ("right_color", Value::Gradient(whirl.right.clone())),
                    ("top_color", Value::Gradient(whirl.top.clone())),
                    ("bottom_color", Value::Gradient(whirl.bottom.clone())),
                    ("thickness", Value::Float(whirl.thickness as f64 / 100.0)),
                    ("spacing", Value::Float(whirl.spacing as f64 / 100.0)),
                    (
                        "tail_length",
                        Value::Float(whirl.tail_length as f64 / 100.0),
                    ),
                    (
                        "band_length",
                        Value::Float(whirl.band_length as f64 / 100.0),
                    ),
                    ("show_3d", Value::Bool(whirl.show_3d)),
                    ("iterations", Value::Int(iterations)),
                    ("pause", Value::Float(pause / 100.0)),
                    ("rows", Value::Int(rows)),
                    ("columns", Value::Int(columns)),
                    ("panel_spacing", Value::Float(panel_spacing / 100.0)),
                    ("panel", Value::Int(panel)),
                    ("area_width", Value::Float(x_scale / 100.0)),
                    ("area_height", Value::Float(y_scale / 100.0)),
                    // Above 50 the whirls move right and up, up to half the grid.
                    ("offset_x", Value::follow(&x_offset, |v| (v - 50.0) / 100.0)),
                    ("offset_y", Value::follow(&y_offset, |v| (v - 50.0) / 100.0)),
                    ("intensity", Value::follow(&level, |v| v / 100.0)),
                    ("positioning", positioning.clone()),
                ],
            )
        })
        .collect();
    Ok(clips)
}
