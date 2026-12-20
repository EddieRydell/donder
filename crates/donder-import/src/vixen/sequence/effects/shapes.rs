//! Vixen's Shapes: the library's Shapes, Vixen's geometric shapes drawn in
//! closed form at random places, still or bouncing or wrapping, turning,
//! growing or shrinking and fading. Vixen's Christmas, Halloween and file
//! shapes are SVG art; each plays as a geometric stand-in.

use super::plasma::{orientation, red_lime_blue};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{VixenCurve, solid};
use donder_language::values::Color;

/// `GeometricShapesList`, as the library's Shape options of the same names.
const GEOMETRIC: [&str; 14] = [
    "Random",
    "Arrow",
    "Circle",
    "Cross",
    "Ellipse",
    "Polygon",
    "Rectangle",
    "Square",
    "Star",
    "ConcaveStar",
    "NonIntersectingStar",
    "NorthStar",
    "Triangle",
    "Heart",
];

/// `ChristmasShapesList`, each with its geometric stand-in.
const CHRISTMAS: [(&str, &str); 23] = [
    ("Random", "Random"),
    ("Balloon", "Ellipse"),
    ("Balloon2", "Ellipse"),
    ("Bauble", "Circle"),
    ("Bauble2", "Circle"),
    ("Bow", "Cross"),
    ("CandyCane", "Rectangle"),
    ("GingerBreadMan", "Cross"),
    ("GingerBreadMan2", "Cross"),
    ("Mistletoe", "Circle"),
    ("Present", "Square"),
    ("SantasHat", "Triangle"),
    ("Sleigh", "Rectangle"),
    ("SnowFlake", "NorthStar"),
    ("SnowFlake2", "NorthStar"),
    ("SnowMan", "Circle"),
    ("SnowMan2", "Circle"),
    ("Star", "Star"),
    ("Stocking", "Rectangle"),
    ("Tree", "Triangle"),
    ("Tree2", "Triangle"),
    ("Reindeer", "Ellipse"),
    ("Wreath", "Circle"),
];

