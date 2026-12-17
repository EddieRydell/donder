//! Marginal work in tenths of a host ns. Calibration lives in
//! donder-runtime/benches/calibration. Classes are proxies for similar
//! kernels. Keep policy (which schedule to try) separate from exact limits
//! (allocated bytes, slots and code checked by emission).
use donder_language::ir::{Binary, Graph, Node, Op, Ternary, Unary};
use donder_runtime_types::bytecode::{Bank, Instruction, STRIP, Slot};

#[derive(Clone, Copy, Default)]
pub(super) struct Work {
    dispatch: usize,
    lane: usize,
    run: usize,
    ordered: bool,
}

impl std::ops::AddAssign for Work {
    fn add_assign(&mut self, rhs: Self) {
        self.dispatch += rhs.dispatch;
        self.lane += rhs.lane;
        self.run += rhs.run;
        self.ordered |= rhs.ordered;
    }
}

impl Work {
    const BASIC: Self = Self::new(438, 1, 15);
    const TRIG: Self = Self::new(99, 14, 34);
    const SQRT: Self = Self::new(195, 10, 6);
    const POWER: Self = Self::new(699, 278, 0);
    const fn new(dispatch: usize, lane: usize, run: usize) -> Self {
        Self {
            dispatch,
            lane,
            run,
            ordered: false,
        }
    }
    pub(super) fn of(op: &Op) -> Self {
        match op {
            Op::Unary(Unary::Sin | Unary::Cos, ..) => Self::TRIG,
            Op::Unary(Unary::Sqrt, ..) => Self::SQRT,
            Op::Unary(Unary::Exp | Unary::Log | Unary::Tan, ..)
            | Op::Binary(Binary::Power | Binary::Atan2, ..)
            | Op::Ternary(
                Ternary::Hsv | Ternary::CurveFirstCrossing | Ternary::CurveLastCrossing,
                ..,
            ) => Self::POWER,
            Op::Reduce(_) | Op::Read { .. } | Op::Scan { .. } => Self {
                ordered: true,
                ..Self::BASIC
            },
            _ => Self::BASIC,
        }
    }

    fn instruction(op: &Instruction) -> Self {
        use donder_runtime_types::bytecode::{FloatBinary, FloatUnary};
        match op {
            Instruction::FloatUnary {
                op: FloatUnary::Sin | FloatUnary::Cos,
                ..
            } => Work::TRIG,
            Instruction::FloatUnary {
                op: FloatUnary::Sqrt,
                ..
            } => Work::SQRT,
            Instruction::FloatBinary {
                op: FloatBinary::Power,
                ..
            } => Work::POWER,
            _ => Work::BASIC,
        }
    }

    fn time(self, lanes: usize, runs: usize) -> usize {
        self.dispatch + self.lane * lanes + self.run * runs.saturating_sub(1)
    }

    pub(super) fn eager(self, per_pixel: bool) -> bool {
        // Budget two cheap passes for splitting and merging a selection.
        !self.ordered
            && self.time(STRIP, 1)
                <= if per_pixel {
                    2 * Self::BASIC.time(STRIP, 1)
                } else {
                    0
                }
    }

    pub(super) fn store(self, outputs: usize, stencil: bool) -> bool {
        // A field pays once plus a scalar lookup per strip and output.
        let scalar = self.time(1, 1);
        outputs > 0 && (stencil || 4 * scalar > scalar + 4 * outputs * Self::BASIC.time(1, 1))
    }
}

/// Compare one batch including iota setup against repeated dispatch.
pub(super) fn batch(g: &Graph, terms: &[Node], span: usize) -> bool {
    let mut work = Work::default();
    for &n in terms {
        work += Work::of(g.op(n));
    }
    !work.ordered && span * work.time(1, 1) > work.time(span, 1) + 2 * Work::BASIC.time(span, 1)
}

/// Compare sixteen runs against one dense run plus two permutations.
/// A model run contains four lanes. Charge each swapped float as a read
/// and a write in each direction. Exact fragmentation is known at playback.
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
        work += Work::instruction(op);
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
    let permutation = (2 * count + channels) * 2 * Work::BASIC.time(64, 1);
    if !writes.contains(&(bank, value)) || work.time(64, 16) <= work.time(64, 1) + permutation {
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

/// Static price of a query, one target and one full strip. A proxy for
/// relative savings, counting both arms once and ignoring loop trip counts.
pub(super) fn strip_cost(code: &donder_runtime_types::bytecode::BytecodeProgram) -> usize {
    use donder_runtime_types::bytecode::instructions;
    let price = |words, lanes| {
        instructions(words)
            .map(|op| Work::instruction(&op).time(lanes, 1))
            .sum::<usize>()
    };
    price(&code.code[..usize::from(code.target_end)], 1) + price(code.body(), STRIP)
}
