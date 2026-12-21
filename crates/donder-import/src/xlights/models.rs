//! Node order from each model's InitModel. Geometry functions returning
//! boxed coordinates use xLights' local render units.
use super::{Error, Node, boxed, count, number, origin, span, vec3};
use glam::{DQuat, DVec3};
use std::{collections::BTreeMap, f64::consts::TAU};
mod path;
use path::poly;
mod radial;
mod strings;

fn product(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_mul(b)
        .filter(|&n| n > 0 && n <= 1_000_000)
        .ok_or_else(|| Error("invalid light count (limit one million)".into()))
}
fn flag(n: &Node, key: &str) -> bool {
    matches!(n.attr(key), Some("1" | "true" | "TRUE"))
}
fn right(n: &Node) -> bool {
    n.attr("Dir") == Some("R")
}
fn alternate(i: usize, len: usize) -> usize {
    if i < len.div_ceil(2) {
        2 * i
    } else {
        (len - i - 1) * 2 + 1
    }
}

pub(super) fn points(n: &Node, kind: &str) -> Result<Vec<DVec3>, Error> {
    let a = count(n, "parm1", 1)?;
    let b = count(
        n,
        "parm2",
        if matches!(kind, "Single Line" | "Wreath") {
            50
        } else {
            1
        },
    )?;
    let c = count(n, "parm3", if kind == "Star" { 5 } else { 1 })?;
    if kind == "Custom" {
        return custom(n);
    }
    if kind == "Window Frame" {
        return window(n, a, b, c);
    }
    if kind == "MultiPoint" {
        return poly(n, 0, 1, true);
    }
    let total = product(a, b)?;
    match kind {
        "Single Line" => {
            // SingleLineModel::InitLine, InitModel and TwoPointScreenLocation.
            let start = origin(n)?;
            let delta = span(n)?;
            let count = product(total, c)?;
            let mut p = (0..total)
                .map(|i| {
                    let fraction = if count == 1 {
                        0.5
                    } else {
                        ((i * c) as f64 + (c - 1) as f64 / 2.) / (count - 1) as f64
                    };
                    start + delta * fraction
                })
                .collect::<Vec<_>>();
            if right(n) {
                for chunk in p.chunks_exact_mut(b) {
                    chunk.reverse();
                }
            }
            Ok(p)
        }
        "Poly Line" => poly(n, b, c, false),
        "Arches" => arches(n, a, b, c),
        "Wreath" | "Circle" | "Star" | "Spinner" => radial::points(n, kind, total, b, c),
        "Icicles" | "Candy Canes" => strings::points(n, kind, a, b, c),
        _ => Err(Error(format!("unsupported model {kind}"))),
    }
}

