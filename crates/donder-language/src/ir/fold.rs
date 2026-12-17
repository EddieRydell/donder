//! Construction-time simplification. Every rewrite preserves the value of the
//! expression, except where the float policy allows: real-number algebra may
//! change rounding and signed zero, but never hides a missing (NaN) value.
//! Value ranges (see [`super::interval`]) fold what they decide: a number they
//! pin to one value, and a comparison every value in them agrees on.
use super::eval::{self, as_bool, as_color, as_float, as_int};
use super::interval::{self, Interval};
use super::{Binary, Context, Graph, LoopId, Node, Op, Reducer, Ternary, Unary, chosen};
use donder_runtime_types::Color;
use donder_runtime_types::bytecode::{Edges, SignalPixel};
use donder_runtime_types::{Type, Value};

/// Commutative operations put a constant operand last and otherwise order
/// their operands, so equal expressions intern to one node.
pub(super) fn canonical(graph: &Graph, op: Op) -> Op {
    match op {
        Op::Binary(binary, a, b) if binary.commutative() && graph.ty(a) == graph.ty(b) => {
            let a_constant = graph.constant_value(a).is_some();
            let b_constant = graph.constant_value(b).is_some();
            if (a_constant && !b_constant) || (a_constant == b_constant && b < a) {
                Op::Binary(binary, b, a)
            } else {
                Op::Binary(binary, a, b)
            }
        }
        // A read at the current pixel's index plus an offset is shifted.
        Op::Read {
            input,
            pixel: SignalPixel::Local(index),
        } => match *graph.op(index) {
            Op::Binary(Binary::Add, a, b)
                if matches!(graph.op(a), Op::Context(Context::PixelIndex)) =>
            {
                Op::Read {
                    input,
                    pixel: SignalPixel::Shifted(b, Edges::Skip),
                }
            }
            Op::Binary(Binary::Add, a, b)
                if matches!(graph.op(b), Op::Context(Context::PixelIndex)) =>
            {
                Op::Read {
                    input,
                    pixel: SignalPixel::Shifted(a, Edges::Skip),
                }
            }
            _ => Op::Read {
                input,
                pixel: SignalPixel::Local(index),
            },
        },
        op => op,
    }
}

pub(super) fn simplify(graph: &mut Graph, op: &Op, ty: &Type) -> Option<Node> {
    structural(graph, op, ty).or_else(|| decided(graph, op, ty))
}

fn structural(graph: &mut Graph, op: &Op, ty: &Type) -> Option<Node> {
    match *op {
        Op::Pick { index, ref items } => match graph.constant_value(index).and_then(as_int) {
            Some(index) => {
                Some(items[donder_runtime_types::sampling::clamp_array_index(index, items.len())])
            }
            None if items.iter().all(|item| *item == items[0]) => Some(items[0]),
            None => None,
        },
        Op::Unary(unary, a) => simplify_unary(graph, unary, a, ty),
        Op::Binary(binary, a, b) => simplify_binary(graph, binary, a, b, ty),
        // Zero value is black for every hue and saturation, even NaN.
        Op::Ternary(Ternary::Hsv, _, _, c)
            if graph.constant_value(c).and_then(as_float) == Some(0.0) =>
        {
            Some(graph.color(Color::BLACK))
        }
        // A value mixed with itself is itself for every finite weight.
        Op::Ternary(Ternary::Mix, a, b, weight)
            if a == b
                && (*graph.ty(a) == Type::Color || graph.interval(a).is_finite())
                && graph.interval(weight).is_finite() =>
        {
            Some(a)
        }
        Op::Ternary(ternary, a, b, c) => {
            let values = (
                graph.constant_value(a)?.clone(),
                graph.constant_value(b)?.clone(),
                graph.constant_value(c)?.clone(),
            );
            let value = eval::ternary(ternary, &values.0, &values.1, &values.2)?;
            Some(graph.typed_constant(value, ty.clone()))
        }
        Op::Select(condition, yes, no) => simplify_select(graph, condition, yes, no),
        // A known option takes its arm; arms all equal are the value.
        Op::Switch { index, ref arms } => match graph.constant_value(index) {
            Some(value) => Some(chosen(graph, index, arms, value)),
            None => arms.iter().all(|arm| *arm == arms[0]).then_some(arms[0]),
        },
        _ => None,
    }
}

