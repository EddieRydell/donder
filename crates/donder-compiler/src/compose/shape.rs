//! External resource tables. Endpoints, slopes and crossings are input
//! data. The resource rules decide which expressions can use them.
use donder_language::{
    ir::{Domain, Param},
    sampling::{CurveTables, sample_gradient},
    values::{GradientSpace, Type, Value},
};
use egglog::prelude::*;

#[derive(Default, PartialEq)]
pub(super) struct Shapes {
    coefficients: Vec<i64>,
    empty_curves: Vec<i64>,
    curves: Vec<(i64, bool, i64)>,
    segments: Vec<(i64, [i64; 4], [i64; 4])>,
    gradients: Vec<(i64, bool, i64)>,
    stops: Vec<(i64, bool, i64, i64, i64)>,
}
impl Shapes {
    pub(super) fn add(
        &mut self,
        slot: u32,
        source: &Value,
        params: &mut Vec<Param>,
        values: &mut Vec<Value>,
    ) {
        let mut append = |v: Value| {
            let (ty, range) = match v {
                Value::Float(x) => {
                    self.coefficients.push(params.len() as i64);
                    let y = f64::from(x);
                    (Type::Float, matches!(x, -1.0 | 0.0 | 1.0).then_some((y, y)))
                }
                Value::Color(_) => (Type::Color, None),
                _ => unreachable!("resource coefficient"),
            };
            let i = params.len() as i64;
            params.push(Param {
                ty,
                domain: Domain::PARAM,
                range,
            });
            values.push(v);
            i
        };
        let slot = i64::from(slot);
        match source {
            Value::Curve(c) if c.points.is_empty() => self.empty_curves.push(slot),
            Value::Curve(c) => {
                let tables = CurveTables::new(&c.points);
                let points = &tables.points;
                let first = points[0];
                self.curves.push((
                    slot,
                    points.iter().all(|p| p.value == first.value),
                    append(Value::Float(first.value)),
                ));
                if points.len() == 2 && first.position < points[1].position {
                    let slope = tables.slopes[1];
                    let crossing = tables.crossings[0];
                    let mut k = |x| append(Value::Float(x));
                    self.segments.push((
                        slot,
                        [
                            first.position,
                            points[1].position,
                            first.value - first.position * slope,
                            slope,
                        ]
                        .map(&mut k),
                        [
                            crossing.position_bias,
                            crossing.position_scale,
                            crossing.min_value,
                            crossing.max_value,
                        ]
                        .map(k),
                    ));
                }
            }
            Value::Gradient(g) => {
                let stops = &g.stops;
                let first = stops.first().map_or(0.0, |p| p.position);
                let flat = stops.windows(2).all(|p| p[0].color == p[1].color);
                let sample = |p| Value::Color(sample_gradient(g, p));
                self.gradients.push((slot, flat, append(sample(first))));
                if stops.len() == 2 && first < stops[1].position {
                    let end = stops[1].position;
                    self.stops.push((
                        slot,
                        g.space == GradientSpace::LinearRgb,
                        append(sample(end)),
                        append(Value::Float(first)),
                        append(Value::Float((end - first).recip())),
                    ));
                }
            }
            _ => unreachable!("curve or gradient resource"),
        }
    }
    pub(super) fn insert(&self, db: &mut FullState<'_, '_>, e: i64) -> Result<(), egglog::Error> {
        for &k in &self.coefficients {
            db.add("Coefficient", (e, k))?;
        }
        for &i in &self.empty_curves {
            db.add("EmptyCurve", (e, i))?;
        }
        for &(i, flat, a) in &self.curves {
            db.add("CurveData", (e, i, flat, a))?;
        }
        for &(i, [a, b, c, d], [h, k, l, m]) in &self.segments {
            db.add("Segment", (e, i, a, b, c, d))?;
            db.add("Crossing", (e, i, h, k, l, m))?;
        }
        for &(i, flat, a) in &self.gradients {
            db.add("GradientData", (e, i, flat, a))?;
        }
        for &(i, linear, b, l, k) in &self.stops {
            db.add("Stops", (e, i, linear, b, l, k))?;
        }
        Ok(())
    }
}
