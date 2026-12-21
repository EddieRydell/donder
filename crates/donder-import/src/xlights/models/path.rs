//! PolyPointScreenLocation::SetCurveDataFromString and
//! PolyLineModel::DistributeLightsEvenly / DistributeLightsAcrossSegment.
use super::{DVec3, Error, Node, alternate, count, flag, number, origin, product, right, vec3};
use std::collections::BTreeMap;

fn floats(n: &Node, key: &str) -> Result<Vec<f64>, Error> {
    n.attr(key)
        .unwrap_or("")
        .trim_end_matches(',')
        .split_terminator(',')
        .map(|v| {
            v.trim()
                .parse::<f64>()
                .ok()
                .filter(|x| x.is_finite())
                .ok_or_else(|| Error(format!("invalid {key} coordinate")))
        })
        .collect()
}

fn sample(
    path: &[DVec3],
    extent: DVec3,
    count: usize,
    lead: f64,
    trail: f64,
) -> Result<Vec<DVec3>, Error> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let length = path.windows(2).map(|p| p[0].distance(p[1])).sum::<f64>();
    let gaps = (count - 1) as f64 + lead + trail;
    if length <= 0. {
        return Err(Error("zero length polyline".into()));
    }
    let step = if gaps > 0. { length / gaps } else { 0. };
    let mut pos = 0.;
    let mut i = 0;
    let mut points = Vec::new();
    for node in 0..count {
        let distance = step * (node as f64 + lead);
        loop {
            if i + 1 == path.len() {
                return Err(Error("point lies beyond polyline".into()));
            }
            let len = path[i].distance(path[i + 1]);
            if (distance <= pos + len || i + 2 == path.len()) && len > 0. {
                // VectorMath::rotationMatrixFromXAxisToVector snaps the
                // normalized segment to X when its direction cosine is
                // above 0.9999. The raw arclength still advances normally.
                let t = (distance - pos) / len;
                let normalized = (path[i + 1] - path[i]) / extent;
                let distance = normalized.length();
                let point = if normalized.x.abs() > 0.9999 * distance {
                    path[i] + DVec3::X * (normalized.x.signum() * distance * t * extent.x)
                } else {
                    path[i].lerp(path[i + 1], t)
                };
                points.push(point);
                break;
            }
            pos += len;
            i += 1;
        }
    }
    Ok(points)
}

fn paths(n: &Node, points: &[DVec3]) -> Result<(Vec<DVec3>, Vec<usize>), Error> {
    let controls = floats(n, "cPointData")?;
    let (controls, tail) = controls.as_chunks::<7>();
    if !tail.is_empty() {
        return Err(Error("invalid curve controls".into()));
    }
    let mut curves = BTreeMap::new();
    for p in controls {
        if p[0] < 0. || p[0].fract() != 0. || p[0] >= points.len() as f64 - 1. {
            return Err(Error("invalid curve segment".into()));
        }
        curves.insert(
            p[0] as usize,
            (DVec3::from_slice(&p[1..]), DVec3::from_slice(&p[4..])),
        );
    }
    // BezierCurveCubic3D::UpdatePoints uses 25 equal parameter steps.
    let mut vertices = vec![points[0]];
    let mut ends = vec![0];
    for (i, pair) in points.windows(2).enumerate() {
        if let Some(&(a, b)) = curves.get(&i) {
            for k in 1..25 {
                let t = k as f64 / 25.;
                let u = 1. - t;
                vertices.push(
                    u * u * u * pair[0]
                        + 3. * u * u * t * a
                        + 3. * u * t * t * b
                        + t * t * t * pair[1],
                );
            }
        }
        vertices.push(pair[1]);
        if vertices.len() > 1_000_000 {
            return Err(Error("more than one million points".into()));
        }
        ends.push(vertices.len() - 1);
    }
    Ok((vertices, ends))
}

