//! Directed normalization of ground terms. Every rewrite preserves the value of the
//! expression, except where the float policy allows: real-number algebra may
//! change rounding and signed zero, but never hides a missing (NaN) value.
//! Value ranges (see [`crate::semantics::interval`]) fold what they decide: a number they
//! pin to one value, and a comparison every value in them agrees on.
#[cfg(test)]
use super::Scope as Graph;
use super::directed::{Fact, Kind, Plan};
use crate::optimize::Scope;
use crate::semantics::Graph as Body;
use crate::semantics::interval::Interval;
#[cfg(test)]
use donder_language::ir::Context;
use donder_language::ir::{Binary, LoopId, Node, Op, Unary, chosen};
use donder_language::scalar::{self as eval, as_bool, as_float, as_int};
use donder_language::{Edges, SignalPixel};
use donder_language::{values::Type, values::Value};

/// The reciprocal of a fixed float divisor, when multiplying by it is exact
/// enough: a finite nonzero divisor with a normal reciprocal.
pub(crate) fn reciprocal(value: Option<&Value>) -> Option<f32> {
    let Some(Value::Float(divisor)) = value else {
        return None;
    };
    let inverse = 1.0 / divisor;
    (divisor.is_finite() && *divisor != 0.0 && inverse.is_normal()).then_some(inverse)
}

fn canonical(g: &mut Scope, op: &Op) -> Option<Node> {
    match *op {
        Op::Binary(binary, a, b) => {
            let order = Fact::Order {
                commutative: binary.commutative(),
                same_type: g.ty(a) == g.ty(b),
                left_const: g.constant_value(a).is_some(),
                right_const: g.constant_value(b).is_some(),
                reversed: b < a,
            };
            match order.plan() {
                Plan::Swap => Some(g.binary(binary, b, a)),
                Plan::Keep => None,
                _ => unreachable!("operand order"),
            }
        }
        Op::Read {
            input,
            pixel: SignalPixel::Local(index),
        } => {
            let Op::Binary(op, a, b) = *g.op(index) else {
                return None;
            };
            let read = Fact::LocalRead {
                op: op.into(),
                left: Kind::of(g, a),
                right: Kind::of(g, b),
            };
            match read.plan() {
                Plan::Shift(offset) => {
                    let offset = offset.build(g, &[index]);
                    Some(g.add(Op::Read {
                        input,
                        pixel: SignalPixel::Shifted(offset, Edges::Skip),
                    }))
                }
                Plan::Keep => None,
                _ => unreachable!("local read"),
            }
        }
        _ => None,
    }
}

/// Local arrays must be eliminated even when compiling the unoptimized
/// baseline. Only this family of directed rules runs on that path.
pub(crate) fn legalize(g: &mut Scope, operation: &Op) -> Option<Node> {
    let (op, field, index) = match *operation {
        Op::Unary(Unary::Len, field) => (Kind::Len, field, None),
        Op::Binary(Binary::Index, field, i) => (Kind::Index, field, Some(i)),
        _ => return None,
    };
    let fact = Fact::Observe {
        op,
        source: Kind::of(g, field),
        local: has_local_array(g, field),
    };
    let observe = |g: &mut Scope, arm| match index {
        None => g.unary(Unary::Len, arm),
        Some(i) => g.binary(Binary::Index, arm, i),
    };
    Some(match (fact.plan(), g.op(field)) {
        (Plan::Keep, _) => return None,
        (Plan::Length, Op::Items(items)) => g.int(items.len() as i32),
        (Plan::Pick, Op::Items(items)) => g.add(Op::Pick {
            index: index?,
            items: items.clone(),
        }),
        (Plan::TableLength(len), Op::Reduce(id)) => {
            let data = g.loop_(*id);
            len.build(g, &[data.start, data.end])
        }
        (Plan::TableItem(len, item), Op::Reduce(id)) => {
            let data = g.loop_(*id);
            let (start, end) = (data.start, data.end);
            let count = len.build(g, &[start, end]);
            item.build(g, &[start, end, field, index?, count])
        }
        (Plan::Distribute, Op::Select(condition, yes, no)) => {
            let (condition, yes, no) = (*condition, *yes, *no);
            let (yes, no) = (observe(g, yes), observe(g, no));
            g.select(condition, yes, no)
        }
        (Plan::Distribute, Op::Switch { index, arms }) => {
            let (index, arms) = (*index, arms.clone());
            let arms = arms.iter().map(|&arm| observe(g, arm)).collect();
            g.switch(index, arms)
        }
        _ => unreachable!("array observation"),
    })
}

fn lit(g: &Body, n: Node) -> Kind {
    Kind::literal(g.constant_value(n))
}