// CustomModel::InitCustomMatrix. Bounds are those of the occupied cells.
fn custom(n: &Node) -> Result<Vec<DVec3>, Error> {
    let mut cells = BTreeMap::<usize, Vec<DVec3>>::new();
    let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
    let mut total = 0;
    for (z, layer) in n.attr("CustomModel").unwrap_or("").split('|').enumerate() {
        for (y, row) in layer.split(';').enumerate() {
            for (x, cell) in row.split(',').enumerate() {
                total += 1;
                if total > 1_000_000 {
                    return Err(Error("more than one million custom cells".into()));
                }
                if cell.trim().is_empty() {
                    continue;
                }
                let node = cell
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| Error("bad custom node".into()))?;
                if node == 0 {
                    continue;
                }
                let p = DVec3::new(x as f64, -(y as f64), -(z as f64));
                cells.entry(node).or_default().push(p);
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
    }
    let center = (lo + hi) / 2.;
    let mut points = Vec::new();
    for (key, locations) in cells {
        if key != points.len() + 1 {
            return Err(Error("custom node numbering has gaps".into()));
        }
        if locations
            .windows(2)
            .any(|pair| (pair[0] - pair[1]).abs().max_element() > 1.)
        {
            return Err(Error("custom node cells are not adjacent".into()));
        }
        points.push(locations.iter().sum::<DVec3>() / locations.len() as f64 - center);
    }
    boxed(n, points)
}

// WindowFrameModel::InitFrame. Horizontal segments exclude corners;
// both vertical segments include them. Rotate the perimeter to the start.
fn window(n: &Node, top: usize, side: usize, bottom: usize) -> Result<Vec<DVec3>, Error> {
    if side < 2 || top + bottom + 2 * side > 1_000_000 {
        return Err(Error("invalid window sides".into()));
    }
    let width = (top.max(bottom) + 2) as f64;
    let height = (side - 1) as f64;
    let mut points = Vec::new();
    for i in 0..side {
        points.push(DVec3::new(-width / 2., i as f64 - height / 2., 0.));
    }
    for i in 1..=top {
        points.push(DVec3::new(
            width * (i as f64 / (top + 1) as f64 - 0.5),
            height / 2.,
            0.,
        ));
    }
    for i in 0..side {
        points.push(DVec3::new(width / 2., height / 2. - i as f64, 0.));
    }
    for i in 1..=bottom {
        points.push(DVec3::new(
            width * (0.5 - i as f64 / (bottom + 1) as f64),
            -height / 2.,
            0.,
        ));
    }
    let start = match (right(n), n.attr("StartSide") == Some("T")) {
        (false, false) => 0,
        (false, true) => side - 1,
        (true, true) => side + top,
        (true, false) => 2 * side + top - 1,
    };
    points.rotate_left(start);
    if n.attr("Rotation") == Some("CCW") {
        points[1..].reverse();
    }
    boxed(n, points)
}

// ThreePointScreenLocation::PrepareToDraw
fn along(n: &Node, width: f64, points: Vec<DVec3>) -> Result<Vec<DVec3>, Error> {
    let start = origin(n)?;
    let delta = span(n)?;
    let direction = delta
        .try_normalize()
        .ok_or_else(|| Error("zero length model".into()))?;
    let rotation = if direction.x < 0. {
        DQuat::from_rotation_arc(DVec3::X, -direction) * DQuat::from_rotation_y(TAU / 2.)
    } else {
        DQuat::from_rotation_arc(DVec3::X, direction)
    } * DQuat::from_rotation_x(number(n, "RotateX", 0.)?.to_radians());
    Ok(points
        .into_iter()
        .map(|p| start + rotation * p * (delta.length() / width))
        .collect())
}

// ArchesModel::SetArchCoord
fn arches(n: &Node, a: usize, b: usize, c: usize) -> Result<Vec<DVec3>, Error> {
    if n.attr("LayerSizes").is_some_and(|s| !s.is_empty()) {
        return Err(Error("layered arches".into()));
    }
    let lights = product(product(a, b)?, c)?;
    let seg = (b * c) as f64;
    let arc = number(n, "Arc", number(n, "arc", 180.)?)?.to_radians();
    let width = seg + (seg - 1.) * (arc / 2.).sin();
    let gap = number(n, "Gap", 0.)?;
    let height = number(n, "Height", 1.)?;
    let (sin, cos) = number(n, "ArchesSkew", number(n, "Angle", 0.)?)?
        .to_radians()
        .sin_cos();
    let mut min_y = f64::INFINITY;
    let mut points = Vec::new();
    for i in 0..lights {
        let t = if seg == 1. {
            0.
        } else {
            (i % (b * c)) as f64 / (seg - 1.) - 0.5
        };
        let x = (i / (b * c)) as f64 * (width + gap) + seg + (seg - 1.) * (arc * t).sin();
        let y = seg * (arc * t).cos();
        min_y = min_y.min(y);
        points.push(DVec3::new(x - y * height * sin, y * height * cos, 0.));
    }
    if min_y > 1. {
        for p in &mut points {
            p.y -= min_y;
        }
    }
    let mut nodes = points
        .chunks_exact(c)
        .map(|v| v.iter().sum::<DVec3>() / c as f64)
        .collect::<Vec<_>>();
    if right(n) {
        nodes.reverse();
    }
    along(n, width * a as f64 + gap * (a - 1) as f64, nodes)
}
