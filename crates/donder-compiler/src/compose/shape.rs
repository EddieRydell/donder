//! External sampling data. Give the first point and the first segment
//! names in the invocation's argument list. The resource rules determine
//! whether they suffice to replace a query, and for which positions.
use donder_language::{
    sampling::{CurveTables, sample_gradient},
    values::Value,
};

pub(crate) fn coefficients(value: &Value) -> Vec<Value> {
    let mut values = Vec::new();
    match value {
        Value::Curve(c) => {
            let tables = CurveTables::new(&c.points);
            let a = tables.points[0];
            values.push(Value::Float(a.value));
            if let Some(b) = tables.points.get(1) {
                let slope = tables.slopes[1];
                let crossing = tables.crossings[0];
                for x in [
                    a.position,
                    b.position,
                    a.value - a.position * slope,
                    slope,
                    crossing.position_bias,
                    crossing.position_scale,
                    crossing.min_value,
                    crossing.max_value,
                ] {
                    values.push(Value::Float(x));
                }
            }
        }
        Value::Gradient(g) => {
            let a = g.stops.first().map_or(0.0, |s| s.position);
            values.push(Value::Color(sample_gradient(g, a)));
            if let Some(b) = g.stops.get(1) {
                values.push(Value::Color(sample_gradient(g, b.position)));
                values.push(Value::Float(a));
                values.push(Value::Float((b.position - a).recip()));
            }
        }
        _ => unreachable!("sample table"),
    }
    values
}
