//! IciclesModel::InitModel and CandyCaneModel::SetCaneCoord.
use super::{DQuat, DVec3, Error, Node, along, alternate, flag, number, product, right};
use std::f64::consts::PI;

pub(super) fn points(
    n: &Node,
    kind: &str,
    a: usize,
    b: usize,
    c: usize,
) -> Result<Vec<DVec3>, Error> {
    let mut result = Vec::new();
    if kind == "Icicles" {
        let drops = n
            .attr("DropPattern")
            .unwrap_or("3,4,5,4")
            .split(',')
            .map(|v| {
                v.trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|&x| x <= 1_000_000)
                    .ok_or_else(|| Error("invalid drop length".into()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if drops.iter().all(|&n| n == 0) {
            return Err(Error("all drops empty".into()));
        }
        let mut x = 0usize;
        let height = number(n, "Height", -0.5)?;
        for _ in 0..a {
            let mut left = b;
            for &size in drops.iter().cycle() {
                if x >= 1_000_000 {
                    return Err(Error("more than one million drops".into()));
                }
                for j in 0..size.min(left) {
                    let y = if flag(n, "AlternateNodes") {
                        alternate(j, size)
                    } else {
                        j
                    };
                    result.push(DVec3::new(x as f64, y as f64 * height, 0.));
                }
                x += 1;
                left = left.saturating_sub(size);
                if left == 0 {
                    break;
                }
            }
        }
        let width = (x - 1).max(1) as f64;
        if x == 1 {
            for p in &mut result {
                p.x = 0.5;
            }
        } else if right(n) {
            for p in &mut result {
                p.x = width - p.x;
            }
        }
        return along(n, width, result);
    }
    product(product(a, b)?, c)?;
    let height = number(n, "Height", 1.)?;
    let ratio = number(n, "CandyCaneHeight", 1.)?;
    let rotation =
        DQuat::from_rotation_z(number(n, "CandyCaneSkew", number(n, "Angle", 0.)?)?.to_radians());
    let span = b as f64 * c as f64 / 3.;
    let stem = (b * 2 / 3) * c;
    let sticks = flag(n, "CandyCaneSticks");
    let reverse = flag(n, "CandyCaneReverse");
    let radius = span * height / 2.;
    for i in 0..a {
        let offset = if right(n) { a - i - 1 } else { i };
        let x = offset as f64 * (span + 2.)
            + if sticks {
                span / 2.
            } else if reverse {
                span
            } else {
                0.
            };
        for node in 0..b {
            let node = if flag(n, "AlternateNodes") {
                alternate(node, b)
            } else {
                node
            };
            let mut p = DVec3::ZERO;
            for lamp in node * c..(node + 1) * c {
                let (dx, y) = if lamp < stem || sticks {
                    (0., lamp as f64 * height)
                } else {
                    let angle = PI * (1. - (lamp - stem + 1) as f64 / (b * c - stem) as f64);
                    let shift = radius * (1. + angle.cos());
                    (
                        if reverse { -shift } else { shift },
                        (stem as f64 - 1.) * height + radius * angle.sin(),
                    )
                };
                p += DVec3::X * x + rotation * DVec3::new(dx, y * ratio, 0.);
            }
            result.push(p / c as f64);
        }
    }
    along(n, a as f64 * (span + 2.) - 2., result)
}
