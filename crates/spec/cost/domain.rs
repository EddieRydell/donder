//! One word represents an arbitrary union of lane intervals. Integer
//! progressions stay symbolic until a predicate or loop needs membership.
use super::Strip;
use donder_runtime_types::{
    bytecode::{
        Bank, Colors, CompareOp, ContextRead, FloatBinary, FloatUnary, Input, IntBinary, STRIP,
        Slot, SlotKind,
    },
    sampling,
};

const _: () = assert!(STRIP <= 128);

pub(super) fn prefix(n: usize) -> u128 {
    u128::MAX.checked_shr((128 - n) as u32).unwrap_or(0)
}

pub(super) fn lanes(mut mask: u128) -> impl Iterator<Item = i32> {
    std::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let i = mask.trailing_zeros();
        mask &= mask - 1;
        Some(i as i32)
    })
}

#[derive(Default, Clone, Copy)]
pub(super) enum Fact {
    #[default]
    Unknown,
    Word(u32),
    Mask(u128),
    Series {
        base: i32,
        step: i32,
        modulus: Option<i32>,
        float: bool,
    },
}

impl Fact {
    pub(super) fn index(base: i32) -> Self {
        Self::Series {
            base,
            step: 1,
            modulus: None,
            float: false,
        }
    }
    pub(super) fn at(self, i: i32) -> Option<u32> {
        match self {
            Self::Unknown => None,
            Self::Word(x) => Some(x),
            Self::Mask(m) => Some(((m >> i) & 1) as u32),
            Self::Series {
                base,
                step,
                modulus,
                float,
            } => {
                let v = base.wrapping_add(i.wrapping_mul(step));
                let v = modulus.map_or(v, |m| sampling::int_binary(IntBinary::Remainder, v, m));
                Some(if float {
                    (v as f32).to_bits()
                } else {
                    v as u32
                })
            }
        }
    }
    pub(super) fn mask(self, active: u128) -> Option<u128> {
        match self {
            Self::Mask(m) => Some(m & active),
            Self::Word(b) => Some(if b == 0 { 0 } else { active }),
            _ => None,
        }
    }
    fn int(op: IntBinary, a: Self, b: Self) -> Self {
        use IntBinary as B;
        match (a, b) {
            (Self::Word(a), Self::Word(b)) => {
                Self::Word(sampling::int_binary(op, a as i32, b as i32) as u32)
            }
            (
                Self::Series {
                    base,
                    step,
                    modulus: None,
                    float: false,
                },
                Self::Word(b),
            ) => {
                let b = b as i32;
                let step = match op {
                    B::Add | B::Subtract => step,
                    B::Multiply => step.wrapping_mul(b),
                    B::Remainder => {
                        return Self::Series {
                            base,
                            step,
                            modulus: Some(b),
                            float: false,
                        };
                    }
                    _ => return Self::Unknown,
                };
                Self::Series {
                    base: sampling::int_binary(op, base, b),
                    step,
                    modulus: None,
                    float: false,
                }
            }
            (Self::Word(_), Self::Series { .. }) if matches!(op, B::Add | B::Multiply) => {
                Self::int(op, b, a)
            }
            _ => Self::Unknown,
        }
    }
}

fn compare<T: PartialOrd>(op: CompareOp, a: T, b: T) -> bool {
    match op {
        CompareOp::Less => a < b,
        CompareOp::LessEqual => a <= b,
        CompareOp::Greater => a > b,
        CompareOp::GreaterEqual => a >= b,
        CompareOp::Equal => a == b,
        CompareOp::NotEqual => a != b,
    }
}

#[derive(Default, Clone)]
pub(super) struct Facts {
    slots: Vec<Fact>,
    pub(super) input: Strip,
}

pub(super) fn key(bank: Bank, slot: Slot) -> usize {
    let n = match slot.kind() {
        SlotKind::Row(i) => 2 * usize::from(i) + 1,
        SlotKind::Scalar(i) => 2 * usize::from(i),
        SlotKind::Input(_) => unreachable!(),
    };
    n * 2 + usize::from(bank == Bank::Bool)
}

