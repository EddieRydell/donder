//! Culling. An iteration of a reduction whose filter no pixel of the strip
//! can pass contributes nothing, so the strip skips its per-pixel work. The
//! filter becomes `may && filter`, where `may`, one value per strip and
//! iteration, bounds the filter over the strip: the least and greatest of each
//! pixel input over the strip's pixels, carried through the filter's
//! arithmetic with the iteration's own values. Scheduling branches on it as on
//! any uniform condition. Bounds are rounded as the pixels' values are, so
//! they hold exactly; a missing bound never rules a strip out.
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::Graph;
use donder_language::ir::{Binary, Context, Node, Op, Reducer, Ternary, TooManyLoops, Unary};
use donder_language::{values::Type, values::Value};
use std::f32::consts::PI;

/// `graph` with each reduction's per-pixel filter culled by strip.
pub(crate) fn cull(graph: &Graph, root: Node) -> Result<Option<(Graph, Node)>, TooManyLoops> {
    let filtered = graph.nodes().any(|node| {
        let Op::Reduce(id) = *graph.op(node) else {
            return false;
        };
        let data = graph.loop_(id);
        data.filter.is_some_and(|n| graph.domain(n).per_pixel())
            || super::premises::mask(graph, data.reducer, data.body).is_some()
            || (data.reducer == Reducer::Sum && support(graph, data.body).is_some())
    });
    if !filtered {
        return Ok(None);
    }
    let mut target = crate::optimize::normalize::graph(graph.params().to_vec(), graph.inputs());
    let root = Rebuild::new(graph).node(&mut target, root, &mut Cull)?;
    Ok(Some((target, root)))
}

/// A sufficient condition for a finite contribution to be zero. Products
/// inherit either factor's tail, sums require both tails on the same axis.
struct Tail {
    axis: Node,
    widths: Vec<Width>,
}

enum Width {
    Exponential(Node),
    Ramp(Node),
}

/// A ramp clipped at zero vanishes beyond its end. For positive w, x>w
/// implies round(x/w)>=1 by monotonicity. Equality stays in the support.
/// Missing or overflowing intermediates still need the finiteness proof.
fn ramp(g: &Graph, n: Node) -> Option<Tail> {
    let Op::Binary(Binary::Subtract, base, offset) = *g.op(n) else {
        return None;
    };
    if *g.ty(n) != Type::Float {
        return None;
    }
    let (axis, width) = match *g.op(offset) {
        Op::Binary(Binary::Divide, x, w) if g.constant_value(base) == Some(&Value::Float(1.0)) => {
            (x, w)
        }
        _ => (offset, base),
    };
    (!g.domain(width).per_pixel() && g.domain(axis).per_pixel()).then(|| Tail {
        axis,
        widths: vec![Width::Ramp(width)],
    })
}

fn support(g: &Graph, root: Node) -> Option<Tail> {
    use Binary::{Add, Divide, Multiply, Subtract};
    fn visit(g: &Graph, n: Node, fuel: &mut usize) -> Option<Tail> {
        *fuel = fuel.checked_sub(1)?;
        if !g.domain(n).per_pixel() {
            return None;
        }
        let zero = |v| g.constant_value(v) == Some(&Value::Float(0.0));
        match *g.op(n) {
            Op::Binary(Binary::Max, a, b) if zero(a) => ramp(g, b),
            Op::Binary(Binary::Max, a, b) if zero(b) => ramp(g, a),
            Op::Ternary(Ternary::Clamp, x, lo, hi) if zero(lo) && g.annotation(hi).min >= 0.0 => {
                ramp(g, x)
            }
            Op::Unary(Unary::Smoothstep, x) => ramp(g, x),
            Op::Unary(Unary::Exp, x) => {
                let Op::Binary(Divide, minus, width) = *g.op(x) else {
                    return None;
                };
                let Op::Unary(Unary::Negate, axis) = *g.op(minus) else {
                    return None;
                };
                (!g.domain(width).per_pixel()).then(|| Tail {
                    axis,
                    widths: vec![Width::Exponential(width)],
                })
            }
            Op::Binary(Multiply, a, b) => visit(g, a, fuel).or_else(|| visit(g, b, fuel)),
            Op::Binary(Add | Subtract, a, b) => {
                let mut lhs = visit(g, a, fuel)?;
                let rhs = visit(g, b, fuel)?;
                if lhs.axis != rhs.axis {
                    return None;
                }
                lhs.widths.extend(rhs.widths);
                Some(lhs)
            }
            _ => None,
        }
    }
    // Stop on large shared DAGs instead of expanding them into trees.
    let mut fuel = 64;
    visit(g, root, &mut fuel)
}

