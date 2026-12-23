//! Guarded witness construction for premises not yet expressed in egglog.
use crate::{semantics::Graph, show::Head};
use donder_language::ir::{Binary, Node, Op, Ternary, Unary};
use donder_language::{values::Type, values::Value};

type Guard = fn(&mut Graph, Node, &[Node], Option<Head>) -> Option<Node>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MatchKind {
    Guarded,
    Proven,
    Headed,
}

use MatchKind::*;

// Proposal constructors in scope.egg, in budget priority order.
pub(super) const PROPOSALS: &[(&str, MatchKind, Guard)] = &[
    ("PowerMatch", Guarded, |g, _, args, _| {
        let [x, y] = *args else { unreachable!() };
        if *g.ty(x) != Type::Float {
            return None;
        }
        let Value::Float(k) = g.constant_value(y)? else {
            return None;
        };
        let k = exponent(*k)?;
        Some(power(g, x, k))
    }),
    ("MultiplyProposal", Proven, |g, _, args, _| {
        Some(g.binary(Binary::Multiply, args[0], args[1]))
    }),
    ("BelowMatch", Guarded, |g, n, args, _| {
        let [x, k, a, b] = *args else { unreachable!() };
        (*g.ty(n) == Type::Float && at_edge(g, b, x, Binary::Less, k, 4) == Some(a)).then_some(b)
    }),
    ("AboveMatch", Guarded, |g, n, args, _| {
        let [x, k, a, b] = *args else { unreachable!() };
        (*g.ty(n) == Type::Float && at_edge(g, b, x, Binary::Greater, k, 4) == Some(a)).then_some(b)
    }),
    ("FactorUnary", Headed, |g, _, args, head| {
        let Head::Unary(op) = head? else {
            unreachable!()
        };
        let arg = g.select(args[0], args[1], args[2]);
        Some(g.unary(op, arg))
    }),
    ("FactorLeft", Headed, |g, _, args, head| {
        let Head::Binary(op) = head? else {
            unreachable!()
        };
        let varying = g.select(args[0], args[2], args[3]);
        Some(g.binary(op, varying, args[1]))
    }),
    ("FactorRight", Headed, |g, _, args, head| {
        let Head::Binary(op) = head? else {
            unreachable!()
        };
        let varying = g.select(args[0], args[2], args[3]);
        Some(g.binary(op, args[1], varying))
    }),
    ("FactorBareLeft", Proven, |g, _, args, _| {
        let one = g.float(1.0);
        let scale = g.select(args[0], one, args[2]);
        Some(g.binary(Binary::Multiply, args[1], scale))
    }),
    ("FactorBareRight", Proven, |g, _, args, _| {
        let one = g.float(1.0);
        let scale = g.select(args[0], args[2], one);
        Some(g.binary(Binary::Multiply, args[1], scale))
    }),
    ("GradientProposal", Proven, |g, _, args, _| {
        Some(g.binary(Binary::GradientSample, args[0], args[1]))
    }),
    ("AddProposal", Proven, |g, _, args, _| {
        Some(g.binary(Binary::Add, args[0], args[1]))
    }),
    ("SubtractProposal", Proven, |g, _, args, _| {
        Some(g.binary(Binary::Subtract, args[0], args[1]))
    }),
    ("AddMatch", Guarded, |g, n, args, _| {
        zero_sum(g, n, args[0], args[1])
    }),
    ("SubtractMatch", Guarded, |g, n, args, _| {
        zero_sum(g, n, args[0], args[1])
    }),
    ("CombineAdd", Guarded, |g, _, args, _| {
        combine(g, Binary::Add, args[0], args[1], args[2])
    }),
    ("CombineSubtract", Guarded, |g, _, args, _| {
        combine(g, Binary::Subtract, args[0], args[1], args[2])
    }),
    ("ProductMatch", Guarded, |g, _, args, _| {
        let (x, k) = scale_pair(g, args[0], args[1])?;
        reassociate(g, x, k)
    }),
];

fn zero_sum(g: &Graph, n: Node, x: Node, z: Node) -> Option<Node> {
    (*g.ty(n) == Type::Float
        && g.annotation(z).min == 0.0
        && g.annotation(z).max == 0.0
        && defined(g, z, x))
    .then_some(x)
}

pub(super) fn seed(g: &mut Graph, nodes: &[Node], pairs: &mut Vec<(Node, Node)>, limit: usize) {
    let exps: Vec<_> = nodes
        .iter()
        .filter_map(|&n| match *g.op(n) {
            Op::Unary(Unary::Exp, x) => Some((n, scale(g, x))),
            _ => None,
        })
        .take(limit)
        .collect();
    // exp(k*x) = exp(x)^k. Keep the base actually used by a sibling.
    // Match positive integer ratios only, including rounded f32 literals.
    for &(a, (key, x)) in exps.iter().take(limit) {
        for &(b, (other, y)) in exps.iter().take(limit) {
            if key == other
                && let Some(k) = exponent((x / y) as f32)
            {
                pairs.push((a, power(g, b, k)));
                if pairs.len() >= limit {
                    break;
                }
            }
        }
        if pairs.len() >= limit {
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
                && g.annotation(lo).is_finite()
                && g.annotation(hi).is_finite()
                && g.annotation(lo).max <= g.annotation(hi).min =>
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
    g.annotation(n).is_finite()
        || crate::semantics::interval::assuming(g, n, [(given, g.annotation(given).present())])
            .is_finite()
}

/// Associate products in the dimension shared by both factors. This
/// moves uniform scales out of pixel loops and scalar weights out of RGB.
fn scale_pair(g: &Graph, a: Node, b: Node) -> Option<(Node, Node)> {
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

fn reassociate(g: &mut Graph, value: Node, k: Node) -> Option<Node> {
    let Op::Binary(Binary::Multiply, a, b) = *g.op(value) else {
        return None;
    };
    let (x, t) = scale_pair(g, a, b)?;
    // Both intermediate products must be representable. Otherwise an
    // outer zero could conceal an overflow in one association only.
    if !g.annotation(value).is_finite() {
        return None;
    }
    let factor = g.binary(Binary::Multiply, t, k);
    g.annotation(factor)
        .is_finite()
        .then(|| g.binary(Binary::Multiply, x, factor))
}

fn combine(g: &mut Graph, op: Binary, common: Node, t: Node, other: Node) -> Option<Node> {
    let sum = g.binary(op, t, other);
    if !g.annotation(sum).is_finite() {
        return None;
    }
    Some(
        if g.ty(common) == &Type::Float && g.ty(sum) == &Type::Color {
            g.binary(Binary::Multiply, sum, common)
        } else {
            g.binary(Binary::Multiply, common, sum)
        },
    )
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
