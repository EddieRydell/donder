//! External sampling data. Give the first point and the first segment
//! names in the invocation's argument list. The resource rules determine
//! whether they suffice to replace a query, and for which positions.
use donder_language::{
    sampling::{
        CURVE_TENSION_STEEPNESS, CurveSegment, SEGMENT_EXP_NEG, SEGMENT_EXP_POS, SEGMENT_LINEAR,
        SEGMENT_STEP_END, SEGMENT_STEP_START, encode_gradient_stops, sample_gradient_stops,
    },
    values::{Color, Curve, Value},
};

/// Minimum `|k|` for inline 2-point exponential lowering (`|tension| >= ~0.003`).
const EXP_INLINE_MIN_K: f32 = 0.05;
/// Maximum `|k|` for inline 2-point exponential crossing lowering (`|tension| <= 0.75`),
/// keeping `(x - B) / A >= e^{-12} ≈ 6e-6` safely above `f32` precision floor.
const EXP_CROSSING_MAX_K: f32 = 12.0;

/// Classified 2-point ordered non-flat curve coefficients for inline lowering.
pub(crate) enum TwoPointCurve {
    Linear {
        /// `[pa, pb, base, slope]`
        sample: [f32; 4],
        /// `[pa, pb, ya, yb, half_slope, area0]`
        integral: [f32; 6],
        /// `[bias, scale, lo, hi]`
        crossing: [f32; 4],
    },
    Step {
        jump_at_start: bool,
        /// `[thresh, y0, y1, dy]`
        step: [f32; 4],
        /// `[pa, pb, y0, y1, lo, hi]`
        crossing: [f32; 6],
    },
    Exp {
        /// `[xref, rate, lo_exp, scale, base]`
        sample: [f32; 5],
        /// `[pa, pb, ya, yb, inv_rate, area0]`
        integral: [f32; 6],
        /// `[pa, pb, xref, inv_rate, inv_scale, shift, lo, hi]` (only when `|k| <= EXP_CROSSING_MAX_K`)
        crossing: Option<[f32; 8]>,
    },
}

pub(crate) fn classify_two_point_curve(curve: &Curve) -> Option<TwoPointCurve> {
    let [a, b] = curve.points.as_slice() else {
        return None;
    };
    let dx = b.position - a.position;
    let dy = b.value - a.value;
    if dx <= 0.0 || !dx.is_finite() || dy == 0.0 {
        return None;
    }
    let tension = curve.segment_tension(0);
    let seg = CurveSegment::new(*a, *b, tension);
    let lo = a.value.min(b.value);
    let hi = a.value.max(b.value);
    match seg.kind {
        SEGMENT_LINEAR => {
            let slope = seg.rate;
            let inv_slope = seg.scale;
            let area0 = -a.position * a.value;
            Some(TwoPointCurve::Linear {
                sample: [a.position, b.position, a.value - a.position * slope, slope],
                integral: [a.position, b.position, a.value, b.value, 0.5 * slope, area0],
                crossing: [a.position - a.value * inv_slope, inv_slope, lo, hi],
            })
        }
        SEGMENT_STEP_START | SEGMENT_STEP_END => {
            let jump_at_start = seg.kind == SEGMENT_STEP_START;
            let thresh = if jump_at_start {
                a.position
            } else {
                b.position
            };
            Some(TwoPointCurve::Step {
                jump_at_start,
                step: [thresh, a.value, b.value, dy],
                crossing: [a.position, b.position, a.value, b.value, lo, hi],
            })
        }
        SEGMENT_EXP_NEG | SEGMENT_EXP_POS => {
            let abs_k = tension.abs() * CURVE_TENSION_STEEPNESS;
            if abs_k < EXP_INLINE_MIN_K {
                return None;
            }
            let (xref, yref) = if seg.kind == SEGMENT_EXP_NEG {
                (a.position, a.value)
            } else {
                (b.position, b.value)
            };
            let base = yref - seg.scale;
            let area0 = -a.position * a.value;
            let crossing = (abs_k <= EXP_CROSSING_MAX_K).then(|| {
                let inv_scale = 1.0 / seg.scale;
                let shift = 1.0 - yref * inv_scale;
                [
                    a.position,
                    b.position,
                    xref,
                    seg.inv_rate,
                    inv_scale,
                    shift,
                    lo,
                    hi,
                ]
            });
            Some(TwoPointCurve::Exp {
                sample: [xref, seg.rate, -abs_k, seg.scale, base],
                integral: [
                    a.position,
                    b.position,
                    a.value,
                    b.value,
                    seg.inv_rate,
                    area0,
                ],
                crossing,
            })
        }
        _ => None,
    }
}

pub(crate) fn push_coefficients(value: &Value, mut emit: impl FnMut(Value)) {
    match value {
        Value::Curve(c) => match c.points.as_slice() {
            [] => emit(Value::Float(f32::NAN)),
            [a, ..] => emit(Value::Float(a.value)),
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
