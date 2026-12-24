//! Typed egglog terms, directed normalization and equality saturation.
//! The VM consumes immutable bodies chosen by additive extraction.
mod affine;
mod compact;
mod cull;
pub(crate) mod directed;
pub(crate) mod extract;
mod fixed;
pub(crate) mod normalize;
mod primitives;
mod realize;
pub(crate) mod rebuild;
mod saturate;
mod stencil;
mod substitution;
mod support;
mod terms;
pub(crate) use terms::{Ground, Scope};

pub(crate) use fixed::{Projection, Projections, frontier};
#[cfg(any(test, feature = "tooling"))]
pub(crate) use realize::implementations;
pub(crate) use saturate::solve;
pub(crate) use substitution::Pattern;
#[cfg(test)]
pub(crate) use substitution::Scalar;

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