struct Cull;

impl Substitute for Cull {
    fn loop_filter(
        &mut self,
        target: &mut Graph,
        reducer: Reducer,
        body: Node,
        filter: Option<Node>,
    ) -> Option<Node> {
        use super::premises::{Check, LIMIT};
        let mut filter = filter;
        let mask = super::premises::mask(target, reducer, body);
        let mut keep = target.bool(true);
        let mut present = keep;
        let mut checks = Vec::new();
        let compact = mask.as_ref().and_then(|m| {
            let tail = support(target, m.weight)?;
            Some((tail, super::premises::finite_when(target, body)?))
        });
        let tail = if let Some((tail, proof)) = compact {
            checks = proof;
            Some(tail)
        } else if let Some(mask) = mask {
            checks = mask.checks;
            let zero = target.float(0.0);
            keep = target.binary(Binary::NotEqual, mask.weight, zero);
            // The mask proves the unscaled term finite. A missing weight
            // must still contribute even where that term rounds to zero.
            present = target.binary(Binary::Equal, mask.weight, mask.weight);
            let Op::Binary(_, color, _) = *target.op(body) else {
                unreachable!()
            };
            support(target, color)
        } else if reducer == Reducer::Sum
            && let Some(tail) = support(target, body)
            && let Some(proof) = super::premises::finite_when(target, body)
        {
            checks = proof;
            Some(tail)
        } else {
            None
        };
        let mut valid = target.bool(true);
        for check in checks {
            let holds = match check {
                Check::Magnitude(n) => {
                    let k = target.float(LIMIT);
                    let mut magnitude = target.unary(Unary::Abs, n);
                    if target.domain(n).per_pixel() {
                        magnitude = target.unary(Unary::GroupMax, magnitude);
                    }
                    target.binary(Binary::LessEqual, magnitude, k)
                }
                Check::Positive(n) => {
                    let k = target.float(LIMIT.recip());
                    let low = if target.domain(n).per_pixel() {
                        target.unary(Unary::GroupMin, n)
                    } else {
                        n
                    };
                    target.binary(Binary::GreaterEqual, low, k)
                }
            };
            valid = target.and(valid, holds);
        }
        let yes = target.bool(true);
        if !is_bool(target, keep, true) {
            // A failed check or a missing weight retains the contribution.
            let active = target.select(valid, keep, yes);
            filter = Some(if let Some(old) = filter {
                target.and(old, active)
            } else {
                active
            });
        }
        if let Some(n) = filter
            && target.domain(n).per_pixel()
            && let Some(bound) = may(target, n)
        {
            filter = Some(target.and(bound, n));
        }
        // Test the inferred cutoff directly on the surviving lanes. The
        // axis is shared with the body. Reconstructing it a second time
        // from strip bounds can cost more than the distance test itself.
        if let Some(tail) = tail {
            let zero = target.float(0.0);
            let mut end = None;
            for width in tail.widths {
                let w = match width {
                    Width::Ramp(w) | Width::Exponential(w) => w,
                };
                let positive = target.binary(Binary::Greater, w, zero);
                present = target.and(present, positive);
                let limit = match width {
                    Width::Ramp(w) => w,
                    Width::Exponential(w) => {
                        // One unit of slack covers f32 rounding of the
                        // product and quotient (exact subnormal product).
                        let k = target.float(1.0 - donder_language::sampling::EXP_ZERO);
                        target.binary(Binary::Multiply, w, k)
                    }
                };
                end = Some(match end {
                    Some(old) if old != limit => target.binary(Binary::Max, old, limit),
                    _ => limit,
                });
            }
            let end = end.unwrap_or_else(|| unreachable!("nonempty support"));
            let inside = target.binary(Binary::LessEqual, tail.axis, end);
            // A missing cutoff (e.g. overflow in width*k) proves nothing.
            let known = target.binary(Binary::Equal, end, end);
            let known = target.and(present, known);
            let known = target.and(valid, known);
            let inside = target.select(known, inside, yes);
            filter = Some(match filter {
                Some(active) => target.and(active, inside),
                None => inside,
            });
        }
        filter
    }
}

