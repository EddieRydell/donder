//! First match between independent point and pixel domains. Keep the
//! original predicate intact unless both closed intervals are recognized.
use super::extract;
use donder_language::ir::{Binary, Graph, LoopId, Node, Op, Reducer, Unary};
use donder_runtime_types::{Type, Value, bytecode::STRIP};
use std::collections::HashSet;

pub(super) struct Search {
    pub(super) points: [Node; 2],
    pub(super) pixels: [Node; 2],
    pub(super) radii: [Node; 2],
    pub(super) terms: Vec<Node>,
    pub(super) inputs: Vec<Node>,
}

fn axis(g: &Graph, id: LoopId, test: Node) -> Option<(Node, Node, Node)> {
    let Op::Binary(Binary::LessEqual, abs, radius) = *g.op(test) else {
        return None;
    };
    let Op::Unary(Unary::Abs, delta) = *g.op(abs) else {
        return None;
    };
    let Op::Binary(Binary::Subtract, a, b) = *g.op(delta) else {
        return None;
    };
    let (p, x) = if g.domain(a).per_pixel() {
        (b, a)
    } else {
        (a, b)
    };
    (g.ty(delta) == &Type::Float
        && g.domain(x).per_pixel()
        && g.loops_of(x).is_empty()
        && !g.domain(radius).per_pixel()
        && g.loops_of(radius).is_empty()
        && !g.domain(p).per_pixel()
        && g.loops_of(p).only() == Some(id))
    .then_some((p, x, radius))
}

pub(super) fn find(g: &Graph, n: Node) -> Option<Search> {
    let Op::Reduce(id) = *g.op(n) else {
        return None;
    };
    let data = g.loop_(id);
    if data.reducer != Reducer::First
        || !g.loops_of(n).is_empty()
        || [data.body, data.start, data.end]
            .iter()
            .any(|&v| g.domain(v).per_pixel())
        || !matches!(g.ty(n), Type::Color | Type::Float | Type::Int | Type::Bool)
    {
        return None;
    }
    let (Some(Value::Int(start)), Some(Value::Int(end))) =
        (g.constant_value(data.start), g.constant_value(data.end))
    else {
        return None;
    };
    if end.saturating_sub(*start) <= STRIP as i32 {
        return None;
    }
    let Op::Select(first, second, no) = *g.op(data.filter?) else {
        return None;
    };
    if g.constant_value(no) != Some(&Value::Bool(false)) {
        return None;
    }
    let (px, x, dx) = axis(g, id, first)?;
    let (py, y, dy) = axis(g, id, second)?;
    // Topologically ordered union of the two pointwise producers.
    let mut terms = HashSet::new();
    let mut pending = vec![px, py];
    let mut inputs = Vec::new();
    while let Some(t) = pending.pop() {
        if t == data.index {
            continue;
        }
        if g.loops_of(t).is_empty() {
            inputs.push(t);
            continue;
        }
        if !terms.insert(t) {
            continue;
        }
        if !matches!(g.op(t), Op::Unary(..) | Op::Binary(..) | Op::Ternary(..))
            || !matches!(g.ty(t), Type::Float | Type::Int | Type::Bool)
        {
            return None;
        }
        pending.extend(g.op(t).operands());
    }
    let mut terms: Vec<_> = terms.into_iter().collect();
    terms.sort_unstable();
    extract::batch(g, &terms, STRIP).then_some(Search {
        points: [px, py],
        pixels: [x, y],
        radii: [dx, dy],
        terms,
        inputs,
    })
}