/// A number its operands' ranges pin to one value, or a comparison they
/// decide.
fn decided(graph: &mut Graph, op: &Op, ty: &Type) -> Option<Node> {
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
    if let Op::Binary(binary, a, b) = *op {
        let (left, right) = (compared(graph, a), compared(graph, b));
        if let Some(value) = compare(binary, left, right) {
            return Some(graph.bool(value));
        }
    }
    let value = interval::recorded(graph, op).single()?;
    match ty {
        Type::Float => Some(graph.float(value as f32)),
        Type::Int => Some(graph.int(value as i32)),
        _ => None,
    }
}

/// `node`'s range for a comparison. Float arithmetic rounds to 32 bits after
/// every operation, which the range, kept in 64, does not; a margin covers it.
fn compared(graph: &Graph, node: Node) -> Interval {
    let range = graph.interval(node);
    let rounds = matches!(graph.ty(node), Type::Float)
        && matches!(
            graph.op(node),
            Op::Binary(..) | Op::Ternary(..) | Op::Unary(Unary::Sqrt, _)
        );
    if rounds { range.widened() } else { range }
}

/// The result of comparison `op` for every pair of values the ranges hold, if
/// they agree. NaN compares false, so neither side may be NaN.
fn compare(op: Binary, left: Interval, right: Interval) -> Option<bool> {
    use Binary::*;
    if !(left.is_number() && right.is_number()) {
        return None;
    }
    let less = |a: Interval, b: Interval| {
        if a.max < b.min {
            Some(true)
        } else if a.min >= b.max {
            Some(false)
        } else {
            None
        }
    };
    let less_equal = |a: Interval, b: Interval| {
        if a.max <= b.min {
            Some(true)
        } else if a.min > b.max {
            Some(false)
        } else {
            None
        }
    };
    match op {
        Less => less(left, right),
        LessEqual => less_equal(left, right),
        Greater => less(right, left),
        GreaterEqual => less_equal(right, left),
        Equal | NotEqual => {
            let equal = if left.max < right.min || right.max < left.min {
                Some(false)
            } else {
                (left.single().is_some() && left == right).then_some(true)
            };
            equal.map(|equal| equal == (op == Equal))
        }
        _ => None,
    }
}

fn simplify_unary(graph: &mut Graph, op: Unary, a: Node, ty: &Type) -> Option<Node> {
    // The length of a literal, or of a choice between arrays, is fixed per arm.
    if op == Unary::Len {
        match graph.op(a).clone() {
            Op::Items(items) => return Some(graph.int(items.len() as i32)),
            Op::Reduce(id) if graph.loop_(id).reducer.tabulates() => {
                return Some(table_len(graph, id));
            }
            Op::Select(condition, yes, no) if is_items(graph, yes) || is_items(graph, no) => {
                let (yes, no) = (graph.unary(op, yes), graph.unary(op, no));
                return Some(graph.select(condition, yes, no));
            }
            Op::Switch { index, arms } if arms.iter().any(|&arm| is_items(graph, arm)) => {
                let arms = arms.iter().map(|&arm| graph.unary(op, arm)).collect();
                return Some(graph.switch(index, arms));
            }
            _ => {}
        }
    }
    if let Some(value) = graph.constant_value(a) {
        let value = eval::unary(op, value)?;
        return Some(graph.typed_constant(value, ty.clone()));
    }
    match (op, graph.op(a)) {
        (Unary::Not, Op::Unary(Unary::Not, inner)) => Some(*inner),
        (Unary::Negate, Op::Unary(Unary::Negate, inner)) => Some(*inner),
        _ => None,
    }
}

