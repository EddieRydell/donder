//! Source-level checks for fixed audio settings and potentially missing numbers.
use donder_language::{
    scalar::{self, Binary, Context, Ternary, Unary},
    surface::expressions::{Expressions, Node, Op},
    values::Type,
    values::Value,
};

pub(crate) fn constant(g: &Expressions, node: Node) -> Option<Value> {
    let mut values = Vec::<Option<Value>>::new();
    for n in g.nodes().take(node.index() + 1) {
        let get = |x: Node| values[x.index()].as_ref();
        let value = (|| match *g.result_op(n) {
            Op::Constant(ref c) => Some(c.value.clone()),
            Op::Unary(o, a) => scalar::unary(o, get(a)?),
            Op::Binary(o, a, b) => scalar::binary(o, get(a)?, get(b)?, g.ty(n)),
            Op::Ternary(o, a, b, c) => scalar::ternary(o, get(a)?, get(b)?, get(c)?),
            Op::Select(c, a, b) => get(if scalar::as_bool(get(c)?)? { a } else { b }).cloned(),
            _ => None,
        })();
        values.push(value)
    }
    values.pop().flatten()
}
pub(crate) fn present(g: &Expressions, node: Node, assumed: &[Node]) -> bool {
    let mut known = Vec::new();
    for n in g.nodes().take(node.index() + 1) {
        let has = |x: Node| known[x.index()];
        let ok = assumed.contains(&n)
            || *g.ty(n) == Type::Int
            || match *g.op(n) {
                Op::Constant(ref c) => !matches!(c.value,Value::Float(f) if !f.is_finite()),
                Op::Param(i) => g.params()[i as usize].range.is_some(),
                Op::Context(c) => c != Context::FrameRate,
                Op::Call { body, .. } => has(body),
                Op::Unary(Unary::IntToFloat, _) => true,
                Op::Unary(
                    Unary::Sin
                    | Unary::Cos
                    | Unary::Floor
                    | Unary::Ceil
                    | Unary::Round
                    | Unary::Abs
                    | Unary::Negate
                    | Unary::Smoothstep
                    | Unary::Rand
                    | Unary::Intensity
                    | Unary::Red
                    | Unary::Green
                    | Unary::Blue,
                    a,
                ) => has(a),
                Op::Binary(Binary::ValueOr, a, b) => has(a) || has(b),
                Op::Binary(
                    Binary::Add | Binary::Subtract | Binary::Multiply | Binary::Min | Binary::Max,
                    a,
                    b,
                ) => has(a) && has(b),
                Op::Binary(Binary::Divide | Binary::Remainder, a, b) => {
                    has(a)
                        && match g.result_op(b) {
                            Op::Constant(c) => matches!(c.value,Value::Float(v) if v!=0.0),
                            Op::Param(i) => g.params()[*i as usize]
                                .range
                                .is_some_and(|(lo, hi)| lo > 0.0 || hi < 0.0),
                            _ => false,
                        }
                }
                Op::Ternary(Ternary::Clamp | Ternary::Rgb | Ternary::Mix, a, b, c) => {
                    has(a) && has(b) && has(c)
                }
                Op::Select(_, a, b) => has(a) && has(b),
                Op::Switch { ref arms, .. } => arms.iter().copied().all(has),
                _ => false,
            };
        known.push(ok);
    }
    known[node.index()]
}
