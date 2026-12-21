//! WreathModel::InitWreath, CircleModel::SetCircleCoord,
//! StarModel::InitModel and SpinnerModel::SetSpinnerCoord.
use super::{DVec3, Error, Node, TAU, alternate, boxed, flag, number, product, right};

fn polar(angle: f64) -> DVec3 {
    DVec3::new(angle.sin(), angle.cos(), 0.)
}

pub(super) fn points(
    n: &Node,
    kind: &str,
    total: usize,
    b: usize,
    c: usize,
) -> Result<Vec<DVec3>, Error> {
    let bottom = n.attr("StartSide") != Some("T");
    let direction = if right(n) { -1. } else { 1. };
    let mut points = Vec::new();
    if kind == "Wreath" {
        let start = if bottom { TAU / 2. } else { 0. };
        let step = TAU / total as f64 * direction * if bottom { 1. } else { -1. };
        for i in 0..total {
            let p = polar(start + step * i as f64) * (total / 2) as f64;
            points.push((p + DVec3::splat(0.5)).floor());
        }
    } else if kind == "Spinner" {
        let arms = product(total, c)? / b;
        let start = (270. + number(n, "StartAngle", 0.)?).to_radians();
        let arc = number(n, "Arc", 360.)?.to_radians();
        let step = arc
            / if arc < TAU && arms > 1 {
                (arms - 1) as f64
            } else {
                arms as f64
            };
        let hollow = number(n, "Hollow", 20.)? * b as f64 / 50.;
        for arm in 0..arms {
            let angle = start + direction * step * arm as f64;
            let ray = DVec3::new(angle.cos(), angle.sin(), 0.);
            for i in 0..b {
                let at = if flag(n, "Alternate") {
                    alternate(i, b)
                } else if bottom ^ (flag(n, "ZigZag") && arm % 2 == 1) {
                    b - i - 1
                } else {
                    i
                };
                points.push(ray * (0.5 + at as f64 + hollow));
            }
        }
    } else {
        let mut layers = n
            .attr("LayerSizes")
            .or_else(|| {
                n.attr(if kind == "Star" {
                    "starSizes"
                } else {
                    "circleSizes"
                })
            })
            .unwrap_or("")
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n > 0 && n <= 1_000_000)
                    .ok_or_else(|| Error("invalid layer size".into()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if layers.len() <= 1 {
            layers = vec![total];
        }
        if layers.len() > 1_000_000 || layers.iter().sum::<usize>() < total {
            return Err(Error("too few lights in layers".into()));
        }
        let len = layers.len();
        if kind == "Circle" {
            let outer = *layers.iter().max().unwrap() as f64 / 2.;
            let inner = outer * c as f64 / 100.;
            for (i, size) in layers.into_iter().enumerate() {
                let ratio = if len == 1 {
                    0.
                } else if flag(n, "InsideOut") {
                    1. - i as f64 / (len - 1) as f64
                } else {
                    i as f64 / (len - 1) as f64
                };
                let radius = outer + (inner - outer) * ratio;
                let size = size.min(total - points.len());
                for j in 0..size {
                    let angle =
                        direction * TAU * (j as f64 / size as f64 - if bottom { 0.5 } else { 0. });
                    points.push(polar(angle) * radius);
                }
            }
        } else {
            if layers.iter().any(|&l| l > total) {
                return Err(Error("star layer exceeds available lights".into()));
            }
            let tips = c.max(2);
            let ratio = number(n, "StarRatio", 2.618034)?.max(1.);
            let location = n.attr("StarStartLocation").unwrap_or("Bottom Ctr-CW");
            let inner = location.contains("Bottom Ctr");
            let inside = location.contains("Inside");
            let outer = layers
                .iter()
                .enumerate()
                .map(|(i, &n)| 1 + n * (2 * len - i - 1) / len)
                .max()
                .unwrap() as f64
                / 2.;
            let delta = if len > 1 {
                outer * (1. - number(n, "starCenterPercent", 100. / len as f64)? / 100.)
                    / (len - 1) as f64
            } else {
                0.
            };
            let angle = TAU / (2 * tips) as f64;
            let start = if location.contains("Top") {
                0.
            } else if inner || tips.is_multiple_of(2) {
                TAU / 2.
            } else if location.contains("Left") {
                TAU / 2. + angle
            } else {
                TAU / 2. - angle
            };
            let step = if location.contains("-CCW") {
                -angle
            } else {
                angle
            };
            if !inside {
                layers.reverse();
            }
            for (i, size) in layers.into_iter().enumerate() {
                let radius = outer
                    - delta
                        * if inside {
                            (len - 1 - i) as f64
                        } else {
                            i as f64
                        };
                let vertex = |j: usize| {
                    polar(start + step * j as f64)
                        * if (j % 2 == 1) ^ inner {
                            radius / ratio
                        } else {
                            radius
                        }
                };
                for k in 0..size.min(total - points.len()) {
                    let where_ = k as f64 * (2 * tips) as f64 / size as f64;
                    points.push(
                        vertex(where_ as usize).lerp(vertex(where_ as usize + 1), where_.fract()),
                    );
                }
            }
        }
    }
    boxed(n, points)
}
