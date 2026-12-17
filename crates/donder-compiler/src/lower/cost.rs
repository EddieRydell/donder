//! Local scheduling before register allocation. Price the shared DAG
//! terms once in their exclusive region. A region can subsequently run
//! once, once per strip or once per iteration. These are structural
//! tie-breaks for schedules whose work vectors are incomparable.
use crate::work::Work;
use donder_language::ir::{Binary, Graph, Node, Op, Ternary, Unary};
use donder_runtime_types::{
    Type,
    bytecode::{Bank, Instruction, STRIP, Slot},
};

#[derive(Clone, Copy, Default)]
pub(super) struct Terms {
    scalar: u32,
    row: u32,
    channels: u32,
    ordered: bool,
    expensive: bool,
}

impl std::ops::AddAssign for Terms {
    fn add_assign(&mut self, rhs: Self) {
        self.scalar += rhs.scalar;
        self.row += rhs.row;
        self.channels += rhs.channels;
        self.ordered |= rhs.ordered;
        self.expensive |= rhs.expensive
    }
}

impl Terms {
    pub(super) fn of(g: &Graph, n: Node) -> Self {
        let op = g.op(n);
        let row = g.domain(n).per_pixel();
        let channels = if g.ty(n) == &Type::Color
            && matches!(
                op,
                Op::Binary(
                    Binary::Add
                        | Binary::Subtract
                        | Binary::Multiply
                        | Binary::Divide
                        | Binary::Entry,
                    ..
                ) | Op::Select(..)
                    | Op::Ternary(Ternary::Mix, ..)
            ) {
            3
        } else {
            1
        };
        Self {
            scalar: u32::from(!row),
            row: u32::from(row),
            channels: if row { channels } else { 0 },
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
    fn work(self, lanes: u64) -> Work {
        Work {
            dispatches: u64::from(self.scalar + self.row),
            scalar_ops: self.scalar.into(),
            lane_ops: u64::from(self.channels) * lanes,
            runs: self.channels.into(),
            ..Work::default()
        }
    }
    pub(super) fn eager(self, per_pixel: bool) -> bool {
        // A varying branch walks the selection twice. Admit at most
        // that much speculative pointwise work. Never speculate effects.
        let full = self.work(STRIP as u64);
        !self.ordered
            && !self.expensive
            && if per_pixel {
                full.lane_ops + full.scalar_ops * STRIP as u64 <= 2 * STRIP as u64
            } else {
                full.dispatches == 0
            }
    }
    pub(super) fn store(self, outputs: usize, stencil: bool) -> bool {
        // Compare dispatches per index on a four-strip reference target.
        // A stencil consumes table rows directly, without lookup opcodes.
        let compute = self.work(1);
        let mut table = compute;
        if !stencil {
            table.dispatches += 4 * outputs as u64
        }
        outputs > 0 && (stencil || table.dispatches < compute.repeated(4).dispatches)
    }
}

pub(super) fn affine(before: usize, after: usize) -> bool {
    let row = |n| {
        Terms {
            row: n as u32,
            channels: n as u32,
            ..Terms::default()
        }
        .work(STRIP as u64)
    };
    let (a, b) = (row(before), row(after));
    a.contains(b) && a != b
}

/// A batch replaces span scalar dispatches per term with one dispatch
/// plus setup of the index sequence and its result.
pub(super) fn batch(g: &Graph, terms: &[Node], span: usize) -> bool {
    let mut body = Terms::default();
    for &n in terms {
        body += Terms::of(g, n)
    }
    let scalar = body.work(1);
    !body.ordered && scalar.repeated(span as u64).dispatches > scalar.dispatches + 2
}

/// Compare saved run visits to input and output permutations on a
/// half-full strip with sixteen runs. Playback knows the real run count.
pub(super) fn pack(code: &[Instruction], bank: Bank, value: Slot) -> Option<Instruction> {
    use donder_runtime_types::bytecode::{Access, SlotKind};
    if code.len() < 16 || !matches!(bank, Bank::Float | Bank::Color) || value.is_scalar() {
        return None;
    }
    let mut inputs = [Slot::NONE; 6];
    let mut count = 0;
    let mut writes = std::collections::HashSet::new();
    let mut work = Work::default();
    for op in code {
        if !matches!(
            op,
            Instruction::FloatUnary { .. }
                | Instruction::FloatBinary { .. }
                | Instruction::Mix { .. }
        ) {
            return None;
        }
        work += Work::dispatch(op, 64, 16);
        let mut valid = true;
        op.clone().visit_slots(&mut |ty, slot, access| {
            if slot.is_scalar() {
                return;
            }
            if access == Access::Write {
                writes.insert((ty, *slot));
            } else if !writes.contains(&(ty, *slot)) && !inputs.contains(slot) {
                if ty != Bank::Float
                    || !matches!(slot.kind(), SlotKind::Row(_))
                    || count == inputs.len()
                {
                    valid = false;
                } else {
                    inputs[count] = *slot;
                    count += 1;
                }
            }
        });
        if !valid {
            return None;
        }
    }
    let channels = if bank == Bank::Color { 3 } else { 1 };
    let permutation = ((2 * count + channels) * 64) as u64;
    if !writes.contains(&(bank, value)) || work.runs - work.runs / 16 <= permutation {
        return None;
    }
    Some(Instruction::Pack {
        rows: inputs,
        restore: 0,
        bank,
        value,
        len: u16::try_from(code.len()).ok()?,
    })
}