/// `HalloweenShapesList`, each with its geometric stand-in.
const HALLOWEEN: [(&str, &str); 17] = [
    ("Random", "Random"),
    ("Coffin", "Polygon"),
    ("Cross", "Cross"),
    ("Cross2", "Cross"),
    ("Ghost", "Ellipse"),
    ("Ghost2", "Ellipse"),
    ("Hand", "Star"),
    ("Knife", "Rectangle"),
    ("Skull", "Circle"),
    ("HauntedHouse", "Square"),
    ("Pumpkin", "Circle"),
    ("SkullandBone", "Cross"),
    ("SkullandBone1", "Cross"),
    ("Spider", "NorthStar"),
    ("Tombstone", "Rectangle"),
    ("Tombstone2", "Rectangle"),
    ("Web", "NonIntersectingStar"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum List {
    Geometric,
    Christmas,
    Halloween,
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    None,
    Create,
    Remove,
}

/// Vixen's `CalculateConcaveRadius`: where a star's lines from each tip to
/// the tip `skip` along cross, as a share of its radius.
fn concave_radius(points: i64, skip: i64) -> f64 {
    if points < 5 {
        return 0.33;
    }
    let step = std::f64::consts::TAU / points as f64;
    let theta = -std::f64::consts::FRAC_PI_2;
    let point = |angle: f64| (angle.cos(), angle.sin());
    let (p1, p2) = (point(theta), point(theta + step * skip as f64));
    let (p3, p4) = (
        point(theta + step),
        point(theta + step - step * skip as f64),
    );
    let (dx12, dy12) = (p2.0 - p1.0, p2.1 - p1.1);
    let (dx34, dy34) = (p4.0 - p3.0, p4.1 - p3.1);
    let t1 = ((p1.0 - p3.0) * dy34 + (p3.1 - p1.1) * dx34) / (dy12 * dx34 - dx12 * dy34);
    let (x, y) = (p1.0 + dx12 * t1, p1.1 + dy12 * t1);
    (x * x + y * y).sqrt()
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let outline_colors = cx.gradients("OutlineColors", vec![solid(Color::from_bytes([255, 0, 0]))]);
    let fill_colors = cx.gradients(
        "FirstFillColors",
        vec![solid(Color::from_bytes([0, 0, 255]))],
    );
    let _second_fill = cx.gradients("SecondFillColors", red_lime_blue());
    let file_name = cx.text("FileName").unwrap_or_default().to_string();
    let rounded_corner = cx.boolean("RoundedCorner", false);
    let fade = cx.choice("FadeType", "None", |name| {
        ["None", "In", "Out", "Random"]
            .into_iter()
            .find(|option| *option == name)
    });
    let star_points = cx.int("StarPoints", 7);
    let open_star_points = cx.int("NonIntersectingStarPoints", 6);
    let skip_points = cx.int("SkipPoints", 3);
    let polygon_sides = cx.int("PolygonSides", 6);
    let shape_ratio = cx.int("ShapeSizeRatio", 50) as f64;
    let cross_ratio = cx.int("CrossSizeRatio", 100) as f64;
    let star_inside = cx.int("StarInsideSize", 50) as f64;
    let dash = cx.curve("ShapeOutLineCurve", VixenCurve::flat(100.0));
    let stroke_width = cx.int("StrokeWidth", 1);
    let gap = cx.curve("ShapeOutLineSpaceCurve", VixenCurve::flat(0.0));
    let angle_variation = cx.curve("AngleSpeedVariationCurve", VixenCurve::flat(5.0));
    let center_angle = cx.curve("CenterAngleSpeedCurve", VixenCurve::flat(20.0));
    let size_speed_variation = cx.curve("SizeSpeedVariationCurve", VixenCurve::flat(5.0));
    let center_size_speed = cx.curve("CenterSizeSpeedCurve", VixenCurve::flat(20.0));
    let speed_variation = cx.curve("SpeedVariationCurve", VixenCurve::flat(5.0));
    let center_speed = cx.curve("CenterSpeedCurve", VixenCurve::flat(20.0));
    let size = cx.curve("SizeCurve", VixenCurve::flat(40.0));
    let size_variation = cx.curve("SizeVariationCurve", VixenCurve::flat(30.0));
    let center_size = cx.curve("CenterSizeCurve", VixenCurve::flat(20.0));
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let list = cx.choice("ShapeList", List::Geometric, |name| match name {
        "GeometricShapes" => Some(List::Geometric),
        "ChristmasShapes" => Some(List::Christmas),
        "HalloweenShapes" => Some(List::Halloween),
        "File" => Some(List::File),
        _ => None,
    });
    let movement = cx.choice("ShapeType", "Wrap", |name| {
        ["None", "Bounce", "Wrap"]
            .into_iter()
            .find(|option| *option == name)
    });
    let size_mode = cx.choice("SizeMode", "Grow", |name| match name {
        "In" => Some("Shrink"),
        "Out" => Some("Grow"),
        "Random" => Some("Random"),
        _ => None,
    });
    let geometric = cx.choice("GeometricShapesList", "Square", |name| {
        GEOMETRIC.into_iter().find(|option| *option == name)
    });
    let christmas = cx.choice("ChristmasShapesList", ("SnowMan", "Circle"), |name| {
        CHRISTMAS.into_iter().find(|(option, _)| *option == name)
    });
    let halloween = cx.choice("HalloweenShapesList", ("Skull", "Circle"), |name| {
        HALLOWEEN.into_iter().find(|(option, _)| *option == name)
    });
    let random_size = cx.boolean("RandomSize", true);
    let fill = cx.boolean("Fill", false);
    let stroke_fill = cx.boolean("StrokeFill", true);
    let scale_to_grid = cx.boolean("ScaleToGrid", false);
    let random_angle = cx.boolean("RandomAngle", true);
    let remove_shape = cx.boolean("RemoveShape", false);
    let y_offset = cx.curve("YOffsetCurve", VixenCurve::flat(50.0));
    let x_offset = cx.curve("XOffsetCurve", VixenCurve::flat(50.0));
    let angle = cx.curve("AngleCurve", VixenCurve(vec![(0.0, 0.0), (100.0, 100.0)]));
    let count = cx.curve("ShapeCountCurve", VixenCurve::flat(6.0));
    let initial_count = cx.int("ShapeCount", 10);
    let orientation = orientation(cx);
    let marks = cx
        .mark_collection("MarkCollectionId")
        .map(|marks| (marks.id, marks.marks.len()));
    let mode = cx.choice("ShapeMode", Mode::None, |name| match name {
        "None" => Some(Mode::None),
        "CreateShapesMarkCollection" => Some(Mode::Create),
        "RemoveShapesMarkCollection" => Some(Mode::Remove),
        _ => None,
    });
    let positioning = cx.positioning(orientation);

    let shape = match list {
        List::Geometric => geometric,
        List::Christmas | List::Halloween => {
            let (art, stand_in) = if list == List::Christmas {
                christmas
            } else {
                halloween
            };
            let list_name = if list == List::Christmas {
                "Christmas"
            } else {
                "Halloween"
            };
            cx.approximate(&format!("ShapeList {list_name}: {art} drawn as {stand_in}"));
            stand_in
        }
        List::File => {
            let _ = file_name;
            cx.approximate("ShapeList File: SVG art drawn as a circle");
            "Circle"
        }
    };
    if rounded_corner && stroke_fill && list == List::Geometric {
        cx.approximate("RoundedCorner: corners stay sharp");
    }
    if stroke_fill && gap.0.iter().any(|(_, v)| *v > 0.0) {
        cx.approximate("ShapeOutLineSpace: dashes measured around the shape's center");
    }
    if mode == Mode::Create && marks.is_some_and(|(_, count)| count > 50) {
        cx.approximate("CreateShapesMarkCollection: the latest 50 shapes show");
    }
    let frame_ms = cx.frame.as_secs_f64() * 1000.0;
    // Random turning: each frame adds int(U * (center + variation / 2))
    // degrees, on average half of that less half a degree.
    let variation_now = angle_variation.at(0.0);
    let angle_speed = Value::follow(&center_angle, move |c| {
        ((0.45 * c + 0.225 * variation_now) / 2.0 - 0.5).max(0.0) * 1000.0 / frame_ms
    });
    // Growing: each frame multiplies the size by U * s when that is above
    // 1, s = (center + variation / 2) / 10; its mean log is ln s - 1 + 1 / s.
    let grow = remove_shape && !scale_to_grid;
    let s = (10.0 + center_size_speed.at(0.0) * 0.06 + size_speed_variation.at(0.0) * 0.02) / 10.0;
    let size_speed = if s > 1.0 {
        (s.ln() - 1.0 + 1.0 / s) * 1000.0 / frame_ms
    } else {
        0.0
    };
    if grow {
        cx.approximate("RemoveShape: sizes change smoothly at Vixen's average rate");
    }
    let source = match mode {
        Mode::None => "Count",
        Mode::Create => "MarkCreate",
        Mode::Remove => "MarkRemove",
    };
    let rad = 100.0 - (stroke_width as f64 + 1.0);
    Ok(vec![cx.clip(
        target,
        "Shapes",
        vec![
            ("shape", Value::Option(shape)),
            ("fill_colors", Value::Gradients(fill_colors)),
            ("outline_colors", Value::Gradients(outline_colors)),
            ("shape_marks", Value::Marks(marks.map(|(id, _)| id))),
            ("fill", Value::Bool(fill)),
            ("outline", Value::Bool(stroke_fill)),
            ("outline_width", Value::Float(stroke_width as f64)),
            ("dash", Value::follow(&dash, |v| v)),
            ("gap", Value::follow(&gap, |v| v)),
            ("shape_ratio", Value::Float(shape_ratio / 100.0)),
            ("cross_ratio", Value::Float(cross_ratio / 100.0)),
            ("polygon_sides", Value::Int(polygon_sides)),
            ("star_points", Value::Int(star_points)),
            (
                "star_inner",
                Value::Float(concave_radius(star_points, skip_points)),
            ),
            ("open_star_points", Value::Int(open_star_points)),
            ("open_star_inner", Value::Float(star_inside / 2.0 / rad)),
            ("source", Value::Option(source)),
            ("count", Value::follow(&count, |v| (1.0 + v * 0.49).floor())),
            ("initial_count", Value::Int(initial_count)),
            ("movement", Value::Option(movement)),
            ("speed", Value::follow(&center_speed, |v| v)),
            ("speed_variation", Value::follow(&speed_variation, |v| v)),
            ("random_angle", Value::Bool(random_angle)),
            ("angle", Value::follow(&angle, |v| v * 3.6)),
            ("angle_speed", angle_speed),
            ("random_size", Value::Bool(random_size)),
            ("size", Value::follow(&size, |v| v / 50.0)),
            ("center_size", Value::Float(center_size.at(0.0) / 50.0)),
            (
                "size_variation",
                Value::Float(size_variation.at(0.0) / 50.0),
            ),
            ("grow", Value::Option(if grow { size_mode } else { "None" })),
            ("size_speed", Value::Float(size_speed)),
            ("stagger", Value::Float(3.0 * frame_ms / 1000.0)),
            ("fade", Value::Option(fade)),
            ("scale_to_grid", Value::Bool(scale_to_grid)),
            ("x_offset", Value::follow(&x_offset, |v| v / 50.0 - 1.0)),
            ("y_offset", Value::follow(&y_offset, |v| v / 50.0 - 1.0)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
