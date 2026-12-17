//! Directed lowering and candidate equalities. Only equalities enter
//! saturation. Target-only representations stay outside the source graph.
use super::saturate::LIMIT;
use donder_language::ir::{Binary, Graph, Node, Op, Ternary, Unary};
use donder_runtime_types::{Type, Value};

/// Empty extrema have no scalar identity. Lower the empty state to a
/// private sentinel. The target projects it back to missing on fold exit.
pub(super) fn reduction_seed(reducer: donder_language::ir::Reducer, ty: &Type) -> Value {
    use donder_language::ir::{Reducer, reduce_identity};
    match (reducer, ty) {
        (Reducer::Max, Type::Float) => Value::Float(f32::NEG_INFINITY),
        (Reducer::Min, Type::Float) => Value::Float(f32::INFINITY),
        _ => reduce_identity(reducer, ty).unwrap_or_else(|| unreachable!("checked reduction type")),
    }
}

pub(super) fn seed(g: &mut Graph, nodes: &[Node], pairs: &mut Vec<(Node, Node)>) {
    let mut exps = Vec::new();
    for &n in nodes {
        if pairs.len() >= LIMIT {
            break;
        }
        match *g.op(n) {
            Op::Binary(Binary::Add | Binary::Subtract, x, z)
                if *g.ty(n) == Type::Float
                    && g.interval(z).min == 0.0
                    && g.interval(z).max == 0.0
                    && defined(g, z, x) =>
            {
                pairs.push((n, x));
            }
            // Reapplying identical bounds is idempotent, including missing values.
            Op::Ternary(Ternary::Clamp, x, l, h) if matches!(*g.op(x), Op::Ternary(Ternary::Clamp,_,a,b) if (l,h)==(a,b)) => {
                pairs.push((n, x))
            }
            Op::Binary(op @ (Binary::Min | Binary::Max), a, b) => {
                for (x, y) in [(a, b), (b, a)] {
                    if matches!(*g.op(y),Op::Binary(inner,left,right) if inner==op && (left==x||right==x))
                    {
                        pairs.push((n, y));
                        break;
                    }
                }
            }
            Op::Select(c, a, b) if *g.ty(n) == Type::Float => {
                if let Op::Binary(op @ (Binary::Less | Binary::Greater), x, bound) = *g.op(c)
                    && at_edge(g, b, x, op, bound, 4) == Some(a)
                {
                    pairs.push((n, b));
                }
            }
            Op::Unary(Unary::Exp, x) => exps.push((n, scale(g, x))),
            Op::Binary(Binary::GradientSample, gradient, x)
                if let Op::Ternary(Ternary::Clamp, at, lo, hi) = *g.op(x)
                    && let Op::Param(i) = *g.op(gradient)
                    && let Some((start, end)) = g.params()[i as usize].range
                    && let (Some(Value::Float(l)), Some(Value::Float(h))) =
                        (g.constant_value(lo), g.constant_value(hi))
                    && f64::from(*l) <= start
                    && f64::from(*h) >= end =>
            {
                pairs.push((n, g.binary(Binary::GradientSample, gradient, at)));
            }
            Op::Binary(Binary::Power, x, y) if g.ty(x) == &Type::Float => {
                if let Some(Value::Float(k)) = g.constant_value(y)
                    && let Some(k) = exponent(*k)
                {
                    pairs.push((n, power(g, x, k)));
                }
            }
            Op::Ternary(Ternary::Mix, a, b, t)
                if g.constant_value(a) == Some(&Value::Float(0.0)) =>
            {
                pairs.push((n, g.binary(Binary::Multiply, b, t)));
            }
            _ => {}
        }
    }
    // exp(k*x) = exp(x)^k. Keep the base actually used by a sibling.
    // Match positive integer ratios only, including rounded f32 literals.
    for &(a, (key, x)) in exps.iter().take(LIMIT) {
        for &(b, (other, y)) in exps.iter().take(LIMIT) {
            if key == other
                && let Some(k) = exponent((x / y) as f32)
            {
                pairs.push((a, power(g, b, k)));
                if pairs.len() >= LIMIT {
                    break;
                }
            }
        }
        if pairs.len() >= LIMIT {
            break;
        }
    }
}

