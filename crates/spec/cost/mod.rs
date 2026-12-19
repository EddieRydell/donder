//! Analytical work of the current strip interpreter. A unit is a VM event.
//! No timing constants, cache assumptions or conversions to bytes per second.
use donder_runtime_types::bytecode::{
    Access, Bank, BytecodeProgram, FloatBinary, FloatUnary, Instruction, SlotKind,
};

mod algebra;
pub(crate) mod function;
pub(crate) mod lifetimes;
pub(crate) mod standalone;
use crate::LowerError;
pub(crate) use algebra::Measure;
mod domain;
mod infer;
pub(crate) use infer::{LoopCost, Sections};
pub use infer::{Schedule, Strip};

/// Sequential programs share one scratch arena. Program image bytes are charged separately, once per identity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Storage {
    pub arena_words: usize,
    pub depth: u16,
    pub scans: u16,
}

impl Storage {
    pub fn of(p: &BytecodeProgram) -> Self {
        Self {
            arena_words: p.scalars.arena_words(p.rows),
            depth: p.depth,
            scans: p.scans,
        }
    }

    pub fn peak(self, other: Self) -> Self {
        Self {
            arena_words: self.arena_words.max(other.arena_words),
            depth: self.depth.max(other.depth),
            scans: self.scans.max(other.scans),
        }
    }

    pub fn fits(self, limit: Self) -> bool {
        self.peak(limit) == limit
    }
}

macro_rules! counters {
    ($($name:ident),*) => {
        /// Logical interpreter events, saturating independently. MAX in an
        /// upper bound means unknown or overflow. Channels count separately
        /// for slot traffic and channel-wise arithmetic.
        #[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
        pub struct Work { $(pub $name:u64),* }

        impl Work {
            pub fn repeated(self, n:u64) -> Self {
                Self { $($name: self.$name.saturating_mul(n)),* }
            }
            pub fn contains(self, smaller:Self)->bool {
                $(self.$name >= smaller.$name)&&*
            }
            fn min(self,b:Self)->Self { Self { $($name:self.$name.min(b.$name)),* } }
            fn max(self,b:Self)->Self { Self { $($name:self.$name.max(b.$name)),* } }
        }
        impl std::ops::AddAssign for Work {
            fn add_assign(&mut self,b:Self){ $(self.$name=self.$name.saturating_add(b.$name);)* }
        }
    }
}
counters!(
    dispatches,
    scalar_ops,
    lane_ops,
    runs,
    filter_lanes,
    iterations,
    combines,
    scalar_reads,
    scalar_writes,
    row_reads,
    row_writes,
    input_reads,
    search_probes,
    transcendentals,
    resource_queries,
    gradient_samples,
    signal_reads,
    geometry,
    output,
    composed
);

/// Componentwise interval. The endpoints need not be jointly attainable.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub lower: Work,
    pub upper: Work,
}
impl std::ops::AddAssign for Bounds {
    fn add_assign(&mut self, b: Self) {
        self.lower += b.lower;
        self.upper += b.upper;
    }
}
impl Bounds {
    pub fn exact(w: Work) -> Self {
        Self { lower: w, upper: w }
    }
    pub fn repeat(self, min: u64, max: u64) -> Self {
        Self {
            lower: self.lower.repeated(min),
            upper: self.upper.repeated(max),
        }
    }
    fn either(self, b: Self) -> Self {
        Self {
            lower: self.lower.min(b.lower),
            upper: self.upper.max(b.upper),
        }
    }
    pub fn includes(self, actual: Work) -> bool {
        actual.contains(self.lower) && self.upper.contains(actual)
    }
    /// Strict improvement even if uncertain paths take their worst values.
    pub fn dominates(self, other: Self) -> bool {
        other.lower.contains(self.upper) && self.upper != other.lower
    }
}

impl Work {
    /// One instruction entering Machine::block's dispatch loop. Count
    /// logical source/destination slots, independent of CPU load elimination.
    /// Structured instructions own their nested work separately.
    pub fn dispatch(op: &Instruction, lanes: u64, runs: u64) -> Self {
        use Instruction as I;
        let mut w = Self {
            dispatches: 1,
            ..Self::default()
        };
        if matches!(
            op,
            I::Branch { .. }
                | I::Switch { .. }
                | I::Reduce { .. }
                | I::Stencil { .. }
                | I::Scan { .. }
                | I::Search { .. }
                | I::Tabulate { .. }
                | I::Guard { .. }
                | I::Case { .. }
        ) {
            return w;
        }
        let mut row = false;
        op.clone().visit_slots(&mut |bank, slot, access| {
            let width = u64::from(bank.width());
            match slot.kind() {
                SlotKind::Scalar(_) => {
                    if access == Access::Write {
                        w.scalar_writes += width
                    } else {
                        w.scalar_reads += width
                    }
                }
                SlotKind::Row(_) => {
                    if access == Access::Write {
                        row = true;
                        w.row_writes += width * lanes
                    } else {
                        w.row_reads += width * lanes
                    }
                }
                SlotKind::Input(_) => w.input_reads += lanes,
            }
        });
        row |= matches!(op, I::Extent { .. });
        let channels = match op {
            I::FloatBinary { colors, .. } | I::Mix { colors, .. } => u64::from(colors.channels()),
            I::Move {
                bank: Bank::Color, ..
            }
            | I::Lookup {
                bank: Bank::Color, ..
            }
            | I::Select {
                bank: Bank::Color, ..
            } => 3,
            _ => 1,
        };
        if !row && let I::Lookup { bank, .. } = op {
            // A scalar table access selects one entry from the row.
            w.row_reads = u64::from(bank.width());
        }
        if matches!(op, I::FloatTable { .. }) {
            // Slot visitation charged a whole table row. The index
            // broadcasts one entry across the entire selection.
            w.row_reads = w.row_reads.saturating_sub(lanes) + 1;
        }
        let executions = if row {
            w.lane_ops = lanes * channels;
            w.runs = runs * channels;
            lanes
        } else {
            w.scalar_ops = channels;
            1
        };
        match op {
            I::FloatUnary {
                op:
                    FloatUnary::Sin
                    | FloatUnary::Cos
                    | FloatUnary::Tan
                    | FloatUnary::Log
                    | FloatUnary::Exp
                    | FloatUnary::Sqrt,
                ..
            }
            | I::FloatBinary {
                op: FloatBinary::Power | FloatBinary::Atan2,
                ..
            }
            | I::FloatTable {
                op: FloatBinary::Power | FloatBinary::Atan2,
                ..
            } => w.transcendentals = executions * channels,
            I::Read { .. } => w.signal_reads = executions,
            I::Gradient { .. }
            | I::Image { .. }
            | I::Curve { .. }
            | I::Track { .. }
            | I::Glyph { .. }
            | I::Length { .. }
            | I::Mark { .. }
            | I::MarkText { .. }
            | I::Index { .. } => w.resource_queries = executions,
            _ => {}
        }
        w
    }
}