pub(super) fn poly(
    n: &Node,
    count_nodes: usize,
    lights: usize,
    multi: bool,
) -> Result<Vec<DVec3>, Error> {
    if count(n, if multi { "MultiStrings" } else { "PolyStrings" }, 1)? != 1 || (multi && right(n))
    {
        return Err(Error(
            "unsupported multi-string or right-to-left point model".into(),
        ));
    }
    let raw = floats(n, "PointData")?;
    let size = count(n, "NumPoints", raw.len() / 3)?;
    if raw.len() != size * 3 || size == 0 {
        return Err(Error("point count mismatch".into()));
    }
    let scale = vec3(n, ["ScaleX", "ScaleY", "ScaleZ"], 1.)?;
    let start = origin(n)?;
    let points = raw
        .as_chunks::<3>()
        .0
        .iter()
        .copied()
        .map(DVec3::from_array)
        .collect::<Vec<_>>();
    if multi {
        return Ok(points.into_iter().map(|p| start + scale * p).collect());
    }
    let (vertices, ends) = paths(n, &points)?;
    let min = vertices.iter().copied().reduce(DVec3::min).unwrap();
    let max = vertices.iter().copied().reduce(DVec3::max).unwrap();
    let delta = max.y - min.y;
    let low = min.y;
    let extent = (max - min).map(|v| if v == 0. { 1. } else { v });
    let pattern = n
        .attr("DropPattern")
        .unwrap_or("1")
        .split(',')
        .map(|x| {
            x.trim()
                .parse::<i32>()
                .ok()
                .filter(|v| v.unsigned_abs() <= 1_000_000)
                .ok_or_else(|| Error("invalid drop size".into()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if pattern.contains(&0) {
        return Err(Error("polyline has unreachable drop positions".into()));
    }
    let max = pattern.iter().map(|n| n.unsigned_abs()).max().unwrap_or(1);
    let individual = n.attr("Seg1").is_some();
    let mut anchors = Vec::new();
    if individual {
        let corner = |i| match n.attr(&format!("Corner{i}")) {
            Some("Leading Segment") => 1.,
            Some("Trailing Segment") => 0.,
            _ => 0.5,
        };
        let mut total = 0;
        for (i, idx) in ends.windows(2).enumerate() {
            let count = count(n, &format!("Seg{}", i + 1), 0)?;
            total += count;
            if total > 1_000_000 || total * lights > 1_000_000 {
                return Err(Error("more than one million drops".into()));
            }
            if count == 0 {
                continue;
            }
            let samples = if max == 1 {
                product(count, lights)?
            } else {
                count
            };
            anchors.extend(sample(
                &vertices[idx[0]..=idx[1]],
                extent,
                samples,
                corner(i + 1),
                1. - corner(i + 2),
            )?);
        }
    } else {
        let mut total = 0;
        let mut drops = 0;
        while total < count_nodes {
            total += pattern[drops % pattern.len()].unsigned_abs() as usize;
            drops += 1;
        }
        let samples = if max == 1 {
            product(drops, lights)?
        } else {
            drops
        };
        // Automatic placement starts on the first endpoint, then
        // advances by total_length / drop_count.
        anchors = sample(&vertices, extent, samples, 0., 1.)?;
    }

    let yscale = if max > 1 && delta < max as f64 {
        1.
    } else {
        scale.y
    };
    let height = number(n, "ModelHeight", 1.)? * 10. * yscale;
    let mut nodes = Vec::new();
    let step = if max == 1 { lights } else { 1 };
    let mut runs = Vec::new();
    for (i, chunk) in anchors.chunks_exact(step).enumerate() {
        let mut middle = chunk.iter().sum::<DVec3>() / chunk.len() as f64;
        if delta < 0.1 {
            middle.y = low;
        }
        let mut p = start + middle * scale;
        if max > 1 && delta > 0. && delta < max as f64 {
            p.y = start.y + low * scale.y + (middle.y - low) / delta * max as f64;
        }
        let drop = pattern[i % pattern.len()];
        let size = drop.unsigned_abs() as usize;
        let run = nodes.len();
        if size + run > 1_000_000 || product(size + run, lights).is_err() {
            return Err(Error("too many polyline lights".into()));
        }
        for j in 0..size {
            let y = if flag(n, "AlternateNodes") {
                alternate(j, size)
            } else {
                j
            };
            let center = if max > 1 {
                (lights - 1) as f64 / (2. * lights as f64)
            } else {
                0.
            };
            nodes.push(p - DVec3::Y * (y as f64 + center) * height * drop.signum() as f64);
        }
        runs.push(run..nodes.len());
    }
    if right(n) {
        nodes = runs
            .into_iter()
            .rev()
            .flat_map(|range| nodes[range].iter().copied())
            .collect();
    }
    Ok(nodes)
}