fn simplify_binary(graph: &mut Graph, op: Binary, a: Node, b: Node, ty: &Type) -> Option<Node> {
    use Binary::*;
    let left = graph.constant_value(a).cloned();
    let right = graph.constant_value(b).cloned();
    if let (Some(left), Some(right)) = (&left, &right) {
        let value = eval::binary(op, left, right, ty)?;
        return Some(graph.typed_constant(value, ty.clone()));
    }
    let float = |value: &Option<Value>| value.as_ref().and_then(as_float);
    let int = |value: &Option<Value>| value.as_ref().and_then(as_int);
    let color = |value: &Option<Value>| value.as_ref().and_then(as_color);
    let black = Some(Color::BLACK);
    // Indexing a literal picks one of its items.
    if op == Index {
        match graph.op(a).clone() {
            Op::Items(items) => return Some(graph.add(Op::Pick { index: b, items })),
            Op::Reduce(id) if graph.loop_(id).reducer.tabulates() => {
                return Some(table_index(graph, id, a, b, ty));
            }
            Op::Select(condition, yes, no) if is_items(graph, yes) || is_items(graph, no) => {
                let (yes, no) = (graph.binary(op, yes, b), graph.binary(op, no, b));
                return Some(graph.select(condition, yes, no));
            }
            Op::Switch { index, arms } if arms.iter().any(|&arm| is_items(graph, arm)) => {
                let arms = arms.iter().map(|&arm| graph.binary(op, arm, b)).collect();
                return Some(graph.switch(index, arms));
            }
            _ => {}
        }
    }
    match op {
        Add if float(&right) == Some(0.0) => Some(a),
        Subtract if float(&right) == Some(0.0) => Some(a),
        Multiply | Divide if float(&right) == Some(1.0) => Some(a),
        // Division by a constant multiplies by its reciprocal.
        Divide if float(&right).is_some() => {
            let divisor = float(&right)?;
            let inverse = 1.0 / divisor;
            (divisor.is_finite() && divisor != 0.0 && inverse.is_normal()).then(|| {
                let inverse = graph.float(inverse);
                graph.binary(Multiply, a, inverse)
            })
        }
        // Division by a playback-time float that varies less than the
        // dividend multiplies by its reciprocal, computed where the divisor
        // is. Preparation gives a fixed divisor its reciprocal.
        Divide
            if *graph.ty(b) == Type::Float
                && graph.domain(b).stage() > 0
                && varies_less(graph, b, a) =>
        {
            let one = graph.float(1.0);
            let inverse = graph.binary(Divide, one, b);
            Some(graph.binary(Multiply, a, inverse))
        }
        Add | Subtract if int(&right) == Some(0) => Some(a),
        Multiply | Divide if int(&right) == Some(1) && *ty == Type::Int => Some(a),
        Min | Max if a == b => Some(a),
        // A clamp around an index already bounded by a literal loop is
        // redundant. Keep either bound whose proof depends on float rounding.
        Min | Max if *ty == Type::Int => {
            for (x, bound) in [(a, b), (b, a)] {
                if let Op::LoopIndex(id) = *graph.op(x)
                    && let Some(Value::Int(limit)) = graph.constant_value(bound)
                {
                    let data = graph.loop_(id);
                    let edge = if op == Min { data.end } else { data.start };
                    if let Some(Value::Int(value)) = graph.constant_value(edge)
                        && (if op == Min {
                            *value <= limit.saturating_add(1)
                        } else {
                            value >= limit
                        })
                    {
                        return Some(x);
                    }
                }
            }
            None
        }
        Equal | NotEqual if a == b && !matches!(graph.ty(a), Type::Float) => {
            Some(graph.bool(op == Equal))
        }
        Add | Max if color(&right) == black => Some(a),
        // A color scaled or multiplied by black, or black scaled.
        Multiply if color(&left) == black => Some(a),
        Multiply if color(&right) == black => Some(b),
        Multiply if float(&right) == Some(0.0) && *graph.ty(a) == Type::Color => {
            Some(graph.color(Color::BLACK))
        }
        Power if float(&right) == Some(1.0) => Some(a),
        // A value or missing, else that value, is the value.
        ValueOr if value_or_missing(graph, a, b) => Some(b),
        Less | LessEqual | Greater | GreaterEqual => squared_compare(graph, op, a, b),
        _ => None,
    }
}

