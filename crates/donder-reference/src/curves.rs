use crate::{Interpreter, Query};
use donder_ir::{DrivenCurve, Driver, Observation, Resource, Space, Window};
use donder_values::{Color, Number, Tick};
type Curve = [(Number, Number)];

fn blend(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn interval<T>(p: &[(Number, T)], x: f32) -> Option<(usize, usize, f32)> {
    if x.is_nan() {
        return None;
    }
    let first = p.first()?.0.get()?;
    if x < first {
        return Some((0, 0, 0.));
    }
    let j = p.partition_point(|v| v.0.get().unwrap() <= x);
    if j == p.len() {
        return Some((j - 1, j - 1, 0.));
    }
    let a = p[j - 1].0.get()?;
    let b = p[j].0.get()?;
    if x == a {
        return Some((j - 1, j - 1, 0.));
    }
    Some((j - 1, j, (x - a) / (b - a)))
}
pub(super) fn sample(p: &Curve, x: f32) -> f32 {
    let Some((a, b, t)) = interval(p, x) else {
        return f32::NAN;
    };
    blend(p[a].1.get().unwrap(), p[b].1.get().unwrap(), t)
}

// Integrate directly over the actual overlap. This keeps short intervals
// accurate even at a late clip origin.
pub(super) fn area(p: &Curve, from: f32, to: f32) -> f32 {
    if p.is_empty() || from.is_nan() || to.is_nan() {
        return f32::NAN;
    }
    if from > to {
        return -area(p, to, from);
    }
    let mut x = from;
    let mut y = sample(p, x);
    let mut sum = 0.;
    for &(u, v) in p {
        let (u, v) = (u.get().unwrap(), v.get().unwrap());
        if u <= from {
            continue;
        }
        if u > to {
            break;
        }
        sum += (u - x) * (0.5 * y + 0.5 * v);
        // At an exact endpoint the left limit sets the incoming area.
        if u == to {
            return sum;
        }
        x = u;
        y = v;
    }
    sum + (to - x) * (0.5 * y + 0.5 * sample(p, to))
}
fn crossing(p: &Curve, y: f32, offset: f32, before: Option<f32>) -> f32 {
    let limit = before.map_or(1., |t| offset + t);
    if limit.is_nan() || limit < 0. || y.is_nan() {
        return f32::NAN;
    }
    let mut result = f32::NAN;
    if (before.is_some() || offset <= 0.) && sample(p, 0.) == y {
        if before.is_none() {
            return 0. - offset;
        }
        result = 0.;
    }
    for pair in p.windows(2) {
        let [(a, u), (b, v)] =
            [pair[0], pair[1]].map(|(x, y)| (x.get().unwrap(), y.get().unwrap()));
        // Departure from a flat hit is not another crossing.
        if (u < y && y <= v) || (v <= y && y < u) {
            let x = if a == b || y == v {
                b
            } else {
                blend(a, b, (y - u) / (v - u))
            };
            if x > limit {
                break;
            }
            if before.is_none() && x < offset {
                continue;
            }
            result = x;
            if before.is_none() {
                break;
            }
        }
    }
    result - offset
}

pub(super) fn gradient(p: &[(Number, Color)], space: Space, x: f32) -> Color {
    if p.is_empty() {
        return Color::BLACK;
    }
    if x.is_nan() {
        return Color([Number::MISSING; 3]);
    }
    let Some((i, j, t)) = interval(p, x) else {
        return Color::BLACK;
    };
    if i == j {
        return p[i].1;
    }
    let mix = |a: [f32; 3], b: [f32; 3]| std::array::from_fn(|k| blend(a[k], b[k], t));
    let a = p[i].1;
    let b = p[j].1;
    match space {
        Space::LinearRgb => Color(
            mix(a.0.map(|v| v.get().unwrap()), b.0.map(|v| v.get().unwrap())).map(Number::new),
        ),
        Space::Oklab => Color::from_lms(mix(a.to_lms(), b.to_lms())),
        Space::Hsv => {
            let hsv = |index: usize| {
                let [h, s, v] = p[index].1.components().map(|n| n.get().unwrap());
                if s > 0. {
                    return [h, s, v];
                }
                let at = p[index].0.get().unwrap();
                let nearest = p
                    .iter()
                    .filter_map(|(pos, c)| {
                        let [h, s, _] = c.components().map(|n| n.get().unwrap());
                        (s > 0.).then(|| ((pos.get().unwrap() - at).abs(), h, s))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                if let Some((_, h, s)) = nearest {
                    [h, if v == 0. { s } else { 0. }, v]
                } else {
                    [h, s, v]
                }
            };
            let a = hsv(i);
            let mut b = hsv(j);
            if b[0] - a[0] > 0.5 {
                b[0] -= 1.
            }
            if a[0] - b[0] > 0.5 {
                b[0] += 1.
            }
            let [h, s, v] = mix(a, b).map(Number::new);
            Color::hsv(h, s, v)
        }
    }
}

fn position(window: &Window, t: Tick) -> f32 {
    (t.0.saturating_sub(window.start.0) as f32 / window.duration.0 as f32).min(1.)
}
fn mapped(window: &Window, t: Tick) -> f32 {
    blend(
        window.low.get().unwrap(),
        window.high.get().unwrap(),
        sample(&window.points, position(window, t)),
    )
}
fn timeline(w: &[Window], from: Tick, to: Tick) -> f32 {
    let mut sum = 0.;
    let mut x = from;
    let mut y = mapped(&w[0], Tick(0));
    for v in w {
        let end = v.start.checked_add(v.duration).unwrap();
        if x < v.start {
            let next = v.start.min(to);
            sum += Tick(next.0 - x.0).seconds() * y;
            x = next;
            if x == to {
                return sum;
            }
        }
        if x < end {
            let next = to.min(end);
            let low = v.low.get().unwrap();
            let delta = v.high.get().unwrap() - low;
            sum += low * Tick(next.0 - x.0).seconds()
                + delta * v.duration.seconds() * area(&v.points, position(v, x), position(v, next));
            x = next;
            if x == to {
                return sum;
            }
        }
        y = mapped(v, end);
    }
    sum + Tick(to.0 - x.0).seconds() * y
}
impl Interpreter<'_> {
    pub(super) fn curve(
        &self,
        resource: &Resource,
        q: Query,
        op: Observation,
        x: f32,
        before: Option<f32>,
    ) -> f32 {
        let point;
        let (points, offset): (&Curve, f32) = match resource {
            Resource::Curve(p) => (p, 0.),
            Resource::DrivenCurve(DrivenCurve::Timeline {
                start,
                duration,
                points,
            }) => (points, self.time.seconds_since(*start) / duration.seconds()),
            Resource::DrivenCurve(source) => {
                let level = match source {
                    DrivenCurve::Axis(c) => self.live.axes.get(c).copied().unwrap_or(0.),
                    DrivenCurve::Played {
                        pitch_class,
                        low,
                        high,
                    } => {
                        let input = if *pitch_class {
                            q.pitch_class()
                        } else {
                            q.velocity
                        };
                        blend(low.get().unwrap(), high.get().unwrap(), input)
                    }
                    DrivenCurve::Timeline { .. } => unreachable!(),
                };
                if !level.is_finite() {
                    return f32::NAN;
                }
                point = [(Number::ZERO, Number::new(level))];
                (&point, 0.)
            }
            _ => unreachable!("checked curve resource"),
        };
        match op {
            Observation::CurveAt => sample(points, offset + x),
            Observation::CurveIntegral => area(points, offset, offset + x),
            Observation::CurveFirstCrossing | Observation::CurveLastCrossing => {
                crossing(points, x, offset, before)
            }
            _ => unreachable!("curve observation"),
        }
    }

    pub(super) fn parameter(&self, d: &Driver, q: Query, integral: bool) -> f32 {
        let origin = Tick(self.time.0 - q.age.0);
        let elapsed = q.age.seconds();
        match d {
            Driver::Fixed(n) => n.get().unwrap() * if integral { elapsed } else { 1. },
            Driver::Axis(c) => {
                if integral {
                    self.live.integral(*c, origin, self.time)
                } else {
                    self.live.axes.get(c).copied().unwrap_or(0.)
                }
            }
            Driver::Local(p) => {
                let x = q.age.0 as f32 / q.duration.0 as f32;
                if integral {
                    area(p, 0., x) * q.duration.seconds()
                } else {
                    sample(p, x)
                }
            }
            Driver::Timeline(w) => {
                if integral {
                    timeline(w, origin, self.time)
                } else {
                    let i = w.partition_point(|v| v.start <= self.time);
                    mapped(&w[i.saturating_sub(1)], self.time)
                }
            }
        }
    }
}