/// Evaluate a clamped expression on the tail selected by a strict
/// comparison. When this gives the branch value, the choice is redundant.
/// A missing comparison still takes the original false arm.
fn at_edge(g: &mut Graph, n: Node, x: Node, side: Binary, bound: Node, depth: u8) -> Option<Node> {
    if g.constant_value(n).is_some() {
        return Some(n);
    }
    if depth == 0 {
        return None;
    }
    match *g.op(n) {
        Op::Ternary(Ternary::Clamp, y, lo, hi)
            if x == y
                && if side == Binary::Less {
                    bound == lo
                } else {
                    bound == hi
                }
                && g.interval(lo).is_finite()
                && g.interval(hi).is_finite()
                && g.interval(lo).max <= g.interval(hi).min =>
        {
            Some(bound)
        }
        Op::Binary(op @ (Binary::Add | Binary::Subtract | Binary::Multiply), a, b) => {
            let a = at_edge(g, a, x, side, bound, depth - 1)?;
            let b = at_edge(g, b, x, side, bound, depth - 1)?;
            Some(g.binary(op, a, b))
        }
        _ => None,
    }
}

/// Under real arithmetic with a missing value, x +/- z = x if z has
/// range {0} and can only be missing when x is missing too. In particular
/// a collapsed clamp can discard a whole subexpression in this context.
fn defined(g: &Graph, n: Node, given: Node) -> bool {
    g.interval(n).is_finite()
        || donder_language::ir::interval::assuming(g, n, [(given, g.interval(given).present())])
            .is_finite()
}

/// Pull one pure pointwise operation through a choice. A uniform choice
/// already runs just one arm. Leave reads, reductions and binders opaque.
pub(super) fn factor_choice(g: &mut Graph, c: Node, a: Node, b: Node) -> Option<Node> {
    if !g.domain(c).per_pixel() || a == b {
        return None;
    }
    match (g.op(a), g.op(b)) {
        (&Op::Unary(f, x), &Op::Unary(h, y))
            if f == h
                && matches!(g.ty(x), Type::Float | Type::Int | Type::Color | Type::Bool)
                && !matches!(f, Unary::StripLow | Unary::StripHigh | Unary::Live) =>
        {
            let arg = g.select(c, x, y);
            return Some(g.unary(f, arg));
        }
        (&Op::Binary(f, x, y), &Op::Binary(h, u, v))
            if f == h
                && matches!(
                    f,
                    Binary::Add
                        | Binary::Subtract
                        | Binary::Multiply
                        | Binary::Divide
                        | Binary::Min
                        | Binary::Max
                        | Binary::GradientSample
                        | Binary::CurveSample
                        | Binary::Power
                        | Binary::ValueOr
                        | Binary::Atan2
                ) =>
        {
            if x == u && g.ty(y) == g.ty(v) {
                let right = g.select(c, y, v);
                return Some(g.binary(f, x, right));
            } else if y == v
                && g.ty(x) == g.ty(u)
                && matches!(g.ty(x), Type::Float | Type::Int | Type::Color)
            {
                let left = g.select(c, x, u);
                return Some(g.binary(f, left, y));
            }
        }
        _ => {}
    }
    if g.ty(a) != &Type::Color {
        return None;
    }
    // A bare color has coefficient one.

    let split = |n| match *g.op(n) {
        Op::Binary(Binary::Multiply, color, k) if *g.ty(k) == Type::Float => (color, Some(k)),
        _ => (n, None),
    };
    let ((x, p), (y, q)) = (split(a), split(b));
    if x != y {
        return None;
    }
    let p = p.unwrap_or_else(|| g.float(1.0));
    let q = q.unwrap_or_else(|| g.float(1.0));
    let scale = g.select(c, p, q);
    Some(g.binary(Binary::Multiply, x, scale))
}