/// A square root of a radicand that is never negative, compared with a
/// bound, compares the radicand with the bound's square, sparing the root:
/// `sqrt(q) <= r` is `q <= r * r`. A bound that may be negative squares to
/// what the root compares with the same way: no root is below a negative
/// bound, so it squares to missing for `<` and `<=` and to minus infinity for
/// `>` and `>=`. That choice is worth it only when the bound varies less than
/// the radicand.
fn squared_compare(graph: &mut Graph, op: Binary, a: Node, b: Node) -> Option<Node> {
    use Binary::*;
    let (radicand, bound, op) = match (graph.op(a), graph.op(b)) {
        (&Op::Unary(Unary::Sqrt, radicand), _) => (radicand, b, op),
        (_, &Op::Unary(Unary::Sqrt, radicand)) => {
            let mirrored = match op {
                Less => Greater,
                LessEqual => GreaterEqual,
                Greater => Less,
                _ => LessEqual,
            };
            (radicand, a, mirrored)
        }
        _ => return None,
    };
    if *graph.ty(bound) != Type::Float || graph.interval(radicand).min < 0.0 {
        return None;
    }
    let square = graph.binary(Multiply, bound, bound);
    if graph.interval(bound).min >= 0.0 {
        return Some(graph.binary(op, radicand, square));
    }
    if !varies_less(graph, bound, radicand) {
        return None;
    }
    let zero = graph.float(0.0);
    let missing = graph.float(f32::NAN);
    let below = match op {
        Less | LessEqual => missing,
        _ => {
            let negative = graph.binary(Less, bound, zero);
            let lowest = graph.float(f32::NEG_INFINITY);
            graph.select(negative, lowest, missing)
        }
    };
    let counts = graph.binary(GreaterEqual, bound, zero);
    let square = graph.select(counts, square, below);
    Some(graph.binary(op, radicand, square))
}

/// Whether `node` is computed in an earlier stage than `other`, inside no
/// reduction `other` is not inside.
fn varies_less(graph: &Graph, node: Node, other: Node) -> bool {
    graph.domain(node).stage() < graph.domain(other).stage()
        && graph.loops_of(other).covers(graph.loops_of(node))
}

/// Whether every choice `node` makes is `value` or a missing (NaN) float.
fn value_or_missing(graph: &Graph, node: Node, value: Node) -> bool {
    node == value
        || graph
            .constant_value(node)
            .and_then(as_float)
            .is_some_and(f32::is_nan)
        || matches!(*graph.op(node), Op::Select(_, yes, no)
            if value_or_missing(graph, yes, value) && value_or_missing(graph, no, value))
}

fn simplify_select(graph: &mut Graph, condition: Node, yes: Node, no: Node) -> Option<Node> {
    if let Some(value) = graph.constant_value(condition).and_then(as_bool) {
        return Some(if value { yes } else { no });
    }
    if yes == no {
        return Some(yes);
    }
    match (
        graph.constant_value(yes).and_then(as_bool),
        graph.constant_value(no).and_then(as_bool),
    ) {
        (Some(true), Some(false)) => return Some(condition),
        (Some(false), Some(true)) => return Some(graph.unary(Unary::Not, condition)),
        _ => {}
    }
    if let Op::Unary(Unary::Not, inner) = *graph.op(condition) {
        return Some(graph.select(inner, no, yes));
    }
    // A choice on `a && b` or `a || b` chooses on `a` first, so `b` is only
    // evaluated when it decides.
    if let Op::Select(first, then, otherwise) = *graph.op(condition) {
        let constant = |node| graph.constant_value(node).and_then(as_bool);
        let pick = |value: bool| if value { yes } else { no };
        match (constant(then), constant(otherwise)) {
            (_, Some(value)) => {
                let inner = graph.select(then, yes, no);
                return Some(graph.select(first, inner, pick(value)));
            }
            (Some(value), _) => {
                let inner = graph.select(otherwise, yes, no);
                return Some(graph.select(first, pick(value), inner));
            }
            _ => {}
        }
    }
    // A nested choice on the same condition already knows its outcome.
    if let Op::Select(inner, chosen, _) = *graph.op(yes)
        && inner == condition
    {
        return Some(graph.select(condition, chosen, no));
    }
    if let Op::Select(inner, _, chosen) = *graph.op(no)
        && inner == condition
    {
        return Some(graph.select(condition, yes, chosen));
    }
    None
}

