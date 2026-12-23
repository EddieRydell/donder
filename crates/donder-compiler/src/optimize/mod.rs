//! Rebuild typed terms and extract equivalent bodies without scheduling them.
mod affine;
pub(crate) mod normalize;
mod realize;
pub(crate) mod rebuild;
mod recipe;
mod rules;
mod saturate;
pub(crate) use realize::alternatives;

/// The only scalar operation weights used by additive extraction.
pub(crate) fn node_weight(graph: &crate::semantics::Graph, n: donder_language::ir::Node) -> u128 {
    use donder_language::ir::{Binary, Op, Unary};
    let stage = match graph.domain(n).stage() {
        4 => 128,
        2 | 3 => 4,
        _ => 1,
    };
    let op = match graph.op(n) {
        Op::Unary(
            Unary::Sin | Unary::Cos | Unary::Tan | Unary::Exp | Unary::Log | Unary::Sqrt,
            _,
        )
        | Op::Binary(Binary::Power | Binary::Atan2, ..) => 16,
        _ => 1,
    };
    stage * op
}