/// Transfer rules for the subset of values that can change predicted demand.
#[derive(Clone, Copy)]
pub(super) enum Update {
    Clear(Bank, Slot),
    Const {
        bank: Bank,
        dst: Slot,
        bits: u32,
    },
    Param {
        bank: Bank,
        dst: Slot,
        index: u16,
    },
    FloatUnary {
        op: FloatUnary,
        dst: Slot,
        a: Slot,
    },
    FloatBinary {
        op: FloatBinary,
        colors: Colors,
        dst: Slot,
        a: Slot,
        b: Slot,
    },
    IntBinary {
        op: IntBinary,
        dst: Slot,
        a: Slot,
        b: Slot,
    },
    IntToFloat {
        dst: Slot,
        a: Slot,
    },
    FloatToInt {
        dst: Slot,
        a: Slot,
    },
    Compare {
        op: CompareOp,
        bank: Bank,
        dst: Slot,
        a: Slot,
        b: Slot,
    },
    Select {
        bank: Bank,
        dst: Slot,
        condition: Slot,
        yes: Slot,
        no: Slot,
    },
    Move {
        bank: Bank,
        dst: Slot,
        src: Slot,
    },
    Context {
        dst: Slot,
        read: ContextRead,
    },
    Gradient {
        dst: Slot,
        position: Slot,
        scale: Slot,
    },
}
impl Update {
    pub(super) fn inputs(self, mut need: impl FnMut(Bank, Slot)) {
        use Bank::*;
        use Update as U;
        match self {
            U::Move { bank, src, .. } => need(bank, src),
            U::IntToFloat { a, .. } => need(Int, a),
            U::FloatToInt { a, .. } | U::FloatUnary { a, .. } => need(Float, a),
            U::IntBinary { a, b, .. } => {
                need(Int, a);
                need(Int, b)
            }
            U::FloatBinary { a, b, .. } => {
                need(Float, a);
                need(Float, b)
            }
            U::Compare { bank, a, b, .. } => {
                need(bank, a);
                need(bank, b)
            }
            U::Select {
                bank,
                condition,
                yes,
                no,
                ..
            } => {
                need(Bool, condition);
                need(bank, yes);
                need(bank, no)
            }
            U::Gradient {
                position, scale, ..
            } => {
                need(Float, position);
                need(Float, scale)
            }
            U::Clear(..) | U::Const { .. } | U::Param { .. } | U::Context { .. } => {}
        }
    }
    pub(super) fn destination(self) -> (Bank, Slot) {
        use Update as U;
        match self {
            U::Clear(b, d) => (b, d),
            U::Const { bank, dst, .. }
            | U::Param { bank, dst, .. }
            | U::Move { bank, dst, .. }
            | U::Select { bank, dst, .. } => (bank, dst),
            U::Context { read, dst } => (read.bank(), dst),
            U::Gradient { dst, .. } => (Bank::Color, dst),
            U::IntBinary { dst, .. } | U::FloatToInt { dst, .. } => (Bank::Int, dst),
            U::Compare { dst, .. } => (Bank::Bool, dst),
            U::FloatBinary { colors, dst, .. } => (colors.bank(None), dst),
            U::FloatUnary { dst, .. } | U::IntToFloat { dst, .. } => (Bank::Float, dst),
        }
    }
}
impl Facts {
    pub(super) fn get(&self, b: Bank, s: Slot) -> Fact {
        if s.is_none() {
            return Fact::Unknown;
        }
        match s.kind() {
            SlotKind::Input(Input::PixelIndex) => {
                self.input.first.map_or(Fact::Unknown, Fact::index)
            }
            SlotKind::Input(_) => Fact::Unknown,
            _ => self.slots.get(key(b, s)).copied().unwrap_or_default(),
        }
    }
    pub(super) fn set(&mut self, b: Bank, s: Slot, f: Fact) {
        if s.is_none() {
            return;
        }
        let k = key(b, s);
        if self.slots.len() <= k {
            if matches!(f, Fact::Unknown) {
                return;
            }
            self.slots.resize(k + 1, Fact::Unknown)
        }
        self.slots[k] = f
    }
    fn invalidate(&mut self, b: Bank, s: Slot) {
        for i in 0..b.width() {
            self.set(b, s.channel(i), Fact::Unknown)
        }
    }
    pub(super) fn clear(&mut self, term: &super::algebra::Term) {
        use super::algebra::Term as T;
        use Bank::*;
        match *term {
            T::Run(ref r) => {
                for u in &r.updates {
                    let (b, s) = u.destination();
                    self.invalidate(b, s)
                }
            }
            T::Reduce {
                index, bank, acc, ..
            }
            | T::Search {
                index, bank, acc, ..
            } => {
                if let T::Search { indices, .. } = *term {
                    self.invalidate(Int, indices)
                }
                self.invalidate(Int, index);
                self.invalidate(bank, acc)
            }
            T::Tabulate {
                index, bank, dst, ..
            } => {
                self.invalidate(Int, index);
                self.invalidate(bank, dst)
            }
            T::Scan { dst, .. } => self.invalidate(Color, dst),
            T::Stencil { index, acc, .. } => {
                self.invalidate(Int, index);
                self.invalidate(Color, acc)
            }
            T::Guard { .. } | T::Switch { .. } | T::Case { .. } | T::Branch { .. } => {}
        }
    }
    pub(super) fn step(&mut self, op: &Update, params: &[Option<u32>]) {
        use Bank::*;
        use Fact::*;
        use Update as I;
        let word = |b, s| match self.get(b, s) {
            Word(v) => Some(v),
            _ => None,
        };
        let float = |s| word(Float, s).map(f32::from_bits);
        let (b, d, f) = match *op {
            I::Const { bank, dst, bits } => (bank, dst, Word(bits)),
            I::Param {
                bank: bank @ (Float | Int | Bool),
                dst,
                index,
            } => (
                bank,
                dst,
                params
                    .get(index as usize)
                    .copied()
                    .flatten()
                    .map_or(Unknown, Word),
            ),
            I::Context {
                read: ContextRead::PixelCount,
                dst,
                ..
            } => (
                Int,
                dst,
                self.input.count.map_or(Unknown, |n| Word(n as u32)),
            ),
            I::Move { bank, dst, src } if bank != Color => (bank, dst, self.get(bank, src)),
            I::IntBinary { op, dst, a, b } => {
                (Int, dst, Fact::int(op, self.get(Int, a), self.get(Int, b)))
            }
            I::IntToFloat { dst, a } => (
                Float,
                dst,
                match self.get(Int, a) {
                    Word(v) => Word((v as i32 as f32).to_bits()),
                    Series {
                        base,
                        step,
                        modulus,
                        ..
                    } => Series {
                        base,
                        step,
                        modulus,
                        float: true,
                    },
                    _ => Unknown,
                },
            ),
            I::FloatToInt { dst, a } => (
                Int,
                dst,
                float(a).map_or(Unknown, |v| Word(v as i32 as u32)),
            ),
            I::FloatUnary { op, dst, a } => (
                Float,
                dst,
                float(a).map_or(Unknown, |v| Word(sampling::float_unary(op, v).to_bits())),
            ),
            I::FloatBinary {
                op,
                dst,
                a,
                b,
                colors,
            } if colors.channels() == 1 => (
                Float,
                dst,
                float(a).zip(float(b)).map_or(Unknown, |(a, b)| {
                    Word(sampling::float_binary(op, a, b).to_bits())
                }),
            ),
            I::Compare {
                op,
                bank,
                dst,
                a,
                b,
            } => {
                let (a, b) = (self.get(bank, a), self.get(bank, b));
                let test = |i| {
                    let (x, y) = (a.at(i)?, b.at(i)?);
                    Some(if bank == Float {
                        compare(op, f32::from_bits(x), f32::from_bits(y))
                    } else {
                        compare(op, x as i32, y as i32)
                    })
                };
                let f = if let Some(v) = test(0) {
                    if dst.is_scalar() {
                        Word(u32::from(v))
                    } else {
                        Mask(
                            lanes(prefix(STRIP))
                                .filter(|&i| test(i) == Some(true))
                                .fold(0, |m, i| m | (1 << i)),
                        )
                    }
                } else {
                    Unknown
                };
                (Bool, dst, f)
            }
            I::Select {
                bank,
                dst,
                condition,
                yes,
                no,
            } if bank != Color => {
                let a = self.get(bank, yes);
                let b = self.get(bank, no);
                let f = match self.get(Bool, condition) {
                    Word(0) => b,
                    Word(_) => a,
                    Mask(m) if bank == Bool => a
                        .mask(!0)
                        .zip(b.mask(!0))
                        .map_or(Unknown, |(a, b)| Mask((a & m) | (b & !m))),
                    _ => Unknown,
                };
                (bank, dst, f)
            }
            _ => {
                let (b, s) = op.destination();
                return self.invalidate(b, s);
            }
        };
        self.set(b, d, f)
    }
}
