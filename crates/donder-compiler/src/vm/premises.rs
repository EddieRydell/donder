//! Per-operation facts for strip masking and VM scheduling. The masking
//! rules live in optimize/strip.egg and extraction uses optimize/extract.egg.
use crate::vm::Selection;
use donder_language::ir::{Binary, Node, Op, Ternary, Unary};
use donder_language::values::Type;

#[derive(Clone, Copy, Default)]
pub(crate) struct Terms {
    width: u32,
    pub(crate) ordered: bool,
    pub(crate) expensive: bool,
}

impl std::ops::AddAssign for Terms {
    fn add_assign(&mut self, rhs: Self) {
        self.width += rhs.width;
        self.ordered |= rhs.ordered;
        self.expensive |= rhs.expensive
    }
}

fn channels(g: &Selection, n: Node) -> u32 {
    if *g.ty(n) == Type::Color
        && matches!(
            g.op(n),
            Op::Binary(
                Binary::Add
                    | Binary::Subtract
                    | Binary::Multiply
                    | Binary::Divide
                    | Binary::ValueOr
                    | Binary::Entry,
                ..
            ) | Op::Select(..)
                | Op::Ternary(Ternary::Mix, ..)
        )
    {
        3
    } else {
        1
    }
}

impl Terms {
    pub(crate) fn of(g: &Selection, n: Node) -> Self {
        let op = g.op(n);
        Self {
            width: if g.domain(n).per_pixel() {
                channels(g, n)
            } else {
                1
            },
            ordered: matches!(
                op,
                Op::Reduce(_) | Op::Read { .. } | Op::Scan { .. } | Op::Tap { .. }
            ),
            expensive: matches!(
                op,
                Op::Unary(Unary::Exp | Unary::Log | Unary::Tan, ..)
                    | Op::Binary(
                        Binary::Atan2
                            | Binary::Power
                            | Binary::GradientSample
                            | Binary::CurveIntegral,
                        ..
                    )
                    | Op::Ternary(
                        Ternary::Hsv
                            | Ternary::CurveFirstCrossing
                            | Ternary::CurveLastCrossing
                            | Ternary::TrackAt,
                        ..
                    )
                    | Op::Quaternary(..)
            ),
        }
    }
    pub(super) fn eager(self, per_pixel: bool) -> bool {
        !self.ordered && !self.expensive && self.width <= if per_pixel { 2 } else { 0 }
    }
}

pub(super) fn batch(g: &Selection, terms: &[Node], span: usize) -> bool {
    terms.len() * span > terms.len() + 2 && !terms.iter().any(|&n| Terms::of(g, n).ordered)
}