fn structural(g: &mut Scope, op: &Op, ty: &Type) -> Option<Node> {
    let known = |n| g.constant_value(n).is_some();
    let finite = |n| g.annotation(n).is_finite();
    let (plan, args): (_, &[Node]) = match *op {
        Op::Pick {
            index,
            items: ref arms,
        }
        | Op::Switch { index, ref arms } => {
            let fact = Fact::Indexed {
                known: known(index),
                uniform: arms.iter().all(|a| *a == arms[0]),
            };
            return match (fact.plan(), op) {
                (Plan::Chosen, Op::Pick { .. }) => {
                    let index = as_int(g.constant_value(index)?)?;
                    Some(arms[donder_language::sampling::clamp_array_index(index, arms.len())])
                }
                (Plan::Chosen, _) => Some(chosen(g, index, arms, g.constant_value(index)?)),
                (Plan::Head, _) => Some(arms[0]),
                (Plan::Keep, _) => None,
                _ => unreachable!("indexed choice"),
            };
        }
        Op::Unary(op, a) => (
            Fact::UnaryForm {
                op: op.into(),
                input: Kind::of(g, a),
                known: known(a),
            }
            .plan(),
            &[a],
        ),
        Op::Binary(op, a, b) => (
            Fact::BinaryForm {
                op: op.into(),
                ty: g.ty(a).into(),
                result: ty.into(),
                a: lit(g, a),
                b: lit(g, b),
                same: a == b,
                finite_a: finite(a),
                finite_b: finite(b),
                known: known(a) && known(b),
            }
            .plan(),
            &[a, b],
        ),
        Op::Ternary(op, a, b, c) => (
            Fact::TernaryForm {
                op: op.into(),
                same: a == b,
                last: lit(g, c),
                finite_a: finite(a),
                finite_b: finite(b),
                finite_c: finite(c),
                known: known(a) && known(b) && known(c),
            }
            .plan(),
            &[a, b, c],
        ),
        Op::Select(test, yes, no) => {
            let branch = Fact::Branch {
                test: Kind::of(g, test),
                same: yes == no,
                yes: lit(g, yes),
                no: lit(g, no),
            }
            .plan();
            let plan = match branch {
                Plan::Keep => nested(g, test, yes, no).plan(),
                _ => branch,
            };
            (plan, &[test, yes, no])
        }
        _ => return None,
    };
    let plan = match (plan, op) {
        (Plan::Evaluate, _) => {
            let get = |n| g.constant_value(n);
            let value = match *op {
                Op::Unary(op, a) => eval::unary(op, get(a)?)?,
                Op::Binary(op, a, b) => eval::binary(op, get(a)?, get(b)?, ty)?,
                Op::Ternary(op, a, b, c) => eval::ternary(op, get(a)?, get(b)?, get(c)?)?,
                _ => unreachable!("scalar evaluation"),
            };
            return Some(g.typed_constant(value, ty.clone()));
        }
        (Plan::CheckDefault, &Op::Binary(_, a, b)) => Fact::DefaultValue {
            matches: value_or_missing(g, a, b),
        }
        .plan(),
        (Plan::CheckClamp, &Op::Binary(op, a, b)) => return clamp(g, op, a, b),
        (Plan::CheckRoot, &Op::Binary(op, a, b)) => return root(g, op, a, b),
        (Plan::CheckDivisor, &Op::Binary(_, a, b)) => Fact::Divisor {
            literal: known(b),
            normal_inverse: reciprocal(g.constant_value(b)).is_some(),
            ty: g.ty(b).into(),
            playback: g.domain(b).stage() > 0,
            away_from_zero: g.annotation(b).min >= f64::from(f32::MIN_POSITIVE)
                || g.annotation(b).max <= -f64::from(f32::MIN_POSITIVE),
            earlier: varies_less(g, b, a),
        }
        .plan(),
        _ => plan,
    };
    match plan {
        Plan::Keep => None,
        expr => Some(expr.build(g, args)),
    }
}

fn nested(g: &Body, test: Node, yes: Node, no: Node) -> Fact {
    let varies = |arm| {
        (!g.domain(test).per_pixel() && g.domain(arm).per_pixel())
            || (g.loops_of(test).is_empty() && !g.loops_of(arm).is_empty())
    };
    let (then_value, else_value) = match *g.op(test) {
        Op::Select(_, a, b) => (lit(g, a), lit(g, b)),
        _ => (Kind::Other, Kind::Other),
    };
    let same = |node| matches!(*g.op(node),Op::Select(inner,..) if inner==test);
    Fact::Nested {
        test: Kind::of(g, test),
        varying: varies(yes) || varies(no),
        then_value,
        else_value,
        same_yes: same(yes),
        same_no: same(no),
    }
}

