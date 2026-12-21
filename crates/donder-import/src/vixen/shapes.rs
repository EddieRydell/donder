//! Reproduce Preview*::Layout in unrounded preview coordinates. Child
//! strings bind their own element ids, independently of the shape's name.
use super::{Error, Node, entries, guid};
use glam::{DVec2, DVec3};
use std::f64::consts::{PI, TAU};

fn scalar(node: &Node, key: &str) -> Result<f64, Error> {
    node.value(key)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|x| x.is_finite())
        .ok_or_else(|| Error(format!("bad or missing {key}")))
}
fn xy(p: &Node) -> Result<DVec2, Error> {
    Ok(DVec2::new(scalar(p, "X")?, scalar(p, "Y")?))
}
fn point(n: &Node, key: &str) -> Result<DVec2, Error> {
    xy(n.child(key)
        .ok_or_else(|| Error(format!("missing {key}")))?)
}

fn line(path: &[DVec2], count: usize, pad: bool) -> Result<Vec<DVec2>, Error> {
    let total = path.windows(2).map(|p| p[0].distance(p[1])).sum::<f64>();
    if path.len() < 2 || total <= 0. || (count < 2 && !pad) {
        return Err(Error("line has no length or too few pixels".into()));
    }
    let step = total / (count + 2 * usize::from(pad) - 1) as f64;
    let mut segment = 0;
    let mut start = 0.;
    let mut result = Vec::new();
    for i in 0..count {
        let distance = (i + usize::from(pad)) as f64 * step;
        loop {
            let a = path[segment];
            let b = path[segment + 1];
            let len = a.distance(b);
            if len > 0. && (distance <= start + len || segment + 2 == path.len()) {
                result.push(a.lerp(b, (distance - start) / len));
                break;
            }
            if segment + 2 >= path.len() {
                return Err(Error("zero length segment".into()));
            }
            segment += 1;
            start += len;
        }
    }
    Ok(result)
}

type Light = (String, DVec2);
fn append(
    out: &mut Vec<Light>,
    pixels: &[Node],
    points: Vec<DVec2>,
    custom: bool,
) -> Result<(), Error> {
    if points.len() != pixels.len() || pixels.is_empty() || out.len() + points.len() > 1_000_000 {
        return Err(Error("mismatched lights".into()));
    }
    for (pixel, point) in pixels.iter().zip(points) {
        if !custom && pixel.value("IsHighPrecision") == Some("true") {
            return Err(Error("high precision pixel outside a custom prop".into()));
        }
        out.push((guid(pixel.value("NodeId").unwrap_or("")), point));
    }
    Ok(())
}

