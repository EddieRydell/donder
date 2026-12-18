//! Optional equalities. Every successful right-hand side is a typed IR witness.
use super::saturate::LIMIT;
use donder_language::ir::{Binary, Graph, Node, Op, Ternary, Unary};
use donder_runtime_types::{Type, Value};

use super::saturate::{Build, Space};
use crate::ir::Expr;
use donder_language::ir::Head;
use egg::{ENodeOrVar, Pattern, PatternAst, Rewrite, Var};
use std::sync::LazyLock;

// Compile typed patterns once. Variables are local to one equation.
// Repeating a variable tests e-class identity, including inside a child.
macro_rules! pattern {
    ($ast:ident, [$family:ident $(::$op:ident)?; $($arg:tt)+]) => {{
        let children = Box::new([$(pattern!($ast,$arg)),+]);
        $ast.add(ENodeOrVar::ENode(Expr {scope:0,head: Head::$family $(($family::$op))?, children}))
    }};
    ($ast:ident, $v:ident) => { $ast.add(ENodeOrVar::Var($v)) };
}

// The first match on a hash-consed graph needs no e-classes. Compile
// the same patterns to an exact existence check. Once one witness is
// possible, egg handles every match and all subsequent congruences.
macro_rules! exact {
    ($g:ident, $node:expr, [$family:ident $(::$op:ident)?; $($arg:tt)+]) => {{
        let node = $node;
        if $g.head(node) != Head::$family $(($family::$op))? { return None; }
        let mut children = $g.op(node).children($g).into_iter();
        $(exact!($g, children.next()?, $arg);)+
        if children.next().is_some() { return None; }
    }};
    ($g:ident, $node:expr, $v:ident) => {{
        let n = $node;
        if $v.replace(n).is_some_and(|prev| prev != n) { return None; }
    }};
}

macro_rules! equations {
    ($($name:ident($g:ident, $n:ident; $($v:ident),+) $lhs:tt => $rhs:expr,)+) => {
        $(
            fn $name($g: &mut Graph, $n: Node, [$($v),+]: [Node; [$(stringify!($v)),+].len()]) -> Option<Node> {
                $rhs
            }
        )+
        pub(super) fn applicable(graph: &mut Graph, node: Node) -> bool {
            $(
                if let Some(other) = (|| {
                    $(let mut $v = None;)+
                    exact!(graph,node,$lhs);
                    $name(graph,node,[$($v?),+])
                })() && other != node { return true; }
            )+
            false
        }
        pub(super) static EQUATIONS: LazyLock<Vec<Rewrite<Expr, Space>>> = LazyLock::new(|| vec![$({
            let mut ast = PatternAst::default();
            let mut next = 0;
            let mut var = || { let id = Var::from_u32(next); next += 1; id };
            $(let $v = var();)+
            pattern!(ast,$lhs);
            let build = Build {
                vars: [$($v),+],
                rhs: $name,
            };
            Rewrite::new(stringify!($name), Pattern::from(ast), build).unwrap_or_else(|e| unreachable!("invalid equation {}: {e}",stringify!($name)))
        }),+]);
    };
}

equations! {
    add(g, n; x,z) [Binary::Add; x z] => sum(g, n, Binary::Add, x, z),
    subtract(g, n; x,z) [Binary::Subtract; x z] => sum(g, n, Binary::Subtract, x, z),
    product(g, _n; a,b) [Binary::Multiply; a b] => {
        let (x,k) = scale_pair(g,a,b)?;
        reassociate(g,x,k)
    },
    clamp_twice(g, _n; x,l,h) [Ternary::Clamp; [Ternary::Clamp; x l h] l h] =>
        Some(g.ternary(Ternary::Clamp, x, l, h)),
    minimum(g, _n; a,b) [Binary::Min; a b] => repeated(g, Binary::Min, a, b),
    maximum(g, _n; a,b) [Binary::Max; a b] => repeated(g, Binary::Max, a, b),
    tail_below(g, n; x,k,a,b) [Select; [Binary::Less; x k] a b] =>
        (*g.ty(n) == Type::Float && at_edge(g,b,x,Binary::Less,k,4) == Some(a)).then_some(b),
    tail_above(g, n; x,k,a,b) [Select; [Binary::Greater; x k] a b] =>
        (*g.ty(n) == Type::Float && at_edge(g,b,x,Binary::Greater,k,4) == Some(a)).then_some(b),
    factor(g, _n; c,a,b) [Select; c a b] => factor_choice(g,c,a,b),
    gradient_bounds(g, _n; p,x,l,h) [Binary::GradientSample; p [Ternary::Clamp; x l h]] => {
        let Op::Param(i) = *g.op(p) else { return None };
        let (start,end) = g.params()[i as usize].range?;
        let (Value::Float(lo),Value::Float(hi)) = (g.constant_value(l)?,g.constant_value(h)?) else { return None };
        (f64::from(*lo) <= start && f64::from(*hi) >= end)
            .then(|| g.binary(Binary::GradientSample,p,x))
    },
    integer_power(g, _n; x,y) [Binary::Power; x y] => {
        if *g.ty(x) != Type::Float { return None; }
        let Value::Float(k) = g.constant_value(y)? else { return None; };
        let k = exponent(*k)?;
        Some(power(g,x,k))
    },
    mix_zero(g, _n; a,b,t) [Ternary::Mix; a b t] =>
        (g.constant_value(a) == Some(&Value::Float(0.0))).then(|| g.binary(Binary::Multiply,b,t)),
}

fn sum(g: &mut Graph, n: Node, op: Binary, x: Node, z: Node) -> Option<Node> {
    if *g.ty(n) == Type::Float
        && g.interval(z).min == 0.0
        && g.interval(z).max == 0.0
        && defined(g, z, x)
    {
        return Some(x);
    }
    if matches!(g.ty(n), Type::Float | Type::Color) {
        combine(g, op, x, z)
    } else {
        None
    }
}

fn repeated(g: &Graph, op: Binary, a: Node, b: Node) -> Option<Node> {
    [(a, b), (b, a)].into_iter().find_map(|(x, y)| {
        matches!(*g.op(y),Op::Binary(inner,left,right) if inner==op && (left==x||right==x))
            .then_some(y)
    })
}

pub(super) fn seed(g: &mut Graph, nodes: &[Node], pairs: &mut Vec<(Node, Node)>) {
    let exps: Vec<_> = nodes
        .iter()
        .filter_map(|&n| match *g.op(n) {
            Op::Unary(Unary::Exp, x) => Some((n, scale(g, x))),
            _ => None,
        })
        .take(LIMIT)
        .collect();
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
fn factor_choice(g: &mut Graph, c: Node, a: Node, b: Node) -> Option<Node> {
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
    if !g.interval(value).is_finite() {
        return None;
    }
    let factor = g.binary(Binary::Multiply, t, k);
    g.interval(factor)
        .is_finite()
        .then(|| g.binary(Binary::Multiply, x, factor))
}

fn combine(g: &mut Graph, op: Binary, a: Node, b: Node) -> Option<Node> {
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