fn decided(g: &mut Scope, term: &super::Ground) -> Option<Node> {
    let op = term.op();
    let ty = term.ty();
    // A bound comparison produces a Boolean. Only request its proofs
    // for an operation of that result type.
    if *ty == Type::Bool
        && let Op::Binary(binary, a, b) = *op
    {
        let (x, y) = (compared(g, a), compared(g, b));
        let facts = Fact::Bounds {
            op: binary.into(),
            finite: x.is_finite() && y.is_finite(),
            lt: x.max < y.min,
            le: x.max <= y.min,
            gt: x.min > y.max,
            ge: x.min >= y.max,
            equal: x.single().is_some() && x == y,
        };
        match facts.plan() {
            Plan::Keep => {}
            expr => return Some(expr.build(g, &[])),
        }
    }
    let single = term.annotation().single()?;
    let fact = Fact::PointRange { ty: ty.into() };
    match (fact.plan(), ty) {
        (Plan::Keep, _) => None,
        (Plan::Singleton, Type::Float) => Some(g.float(single as f32)),
        (Plan::Singleton, Type::Int) => Some(g.int(single as i32)),
        _ => unreachable!("singleton type"),
    }
}

/// `node`'s range for a comparison. Float arithmetic rounds to 32 bits after
/// every operation, which the range, kept in 64, does not; a margin covers it.
fn compared(graph: &Body, node: Node) -> Interval {
    let range = graph.annotation(node);
    // x - floor(x) can round up to 1 but cannot cross either endpoint.
    // Keep the missing bit so comparisons still require a present operand.
    if matches!(*graph.op(node), Op::Binary(Binary::Subtract,a,b)
        if matches!(*graph.op(b), Op::Unary(Unary::Floor,x) if x==a))
    {
        return range;
    }
    let rounds = matches!(graph.ty(node), Type::Float)
        && matches!(
            graph.op(node),
            Op::Binary(..) | Op::Ternary(..) | Op::Unary(Unary::Sqrt, _)
        );
    if rounds { range.widened() } else { range }
}

fn clamp(g: &mut Scope, op: Binary, a: Node, b: Node) -> Option<Node> {
    for (index, bound) in [(a, b), (b, a)] {
        if let Op::LoopIndex(id) = *g.op(index)
            && let Some(Value::Int(limit)) = g.constant_value(bound)
        {
            let data = g.loop_(id);
            let fact = Fact::ClampIndex {
                op: op.into(),
                upper: matches!(g.constant_value(data.end), Some(Value::Int(end)) if *end <= limit.saturating_add(1)),
                lower: matches!(g.constant_value(data.start), Some(Value::Int(start)) if start >= limit),
            };
            if let expr @ Plan::A = fact.plan() {
                return Some(expr.build(g, &[index]));
            }
        }
    }
    None
}

fn root(g: &mut Scope, op: Binary, a: Node, b: Node) -> Option<Node> {
    let fact = Fact::RootComparison {
        op: op.into(),
        left: Kind::of(g, a),
        right: Kind::of(g, b),
    };
    let plan = fact.plan();
    let Plan::CompareRoot(x, r, compare) = plan else {
        return None;
    };
    let x = x.build(g, &[a, b]);
    let r = r.build(g, &[a, b]);
    let proof = Fact::Radicand {
        bound: g.ty(r).into(),
        nonnegative: g.annotation(x).min >= 0.0,
    };
    let plan = proof.plan();
    let Plan::CheckSquare(square) = plan else {
        return None;
    };
    let square = square.build(g, &[r]);
    let Plan::Binary(op, ..) = &**compare else {
        unreachable!("binary comparison")
    };
    let fact = Fact::Square {
        op: (*op).into(),
        finite: g.annotation(square).is_finite(),
        nonnegative: g.annotation(r).min >= 0.0,
        earlier: varies_less(g, r, x),
    };
    match fact.plan() {
        Plan::Keep => None,
        expr => {
            let rhs = expr.build(g, &[r, square]);
            Some(compare.build(g, &[x, rhs]))
        }
    }
}

/// Whether `node` is computed in an earlier stage than `other`, inside no
/// reduction `other` is not inside.
fn varies_less(graph: &Body, node: Node, other: Node) -> bool {
    graph.domain(node).stage() < graph.domain(other).stage()
        && graph.loops_of(other).covers(graph.loops_of(node))
}

/// Whether every choice `node` makes is `value` or a missing (NaN) float.
fn value_or_missing(graph: &Body, node: Node, value: Node) -> bool {
    node == value
        || graph
            .constant_value(node)
            .and_then(as_float)
            .is_some_and(f32::is_nan)
        || matches!(*graph.op(node), Op::Select(_, yes, no)
            if value_or_missing(graph, yes, value) && value_or_missing(graph, no, value))
}