/// Whether some pixel of the strip may make the bool `node` true, or `None`
/// when nothing rules any out.
fn may(graph: &mut Graph, node: Node) -> Option<Node> {
    use Binary::*;
    if !graph.domain(node).per_pixel() {
        return Some(node);
    }
    match *graph.op(node) {
        Op::Binary(op @ (Less | LessEqual | Greater | GreaterEqual), a, b) => {
            let (a_low, a_high) = bounds(graph, a)?;
            let (b_low, b_high) = bounds(graph, b)?;
            // The comparison that rules every pixel out, negated, so a
            // missing bound never does.
            let ruled_out = match op {
                Less => graph.binary(GreaterEqual, a_low, b_high),
                LessEqual => graph.binary(Greater, a_low, b_high),
                Greater => graph.binary(LessEqual, a_high, b_low),
                _ => graph.binary(Less, a_high, b_low),
            };
            Some(graph.unary(Unary::Not, ruled_out))
        }
        // `a && b`
        Op::Select(condition, yes, no) if is_bool(graph, no, false) => {
            match (may(graph, condition), may(graph, yes)) {
                (Some(first), Some(second)) => {
                    let no = graph.bool(false);
                    Some(graph.select(first, second, no))
                }
                (first, second) => first.or(second),
            }
        }
        // `a || b`
        Op::Select(condition, yes, no) if is_bool(graph, yes, true) => {
            let first = may(graph, condition)?;
            let second = may(graph, no)?;
            let yes = graph.bool(true);
            Some(graph.select(first, yes, second))
        }
        _ => None,
    }
}

fn is_bool(graph: &Graph, node: Node, value: bool) -> bool {
    graph.constant_value(node) == Some(&Value::Bool(value))
}