/// A reduction that needs no loop: an empty range, an invariant body, or a
/// body that only contributes the identity.
/// Entries in table `id`: one per index, and one more for running sums.
fn table_len(graph: &mut Graph, id: LoopId) -> Node {
    let data = graph.loop_(id).clone();
    let count = graph.binary(Binary::Subtract, data.end, data.start);
    let zero = graph.int(0);
    let count = graph.binary(Binary::Max, count, zero);
    match data.reducer {
        Reducer::RunningSum => {
            let one = graph.int(1);
            graph.binary(Binary::Add, count, one)
        }
        _ => count,
    }
}

/// `table[index]`: the entry at the index clamped into the table, or the
/// item type's default for an empty table, as arrays index.
fn table_index(graph: &mut Graph, id: LoopId, table: Node, index: Node, ty: &Type) -> Node {
    let len = table_len(graph, id);
    let one = graph.int(1);
    let last = graph.binary(Binary::Subtract, len, one);
    let zero = graph.int(0);
    let below = graph.binary(Binary::Min, index, last);
    let clamped = graph.binary(Binary::Max, below, zero);
    let entry = graph.binary(Binary::Entry, table, clamped);
    let nonempty = graph.binary(Binary::Greater, len, zero);
    let default = graph.typed_constant(ty.default_value(), ty.clone());
    graph.select(nonempty, entry, default)
}

pub(super) fn reduction(graph: &mut Graph, id: LoopId) -> Option<Node> {
    let data = graph.loop_(id).clone();
    // A table is its entries; only playback computes them.
    if data.reducer.tabulates() {
        return None;
    }
    let ty = graph.ty(data.body).clone();
    let identity = |graph: &mut Graph| match data.default {
        Some(default) => default,
        None => {
            let value = eval::reduce_identity(data.reducer, &ty)
                .unwrap_or_else(|| unreachable!("checked reduction type"));
            graph.constant(value)
        }
    };
    let filter = data
        .filter
        .map(|filter| graph.constant_value(filter).and_then(as_bool));
    if filter == Some(Some(false)) {
        return Some(identity(graph));
    }
    let empty = graph.binary(Binary::LessEqual, data.end, data.start);
    if graph.constant_value(empty).and_then(as_bool) == Some(true) {
        return Some(identity(graph));
    }
    let body_identity = eval::reduce_identity(data.reducer, &ty)
        .zip(graph.constant_value(data.body).cloned())
        .is_some_and(|(identity, body)| identity.same(&body));
    if body_identity && matches!(data.reducer, Reducer::Max | Reducer::Min | Reducer::Sum) {
        return Some(identity(graph));
    }
    let invariant = data
        .parts()
        .filter(|&part| Some(part) != data.default)
        .all(|part| !graph.loops_of(part).contains(id));
    let idempotent = !matches!(data.reducer, Reducer::Sum);
    if !(invariant && idempotent) {
        return None;
    }
    // Every iteration contributes the same value: one is enough.
    let nonempty = graph.unary(Unary::Not, empty);
    let contributes = match (data.reducer, data.filter) {
        (Reducer::Any | Reducer::All, _) | (_, None) => nonempty,
        (_, Some(filter)) => graph.and(nonempty, filter),
    };
    Some(match data.reducer {
        Reducer::Any => graph.and(contributes, data.body),
        Reducer::All => {
            let empty = graph.unary(Unary::Not, contributes);
            graph.or(empty, data.body)
        }
        _ => {
            let identity = identity(graph);
            graph.select(contributes, data.body, identity)
        }
    })
}

/// An array literal, or a choice involving one.
fn is_items(graph: &Graph, node: Node) -> bool {
    match *graph.op(node) {
        Op::Items(_) => true,
        Op::Select(_, yes, no) => is_items(graph, yes) || is_items(graph, no),
        Op::Switch { ref arms, .. } => arms.iter().any(|&arm| is_items(graph, arm)),
        _ => false,
    }
}
