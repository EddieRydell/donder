//! One word represents an arbitrary union of lane intervals. Integer
//! progressions stay symbolic until a predicate or loop needs membership.
use super::Strip;
use donder_runtime_types::{
    bytecode::{
        Access, Bank, CompareOp, ContextRead, Input, Instruction, IntBinary, STRIP, Slot, SlotKind,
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

fn key(bank: Bank, slot: Slot) -> usize {
    let n = match slot.kind() {
        SlotKind::Row(i) => 2 * i + 1,
        SlotKind::Scalar(i) => 2 * i,
        SlotKind::Input(_) => unreachable!(),
    };
    n as usize * 4
        + match bank {
            Bank::Int => 0,
            Bank::Float | Bank::Color => 1,
            Bank::Bool => 2,
            Bank::Resource => 3,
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
    pub(super) fn clear(&mut self, op: &Instruction) {
        op.clone().visit_slots(&mut |b, s, a| {
            if a != Access::Read {
                for i in 0..b.width() {
                    self.set(b, s.channel(i), Fact::Unknown)
                }
            }
        })
    }
    pub(super) fn step(&mut self, op: &Instruction, params: &[Option<u32>]) {
        use Bank::*;
        use Fact::*;
        use Instruction as I;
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
            _ => return self.clear(op),
        };
        self.set(b, d, f)
    }
}