/// The least and greatest value the float or int `node` takes over the
/// strip, or `None` when they are unknown.
fn bounds(graph: &mut Graph, node: Node) -> Option<(Node, Node)> {
    use Binary::*;
    if !graph.domain(node).per_pixel() {
        return matches!(graph.ty(node), Type::Float | Type::Int).then_some((node, node));
    }
    let float = *graph.ty(node) == Type::Float;
    match *graph.op(node) {
        Op::Context(
            Context::PixelIndex
            | Context::PixelX
            | Context::PixelY
            | Context::PixelZ
            | Context::PixelMember
            | Context::PixelStrand
            | Context::PixelAlong,
        ) => Some((
            graph.unary(Unary::GroupMin, node),
            graph.unary(Unary::GroupMax, node),
        )),
        Op::Unary(
            op @ (Unary::IntToFloat | Unary::Floor | Unary::Ceil | Unary::Round | Unary::Sqrt),
            a,
        ) => {
            let (low, high) = bounds(graph, a)?;
            Some((graph.unary(op, low), graph.unary(op, high)))
        }
        Op::Unary(Unary::Negate, a) if float => {
            let (low, high) = bounds(graph, a)?;
            Some((
                graph.unary(Unary::Negate, high),
                graph.unary(Unary::Negate, low),
            ))
        }
        Op::Unary(Unary::Abs, a) if float => {
            let (low, high) = bounds(graph, a)?;
            let (negative_low, negative_high) = (
                graph.unary(Unary::Negate, low),
                graph.unary(Unary::Negate, high),
            );
            let zero = graph.float(0.0);
            let least = graph.binary(Max, low, negative_high);
            let least = graph.binary(Max, least, zero);
            Some((least, graph.binary(Max, negative_low, high)))
        }
        Op::Unary(Unary::Sin | Unary::Cos, _) => Some((graph.float(-1.0), graph.float(1.0))),
        Op::Binary(Atan2, ..) => Some((graph.float(-PI), graph.float(PI))),
        Op::Binary(Add, a, b) if float => {
            let ((a_low, a_high), (b_low, b_high)) = (bounds(graph, a)?, bounds(graph, b)?);
            Some((
                graph.binary(Add, a_low, b_low),
                graph.binary(Add, a_high, b_high),
            ))
        }
        Op::Binary(Subtract, a, b) if float => {
            let ((a_low, a_high), (b_low, b_high)) = (bounds(graph, a)?, bounds(graph, b)?);
            Some((
                graph.binary(Subtract, a_low, b_high),
                graph.binary(Subtract, a_high, b_low),
            ))
        }
        Op::Binary(Multiply, a, b) if float && a == b => {
            let (low, high) = bounds(graph, a)?;
            let (low_square, high_square) = (
                graph.binary(Multiply, low, low),
                graph.binary(Multiply, high, high),
            );
            // Zero when the range holds it, else the nearer end's square.
            let zero = graph.float(0.0);
            let positive = graph.binary(Greater, low, zero);
            let negative = graph.binary(Less, high, zero);
            let nearer = graph.select(negative, high_square, zero);
            let least = graph.select(positive, low_square, nearer);
            Some((least, graph.binary(Max, low_square, high_square)))
        }
        Op::Binary(op @ (Multiply | Divide), a, b) if float => {
            let ((a_low, a_high), (b_low, b_high)) = (bounds(graph, a)?, bounds(graph, b)?);
            // A quotient's divisor is one value for the strip.
            if op == Divide && b_low != b_high {
                return None;
            }
            let products = [
                graph.binary(op, a_low, b_low),
                graph.binary(op, a_low, b_high),
                graph.binary(op, a_high, b_low),
                graph.binary(op, a_high, b_high),
            ];
            Some(extremes(graph, &products))
        }
        Op::Binary(op @ (Min | Max), a, b) if float => {
            let ((a_low, a_high), (b_low, b_high)) = (bounds(graph, a)?, bounds(graph, b)?);
            Some((
                graph.binary(op, a_low, b_low),
                graph.binary(op, a_high, b_high),
            ))
        }
        // A remainder is nearer zero than its divisor, on its dividend's side.
        Op::Binary(Remainder, a, b) if float && !graph.domain(b).per_pixel() => {
            let (low, _) = bounds(graph, a)?;
            let magnitude = graph.unary(Unary::Abs, b);
            let zero = graph.float(0.0);
            let negative = graph.unary(Unary::Negate, magnitude);
            let positive = graph.binary(GreaterEqual, low, zero);
            Some((graph.select(positive, zero, negative), magnitude))
        }
        Op::Ternary(Ternary::Clamp, value, low, high) => {
            let (value_low, value_high) = bounds(graph, value)?;
            let ((low_low, low_high), (high_low, high_high)) =
                (bounds(graph, low)?, bounds(graph, high)?);
            let least = graph.binary(Max, value_low, low_low);
            let greatest = graph.binary(Max, value_high, low_high);
            Some((
                graph.binary(Min, least, high_low),
                graph.binary(Min, greatest, high_high),
            ))
        }
        Op::Select(condition, yes, no) if float => {
            let ((yes_low, yes_high), (no_low, no_high)) =
                (bounds(graph, yes)?, bounds(graph, no)?);
            if graph.domain(condition).per_pixel() {
                Some((
                    graph.binary(Min, yes_low, no_low),
                    graph.binary(Max, yes_high, no_high),
                ))
            } else {
                Some((
                    graph.select(condition, yes_low, no_low),
                    graph.select(condition, yes_high, no_high),
                ))
            }
        }
        _ => None,
    }
}

/// The least and greatest of `values`.
fn extremes(graph: &mut Graph, values: &[Node]) -> (Node, Node) {
    let mut least = values[0];
    let mut greatest = values[0];
    for &value in &values[1..] {
        least = graph.binary(Binary::Min, least, value);
        greatest = graph.binary(Binary::Max, greatest, value);
    }
    (least, greatest)
}
