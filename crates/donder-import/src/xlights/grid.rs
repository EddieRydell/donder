//! MatrixModel::InitVMatrix/InitHMatrix first establish a channel-ordered
//! buffer. Trees and spheres replace its flat pixel positions, retaining
//! the same order and string boundaries.
use super::{DVec3, Error, Node, boxed, count, number};
use std::f64::consts::{PI, TAU};

pub(super) fn points(n: &Node) -> Result<Vec<DVec3>, Error> {
    let kind = n.attr("DisplayAs").unwrap_or("");
    let vertical = match kind {
        "Sphere" | "Vert Matrix" => true,
        "Horiz Matrix" => false,
        "Matrix" => n.attr("Vertical") == Some("true"),
        _ if kind.starts_with("Tree") => {
            let vertical = n.attr("StrandDir").unwrap_or("Vertical") == "Vertical";
            if vertical && count(n, "exportFirstStrand", 1)? > 1 {
                return Err(Error(
                    "vertical tree first exported strand above one".into(),
                ));
            }
            vertical
        }
        _ => return Err(Error(format!("unsupported grid {kind}"))),
    };
    let strings = count(n, "parm1", 1)?;
    let nodes = count(n, "parm2", 1)?;
    if strings == 0 || nodes == 0 || strings * nodes > 1_000_000 {
        return Err(Error("invalid matrix dimensions".into()));
    }
    let folds = count(n, "parm3", 1)?.clamp(1, nodes);
    let lanes = strings * folds;
    let length = nodes / folds;
    let (width, height) = if vertical {
        (lanes, length)
    } else {
        (length, lanes)
    };
    let alternate = n.attr("AlternateNodes") == Some("true");
    let zigzag = !alternate && n.attr("NoZig") != Some("true");
    let mut positions = Vec::with_capacity(width * height);
    for lane in 0..lanes {
        for i in 0..length {
            let along = if alternate {
                if i < length.div_ceil(2) {
                    2 * i
                } else {
                    2 * (length - i - 1) + 1
                }
            } else if zigzag && lane % folds % 2 == 1 {
                length - i - 1
            } else {
                i
            };
            let (mut x, mut y) = if vertical {
                (lane, along)
            } else {
                (along, lane)
            };
            if n.attr("Dir") == Some("R") {
                x = width - 1 - x;
            }
            if n.attr("StartSide") == Some("T") {
                y = height - 1 - y;
            }
            positions.push(DVec3::new(x as f64, y as f64, 0.));
        }
    }
    if kind == "Sphere" {
        sphere(n, width, height, &mut positions)?;
    } else if kind.starts_with("Tree") {
        tree(n, width, height, &mut positions)?;
    } else {
        let center = DVec3::new((width / 2) as f64, (height / 2) as f64, 0.);
        for p in &mut positions {
            *p -= center;
        }
    }
    boxed(n, positions)
}

// XmlDeserializingModelFactory::DeserializeSphere and SphereModel::SetSphereCoord
fn sphere(n: &Node, width: usize, height: usize, points: &mut [DVec3]) -> Result<(), Error> {
    let start = number(n, "StartLatitude", -86.)?;
    let end = number(n, "EndLatitude", 86.)?;
    let omitted = (360. - number(n, "Degrees", 360.)?).to_radians();
    let offset = PI / 2. + 0.003 - omitted / 2.;
    let step = (-TAU + omitted - omitted / width as f64) / width as f64;
    let radius = width.max(height) as f64 / 3.6;
    let (r, h) = if count(n, "versionNumber", 0)? < 8 {
        (height as f64 / 6.48, height as f64 / 3.6)
    } else {
        (radius, radius)
    };
    for p in points {
        let longitude = offset + step * p.x;
        let latitude = (start - 90. + (end - start) * share(p.y, height)).to_radians();
        *p = DVec3::new(
            r * latitude.sin() * longitude.cos(),
            h * latitude.cos(),
            r * latitude.sin() * longitude.sin(),
        );
    }
    Ok(())
}
fn share(y: f64, height: usize) -> f64 {
    if height > 1 {
        y / (height - 1) as f64
    } else {
        0.5
    }
}