/// Associate products in the dimension shared by both factors. This
/// moves uniform scales out of pixel loops and scalar weights out of RGB.
pub(super) fn scale_pair(g: &Graph, a: Node, b: Node) -> Option<(Node, Node)> {
    match (g.ty(a), g.ty(b)) {
        (Type::Color, Type::Float) => Some((a, b)),
        (Type::Float, Type::Float) if g.domain(a).per_pixel() != g.domain(b).per_pixel() => {
            Some(if g.domain(a).per_pixel() {
                (a, b)
            } else {
                (b, a)
            })
        }
        _ => None,
    }
}

pub(super) fn reassociate(g: &mut Graph, value: Node, k: Node) -> Option<Node> {
    let Op::Binary(Binary::Multiply, a, b) = *g.op(value) else {
        return None;
    };
    let (x, t) = scale_pair(g, a, b)?;
    // Both intermediate products must be representable. Otherwise an
    // outer zero could conceal an overflow in one association only.
    if !g.interval(value).is_finite() {
        return None;
    }
    let factor = g.binary(Binary::Multiply, t, k);
    g.interval(factor)
        .is_finite()
        .then(|| g.binary(Binary::Multiply, x, factor))
}

pub(super) fn combine(g: &mut Graph, op: Binary, a: Node, b: Node) -> Option<Node> {
    for (x, y) in [(a, b), (b, a)] {
        if (x == a || op == Binary::Add)
            && let Op::Binary(Binary::Multiply, t, k) = *g.op(y)
            && g.constant_value(k) == Some(&Value::Float(-1.0))
        {
            let inverse = if op == Binary::Add {
                Binary::Subtract
            } else {
                Binary::Add
            };
            return Some(g.binary(inverse, x, t));
        }
    }

    let (Op::Binary(Binary::Multiply, x, y), Op::Binary(Binary::Multiply, u, v)) =
        (g.op(a), g.op(b))
    else {
        return None;
    };
    let (x, y, u, v) = (*x, *y, *u, *v);
    for (common, t) in [(x, y), (y, x)] {
        let other = if common == u {
            v
        } else if common == v {
            u
        } else {
            continue;
        };
        if g.ty(t) == g.ty(other) && matches!(g.ty(t), Type::Color | Type::Float) {
            if !g.interval(a).is_finite() || !g.interval(b).is_finite() {
                continue;
            }
            let sum = g.binary(op, t, other);
            if !g.interval(sum).is_finite() {
                continue;
            }
            if g.ty(common) == &Type::Float && g.ty(sum) == &Type::Color {
                return Some(g.binary(Binary::Multiply, sum, common));
            }
            return Some(g.binary(Binary::Multiply, common, sum));
        }
    }
    None
}

/// Factor out a literal in the numerator or denominator without actually
/// forming a reciprocal in the program.
fn scale(g: &Graph, n: Node) -> ((Node, Option<Node>), f64) {
    let split = |z| match *g.op(z) {
        Op::Binary(Binary::Multiply, a, b) => match g.constant_value(b) {
            Some(Value::Float(k)) => (a, f64::from(*k)),
            _ => (z, 1.0),
        },
        _ => (z, 1.0),
    };
    if let Op::Binary(Binary::Divide, a, b) = *g.op(n) {
        let (x, k) = split(a);
        let (y, l) = split(b);
        ((x, Some(y)), k / l)
    } else {
        let (x, k) = split(n);
        ((x, None), k)
    }
}

fn exponent(k: f32) -> Option<u32> {
    ((2.0..=64.0).contains(&k) && k.round() == k).then_some(k as u32)
}

fn power(g: &mut Graph, base: Node, k: u32) -> Node {
    if k == 1 {
        return base;
    }
    let half = power(g, base, k / 2);
    let square = g.binary(Binary::Multiply, half, half);
    if k.is_multiple_of(2) {
        square
    } else {
        g.binary(Binary::Multiply, square, base)
    }
}
