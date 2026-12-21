//! Compress only runs verified against all original positions. Splitting a
//! run never changes the order (and therefore never changes a channel).
use crate::Error;
use donder_model::data::{Distance, Geometry, Name, Shape, Transform};
use glam::{DMat3, DVec3, EulerRot};
use std::f64::consts::TAU;

fn at(p: DVec3) -> Transform {
    let [x, y, z] = p.to_array().map(|v| Distance((v * 1e6).round() as i64));
    Transform {
        position: (x, y, z),
        rotation: (0., 0., 0.),
        scale: (1., 1., 1.),
    }
}

pub(super) fn shapes(points: &[DVec3], scale: f64) -> Result<(Transform, Vec<Shape>), Error> {
    let origin = points[0] * scale;
    let points = points
        .iter()
        .map(|&p| p * scale - origin)
        .collect::<Vec<_>>();
    if points
        .iter()
        .chain([&origin])
        .any(|p| !p.is_finite() || p.abs().max_element() > 1e9)
    {
        return Err(Error("Invalid or out-of-range model coordinate".into()));
    }
    let mut shapes = Vec::new();
    let mut rest = points.as_slice();
    let diameter = Distance(43_000);
    while !rest.is_empty() {
        let (transform, geometry, count) =
            line(rest)
                .or_else(|| arc(rest))
                .unwrap_or((at(rest[0]), Geometry::Pixel, 1));
        shapes.push(Shape {
            name: Name(format!("part_{}", shapes.len() + 1)),
            diameter,
            reverse: false,
            transform,
            geometry,
        });
        rest = &rest[count..];
    }
    Ok((at(origin), shapes))
}

fn line(p: &[DVec3]) -> Option<(Transform, Geometry, usize)> {
    let v = *p.get(1)? - p[0];
    if v.length() < 1e-7 {
        return None;
    }
    let count = p
        .iter()
        .enumerate()
        .take_while(|&(i, &a)| a.distance(p[0] + i as f64 * v) < 1e-6)
        .count();
    if count < 3 {
        return None;
    }
    let mut transform = at(p[0]);
    transform.rotation = (
        0.,
        (-v.z).atan2(v.x.hypot(v.y)).to_degrees() as f32,
        v.y.atan2(v.x).to_degrees() as f32,
    );
    Some((
        transform,
        Geometry::Line {
            length: p[0].distance(p[count - 1]) as f32,
            count: count as i64,
        },
        count,
    ))
}

// Second differences of a uniformly sampled ellipse obey
// q[i-1] + q[i+1] = 2 cos(step) q[i]. Orthogonalize the resulting axes
// by shifting the start phase before extracting the Euler rotation.
fn arc(p: &[DVec3]) -> Option<(Transform, Geometry, usize)> {
    if p.len() < 5 {
        return None;
    }
    let q = |i: usize| p[i] + p[i + 2] - 2. * p[i + 1];
    let cos = (q(0) + q(2)).dot(q(1)) / (2. * q(1).length_squared());
    if !(-1.0..1.).contains(&cos) {
        return None;
    }
    let step = cos.acos();
    let center = p[1] + q(0) / (2. * (1. - cos));
    let a = p[0] - center;
    let b = (p[1] - center - a * cos) / step.sin();
    let phase = 0.5 * (2. * a.dot(b)).atan2(a.length_squared() - b.length_squared());
    let (sin, cos) = phase.sin_cos();
    let (u, v) = (cos * a + sin * b, cos * b - sin * a);
    let (x, y) = (u.try_normalize()?, v.try_normalize()?);
    if x.dot(y).abs() > 1e-8 || center.abs().max_element() > 1e9 {
        return None;
    }
    let count = p
        .iter()
        .enumerate()
        .take_while(|&(i, &point)| {
            let angle = i as f64 * step;
            let (s, c) = (angle - phase).sin_cos();
            angle <= TAU + 1e-7 && point.distance(center + c * u + s * v) < 1e-6
        })
        .count();
    if count < 5 {
        return None;
    }
    let closed = (count as f64 * step - TAU).abs() < 1e-7;
    let sweep_degrees = if closed {
        360.
    } else {
        ((count - 1) as f64 * step).to_degrees().min(360.) as f32
    };
    let (rz, ry, rx) = DMat3::from_cols(x, y, x.cross(y)).to_euler(EulerRot::ZYX);
    let mut transform = at(center);
    transform.rotation = (
        rx.to_degrees() as f32,
        ry.to_degrees() as f32,
        rz.to_degrees() as f32,
    );
    transform.scale.1 = (v.length() / u.length()) as f32;
    Some((
        transform,
        Geometry::Arc {
            radius: u.length() as f32,
            start_degrees: -phase.to_degrees() as f32,
            sweep_degrees,
            count: count as i64,
            closed,
        },
        count,
    ))
}
