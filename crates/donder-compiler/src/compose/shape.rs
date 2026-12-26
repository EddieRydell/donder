//! External sampling data. Give the first point and the first segment
//! names in the invocation's argument list. The resource rules determine
//! whether they suffice to replace a query, and for which positions.
use donder_language::{
    sampling::{
        CrossingSegment, curve_crossings, curve_slopes, encode_gradient_stops,
        sample_gradient_stops,
    },
    values::{Color, Value},
};

pub(crate) fn push_coefficients(value: &Value, mut emit: impl FnMut(Value)) {
    match value {
        Value::Curve(c) => match c.points.as_slice() {
            [] => emit(Value::Float(f32::NAN)),
            [a] => emit(Value::Float(a.value)),
            [a, b, ..] => {
                let pair = [*a, *b];
                let mut slopes = [0.0f32; 2];
                curve_slopes(&pair, &mut slopes);
                let mut crossings = [CrossingSegment::default(); 2];
                let _ = curve_crossings(&pair, &mut crossings);
                let slope = slopes[1];
                let crossing = crossings[0];
                for x in [
                    a.value,
                    a.position,
                    b.position,
                    a.value - a.position * slope,
                    slope,
                    crossing.position_bias,
                    crossing.position_scale,
                    crossing.min_value,
                    crossing.max_value,
                ] {
                    emit(Value::Float(x));
                }
            }
        },
        Value::Gradient(g) => {
            if g.stops.is_empty() {
                emit(Value::Color(Color::BLACK));
                return;
            }
            let encoded = encode_gradient_stops(g.space, &g.stops);
            let a = g.stops[0].position;
            emit(Value::Color(sample_gradient_stops(g.space, &encoded, a)));
            if let Some(b) = g.stops.get(1) {
                emit(Value::Color(sample_gradient_stops(
                    g.space, &encoded, b.position,
                )));
                emit(Value::Float(a));
                emit(Value::Float((b.position - a).recip()));
            }
        }
        _ => unreachable!("sample table"),
    }
}