fn reduction(g: &mut Scope, id: LoopId) -> Option<Node> {
    let data = g.loop_(id).clone();
    let ty = g.ty(data.body).clone();
    let seed = |g: &mut Scope| {
        data.default.unwrap_or_else(|| {
            g.constant(
                eval::reduce_identity(data.reducer, &ty)
                    .unwrap_or_else(|| unreachable!("checked reduction type")),
            )
        })
    };
    let header = Fact::Loop {
        reducer: data.reducer.into(),
        filter: data.filter.map_or(Kind::Other, |n| lit(g, n)),
    };
    let empty = match header.plan() {
        Plan::Keep => return None,
        Plan::Seed => return Some(seed(g)),
        Plan::CheckBody(empty) => empty.build(g, &[data.start, data.end]),
        _ => unreachable!("loop header"),
    };
    let fact = Fact::FoldLoop {
        reducer: data.reducer.into(),
        empty: g.constant_value(empty).and_then(as_bool) == Some(true),
        identity: eval::reduce_identity(data.reducer, &ty)
            .zip(g.constant_value(data.body))
            .is_some_and(|(identity, body)| identity.same(body)),
        invariant: data
            .parts()
            .filter(|&p| Some(p) != data.default)
            .all(|p| !g.loops_of(p).contains(id)),
        ty: (&ty).into(),
    };
    match fact.plan() {
        Plan::Keep => None,
        Plan::Seed => Some(seed(g)),
        Plan::Invariant(result) => {
            let present = Fact::Contribution {
                filtered: data.filter.is_some(),
            }
            .plan();
            let contributes = present.build(g, &[empty, data.filter.unwrap_or(empty)]);
            let identity = seed(g);
            Some(result.build(g, &[contributes, data.body, identity]))
        }
        expr => Some(expr.build(g, &[empty, data.body])),
    }
}

/// Literals and computed tables have no resource handle. Push length
/// and indexing through choices involving either, so only the resulting
/// values need a common representation.
fn has_local_array(graph: &Body, node: Node) -> bool {
    match *graph.op(node) {
        Op::Items(_) => true,
        Op::Reduce(id) => graph.loop_(id).reducer.tabulates(),
        Op::Select(_, yes, no) => has_local_array(graph, yes) || has_local_array(graph, no),
        Op::Switch { ref arms, .. } => arms.iter().any(|&arm| has_local_array(graph, arm)),
        _ => false,
    }
}

pub(crate) fn graph(params: Vec<donder_language::ir::Param>, inputs: u32) -> Scope {
    Scope::with_rewrite(params, inputs, simplify)
}
fn simplify(graph: &mut Scope, term: &super::Ground) -> Option<Node> {
    let op = term.op();
    if let Some(other) = canonical(graph, op) {
        return Some(other);
    }
    if let Op::Reduce(id) = *op {
        return finish(graph, id);
    }
    if !matches!(
        op,
        Op::Unary(..)
            | Op::Binary(..)
            | Op::Ternary(..)
            | Op::Select(..)
            | Op::Switch { .. }
            | Op::Pick { .. }
    ) {
        return None;
    }
    if let Some(node) = legalize(graph, op) {
        return Some(node);
    }
    graph.analyze(term);
    structural(graph, op, term.ty()).or_else(|| decided(graph, term))
}

/// A center tap proves a nonempty sum only under the exact neighborhood
/// predicate. Record the fact for the range judgment before normalizing.
fn finish(graph: &mut Scope, id: LoopId) -> Option<Node> {
    let data = graph.loop_(id);
    let index = data.index;
    let check = Fact::CheckCenter {
        reducer: data.reducer.into(),
        ty: graph.ty(data.body).into(),
        filtered: data.filter.is_some(),
    };
    if check.admitted() && data.filter.is_some_and(|f| f == graph.present(index)) {
        graph.mark_center(id);
    }
    reduction(graph, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_interns_both_operand_orders() {
        let mut source = Graph::new(Vec::new(), 0);
        let x = source.add(Op::Context(Context::PixelIndex));
        let zero = source.int(0);
        let sum = source.binary(Binary::Add, zero, x);
        assert_ne!(sum, x);
        assert_eq!(source.op(sum), &Op::Binary(Binary::Add, zero, x));

        let mut g = crate::optimize::normalize::graph(Vec::new(), 0);
        let x = g.add(Op::Context(Context::PixelIndex));
        let zero = g.int(0);
        assert_eq!(g.binary(Binary::Add, zero, x), x);
        for (a, b) in [(x, zero), (zero, x)] {
            assert_eq!(g.binary(Binary::Add, a, b), x);
            assert_eq!(g.lookup(&Op::Binary(Binary::Add, a, b)), Some(x));
        }
        let closed = g.close();
        assert_eq!(closed.nodes().len(), 2);
        assert!(closed.is_closed());
    }
}