// TreeModel::SetTreeCoord allocates lights to ten bands of equal height
// in proportion to the helix length in each band.
fn spiral(height: usize, bottom: f64, top: f64, turns: f64) -> Result<Vec<(f64, f64)>, Error> {
    if turns == 0. {
        return Ok((0..height).map(|y| (y as f64, 0.)).collect());
    }
    let dr = (bottom - top) / 10.;
    let dy = height as f64 / 10.;
    let lengths: [f64; 10] = std::array::from_fn(|i| {
        ((TAU * (bottom - dr * i as f64) - dr / 2.) * turns / 10.).hypot(dy)
    });
    let total = lengths.iter().sum::<f64>();
    let mut result = vec![(0., 0.)];
    let mut y = 0f32;
    let mut angle = 0f32;
    for (band, len) in lengths.into_iter().enumerate() {
        if result.len() == height {
            break;
        }
        let remaining = height - result.len();
        let count = if band == 9 {
            remaining
        } else {
            (len / total * height as f64).round() as usize
        };
        if count == 0 {
            return Err(Error("too few lights in tree spiral".into()));
        }
        for _ in 0..count.min(remaining) {
            y += (dy / count as f64) as f32;
            angle += (turns * TAU / 10. / count as f64) as f32;
            result.push((y as f64, angle as f64));
        }
    }
    Ok(result)
}

fn tree(n: &Node, width: usize, height: usize, points: &mut [DVec3]) -> Result<(), Error> {
    let kind = n
        .attr("DisplayAs")
        .unwrap()
        .strip_prefix("Tree")
        .unwrap()
        .trim();
    let kind = if !kind.is_empty() {
        kind
    } else {
        match n.attr("TreeType").unwrap_or("0") {
            "1" => "Flat",
            "2" => "Ribbon",
            "0" => "",
            _ => return Err(Error("unknown tree type".into())),
        }
    };
    if matches!(kind, "Flat" | "Ribbon") {
        let h = height as f64 * 2.;
        for p in points {
            let x = p.x + 0.5 - width as f64 / 2.;
            let y = share(p.y, height);
            let base = x * if kind == "Ribbon" { 5. } else { 4. };
            let gap = 0.9 * x - base;
            let rise = if kind == "Ribbon" {
                h * h / h.hypot(gap)
            } else {
                h
            };
            *p = DVec3::new(base + y * gap, rise * y - h / 2., 0.);
        }
        return Ok(());
    }
    let degrees = if kind.is_empty() {
        number(n, "TreeDegrees", 360.)?
    } else {
        kind.parse::<u16>()
            .map_err(|_| Error("unknown tree type".into()))? as f64
    };
    let rotation = number(n, "TreeRotation", 3.)?.to_radians();
    let step = degrees.to_radians()
        / if degrees < 350. && width > 1 {
            (width - 1) as f64
        } else {
            width as f64
        };
    let h = height as f64 * 3.;
    let mut radius = h / 3.6;
    let ratio = number(n, "TreeBottomTopRatio", 6.)?;
    let mut top = if ratio == 0. {
        radius
    } else {
        radius / ratio.abs()
    };
    if ratio < 0. {
        std::mem::swap(&mut radius, &mut top);
    }
    let levels = spiral(height, radius, top, number(n, "TreeSpiralRotations", 0.)?)?;
    for p in points {
        let (y, turn) = levels[p.y as usize];
        let angle = rotation - degrees.to_radians() / 2. + p.x * step + turn;
        let y = share(y, height);
        let r = radius + (top - radius) * y;
        *p = DVec3::new(r * angle.sin(), h * (y - 0.5), r * angle.cos());
    }
    Ok(())
}