pub(super) fn pixels(n: &Node, kind: &str) -> Result<Vec<(String, DVec3)>, Error> {
    let mut lights = Vec::new();
    let strings = entries(n, "_strings");
    let custom = kind == "PreviewCustomProp";
    let pixels = entries(n, if custom { "PropPixels" } else { "Pixels" });
    let count = pixels.len();
    if count > 1_000_000 {
        return Err(Error("more than one million pixels".into()));
    }
    if !strings.is_empty() {
        let mut paths = Vec::new();
        match kind {
            "PreviewRectangle" => {
                let bl = point(n, "_bottomLeft")?;
                let br = point(n, "_bottomRight")?;
                let tl = point(n, "_topLeft")?;
                let tr = point(n, "_topRight")?;
                match n.value("Direction") {
                    Some("CounterClockwise") => paths.extend([
                        (bl, br, false),
                        (br - DVec2::Y, tr + DVec2::Y, true),
                        (tr, tl, false),
                        (tl + DVec2::Y, bl - DVec2::Y, true),
                    ]),
                    Some("Clockwise") => paths.extend([
                        (bl, tl, false),
                        (tl + DVec2::X, tr - DVec2::X, true),
                        (tr, br, false),
                        (br - DVec2::X, bl + DVec2::X, true),
                    ]),
                    _ => return Err(Error("invalid rectangle direction".into())),
                }
            }
            "PreviewMultiString" => {
                let path = entries(n, "_points")
                    .iter()
                    .map(xy)
                    .collect::<Result<Vec<_>, _>>()?;
                for (idx, pair) in path.windows(2).enumerate() {
                    // PreviewMultiString sets only AddStartPadding on following strings.
                    let mut start = pair[0];
                    if idx > 0 {
                        let count = strings.get(idx).map_or(0, |s| entries(s, "Pixels").len());
                        if count == 0 {
                            return Err(Error("empty string".into()));
                        }
                        start = start.lerp(pair[1], 1. / count as f64);
                    }
                    paths.push((start, pair[1], false));
                }
            }
            "PreviewIcicle" => {
                let path = entries(n, "_points")
                    .iter()
                    .map(xy)
                    .collect::<Result<Vec<_>, _>>()?;
                if path.len() != 2
                    || scalar(n, "_stringCount")? != strings.len() as f64
                    || strings.len() < 2
                {
                    return Err(Error("invalid icicle endpoints".into()));
                }
                let step = DVec2::Y * scalar(n, "_verticalSpacing")?;
                for (i, s) in strings.iter().enumerate() {
                    let a = path[0].lerp(path[1], i as f64 / (strings.len() - 1) as f64);
                    paths.push((a, a + step * entries(s, "Pixels").len() as f64, false));
                }
            }
            "PreviewStarBurst" => {
                let tl = point(n, "_topLeft")?;
                let br = point(n, "_bottomRight")?;
                let center = (br + tl) / 2.;
                let start = scalar(n, "_XYRotation")?.to_radians();
                let inner = scalar(n, "_innerCircleSize")? / 2.;
                for i in 0..strings.len() {
                    let angle = DVec2::from_angle(start + TAU * i as f64 / strings.len() as f64);
                    paths.push((
                        center + inner * angle,
                        center + (br - tl) * angle / 2.,
                        false,
                    ));
                }
            }
            "PreviewMegaTree" => {
                let tl = point(n, "_topLeft")?;
                let br = point(n, "_bottomRight")?;
                let width = br.x - tl.x;
                let top = DVec2::new(scalar(n, "_topWidth")?, scalar(n, "_topHeight")?) / 2.;
                let base = DVec2::new(width, scalar(n, "_baseHeight")?) / 2.;
                let degrees = scalar(n, "_degrees")?;
                if scalar(n, "_stringCount")? != strings.len() as f64
                    || !(1.0..=360.).contains(&degrees)
                {
                    return Err(Error("invalid tree string count or degrees".into()));
                }
                let total = (360. / degrees * strings.len() as f64).ceil();
                let start = scalar(n, "_degreeOffset")?.to_radians();
                let step = if degrees <= 180. {
                    PI / (total / 2. - 1.)
                } else {
                    TAU / total
                };
                let x = tl.x + width / 2.;
                for (i, s) in strings.iter().enumerate() {
                    let t = (strings.len() - 1 - i) as f64 * step;
                    if !t.is_finite()
                        || t > degrees.to_radians() + step / 10.
                        || entries(s, "Pixels").len() as f64 != scalar(n, "_lightsPerString")?
                    {
                        return Err(Error("tree string mismatch".into()));
                    }
                    let angle = DVec2::from_angle(start + t);
                    paths.push((
                        DVec2::new(x, br.y - base.y) + base * angle,
                        DVec2::new(x, tl.y + top.y) + top * angle,
                        false,
                    ));
                }
            }
            "PreviewTriangle" => {
                let [a, b, c] = [
                    point(n, "_point1")?,
                    point(n, "_point2")?,
                    point(n, "_point3")?,
                ];
                paths.extend([(a, b, false), (b, c, false), (c, a, false)]);
            }
            "PreviewPixelGrid" => {
                let tl = point(n, "_topLeft")?;
                let br = point(n, "_bottomRight")?;
                if scalar(n, "_stringCount")? != strings.len() as f64 || strings.len() < 2 {
                    return Err(Error("grid string count mismatch".into()));
                }
                for (i, s) in strings.iter().enumerate() {
                    if entries(s, "Pixels").len() as f64 != scalar(n, "_lightsPerString")? {
                        return Err(Error("grid lights per string mismatch".into()));
                    }
                    let t = i as f64 / (strings.len() - 1) as f64;
                    let (a, b) = match n.value("_stringOrientation") {
                        Some("Vertical") => {
                            let x = tl.lerp(br, t).x;
                            (DVec2::new(x, br.y), DVec2::new(x, tl.y))
                        }
                        Some("Horizontal") => {
                            let bl = point(n, "_bottomLeft")?;
                            let y = bl.lerp(tl, t).y;
                            (DVec2::new(bl.x, y), DVec2::new(br.x, y))
                        }
                        _ => return Err(Error("unknown grid orientation".into())),
                    };
                    paths.push((a, b, false));
                }
            }
            _ => return Err(Error(format!("unsupported {kind} child strings"))),
        }
        if paths.len() != strings.len() {
            return Err(Error("mismatched child strings".into()));
        }
        for (s, (a, b, pad)) in strings.iter().zip(paths) {
            if s.attr("type").is_none_or(|k| !k.ends_with("PreviewLine")) {
                return Err(Error("child string is not a line".into()));
            }
            let px = entries(s, "Pixels");
            append(&mut lights, px, line(&[a, b], px.len(), pad)?, false)?;
        }
    } else {
        let points = match kind {
            "PreviewSingle" => vec![point(n, "p1")?],
            "PreviewLine" | "PreviewPolyLine" => {
                let path = entries(n, "_points")
                    .iter()
                    .map(xy)
                    .collect::<Result<Vec<_>, _>>()?;
                if kind == "PreviewLine" && path.len() != 2 {
                    return Err(Error("invalid line endpoints".into()));
                }
                line(&path, count, false)?
            }
            "PreviewArch" | "PreviewEllipse" if count >= 2 => {
                // PreviewTools.GetArcPoints / GetEllipsePoints
                let tl = point(n, "_topLeft")?;
                let br = point(n, "_bottomRight")?;
                let mut radii = (br - tl) / 2.;
                let (start, step) = if kind == "PreviewArch" {
                    radii.y *= 2.;
                    (PI, PI / (count - 1) as f64)
                } else {
                    (0., TAU / count as f64)
                };
                (0..count)
                    .map(|i| tl + radii * (DVec2::ONE + DVec2::from_angle(start + step * i as f64)))
                    .collect()
            }
            "PreviewCane" => {
                let tl = point(n, "_topLeftPoint")?;
                let br = point(n, "_bottomRightPoint")?;
                let bend = point(n, "_archLeftPoint")?;
                let stem = scalar(n, "_linePixelCount")? as usize;
                let hook = scalar(n, "_archPixelCount")? as usize;
                if stem.checked_add(hook) != Some(count) || hook < 2 {
                    return Err(Error("cane lights mismatch".into()));
                }
                let radii = DVec2::new((br.x - tl.x) / 2., bend.y - tl.y);
                let mut out = (0..stem)
                    .map(|i| DVec2::new(tl.x, br.y - (br.y - bend.y) * i as f64 / stem as f64))
                    .collect::<Vec<_>>();
                out.extend((0..hook).map(|i| {
                    tl + radii
                        * (DVec2::ONE + DVec2::from_angle(PI + PI * i as f64 / (hook - 1) as f64))
                }));
                out
            }
            "PreviewStar" => {
                let tl = point(n, "_topLeftPoint")?;
                let br = point(n, "_bottomRightPoint")?;
                let size = br - tl;
                let center = (tl + br) / 2.;
                let tips = scalar(n, "_pointCount")? as usize;
                if size.min_element() <= 10.
                    || tips < 2
                    || tips > count / 2
                    || !count.is_multiple_of(tips * 2)
                    || scalar(n, "_pixelCount")? != count as f64
                {
                    return Err(Error("invalid star size, points or lights".into()));
                }
                let inner = (size * scalar(n, "_insideSize")? / 100.).max(DVec2::splat(4.)) / 2.;
                let offset = scalar(n, "_XYRotation")?.to_radians();
                let clockwise = n.value("_stringDirection") == Some("Clockwise");
                let vertex = |i: usize| {
                    let angle = if clockwise { i } else { 2 * tips - i };
                    let (r, extra) = if i.is_multiple_of(2) {
                        (inner, 0.)
                    } else {
                        (size / 2., ((180 / tips) as f64).to_radians())
                    };
                    center
                        + r * DVec2::from_angle(
                            offset + extra + TAU * (angle / 2) as f64 / tips as f64,
                        )
                };
                let side = count / (2 * tips);
                (0..count)
                    .map(|i| {
                        vertex(i / side).lerp(vertex(i / side + 1), (i % side) as f64 / side as f64)
                    })
                    .collect()
            }
            "PreviewCustomProp" => pixels
                .iter()
                .map(|p| {
                    let v = p
                        .child("Location")
                        .ok_or_else(|| Error("missing custom pixel location".into()))?;
                    Ok(DVec2::new(scalar(v, "x")?, scalar(v, "y")?))
                })
                .collect::<Result<Vec<_>, Error>>()?,
            "PreviewNet" => return Err(Error("net shares one element across all lights".into())),
            _ => return Err(Error(format!("unsupported {kind}"))),
        };
        append(&mut lights, pixels, points, custom)?;
    }
    let min = lights
        .iter()
        .fold(DVec2::splat(f64::INFINITY), |a, p| a.min(p.1));
    let max = lights
        .iter()
        .fold(DVec2::splat(f64::NEG_INFINITY), |a, p| a.max(p.1));
    let center = (min + max) / 2.;
    let angle = if n.child("RotationAngle").is_some() {
        scalar(n, "RotationAngle")?
    } else {
        0.
    };
    let rot = DVec2::from_angle(angle.to_radians());
    Ok(lights
        .into_iter()
        .map(|(key, p)| {
            let p = center + rot.rotate(p - center);
            (key, DVec3::new(p.x, -p.y, 0.))
        })
        .collect())
}
