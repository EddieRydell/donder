//! Culling. An iteration of a reduction whose filter no pixel of the strip
//! can pass contributes nothing, so the strip skips its per-pixel work. The
//! filter becomes `may && filter`, where `may`, one value per strip and
//! iteration, bounds the filter over the strip: the least and greatest of each
//! pixel input over the strip's pixels, carried through the filter's
//! arithmetic with the iteration's own values. Scheduling branches on it as on
//! any uniform condition. Bounds are rounded as the pixels' values are, so
//! they hold exactly; a missing bound never rules a strip out.
use donder_language::ir::{
    Binary, Context, Graph, Node, Op, Rebuild, Reducer, Substitute, Ternary, TooManyLoops, Unary,
};
use donder_runtime_types::{Type, Value};
use std::f32::consts::PI;

/// `graph` with each reduction's per-pixel filter culled by strip.
pub(super) fn cull(graph: &Graph, root: Node) -> Result<Option<(Graph, Node)>, TooManyLoops> {
    let filtered = graph.nodes().any(|node| {
        let Op::Reduce(id) = *graph.op(node) else {
            return false;
        };
        let data = graph.loop_(id);
        data.filter.is_some_and(|n| graph.domain(n).per_pixel())
            || super::premises::mask(graph, data.reducer, data.body).is_some()
    });
    if !filtered {
        return Ok(None);
    }
    let mut target = Graph::rewriting(graph.params().to_vec(), graph.inputs());
    let root = Rebuild::new(graph).node(&mut target, root, &mut Cull)?;
    Ok(Some((target, root)))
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
        let mut filter = filter;
        if let Some(mask) = super::premises::mask(target, reducer, body) {
            use super::premises::{Check, LIMIT};
            let mut valid = target.bool(true);
            for check in mask.checks {
                let holds = match check {
                    Check::Magnitude(n) => {
                        let k = target.float(LIMIT);
                        let magnitude = target.unary(Unary::Abs, n);
                        target.binary(Binary::LessEqual, magnitude, k)
                    }
                    Check::Positive(n) => {
                        let k = target.float(LIMIT.recip());
                        target.binary(Binary::GreaterEqual, n, k)
                    }
                };
                valid = target.and(valid, holds);
            }
            // A failed check or a missing weight retains the contribution.
            let zero = target.float(0.0);
            let nonzero = target.binary(Binary::NotEqual, mask.weight, zero);
            let yes = target.bool(true);
            let active = target.select(valid, nonzero, yes);
            filter = Some(if let Some(old) = filter {
                let no = target.bool(false);
                target.select(old, active, no)
            } else {
                active
            });
        }
        let filter = filter?;
        if target.domain(filter).per_pixel()
            && let Some(may) = may(target, filter)
        {
            let no = target.bool(false);
            return Some(target.select(may, filter, no));
        }
        Some(filter)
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
            graph.unary(Unary::StripLow, node),
            graph.unary(Unary::StripHigh, node),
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
