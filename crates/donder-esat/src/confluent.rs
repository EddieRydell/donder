//! Shared pure-Rust confluent simplification rules used by both
//! `donder-esat`'s eager `(confluent ...)` hooks and `donder-compiler`'s
//! single-pass `ir::normalize` normalizer.
use crate::Band;
use donder_language::{
    ir::{Binary, Constant, Ternary},
    scalar,
    values::{Type, Value},
};

/// Coarse scalar type tag for confluent algebraic identities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarKind {
    Int,
    Float,
    Bool,
    Color,
    Other,
}

impl ScalarKind {
    #[inline]
    pub fn from_type(ty: &Type) -> Self {
        match ty {
            Type::Int => Self::Int,
            Type::Float => Self::Float,
            Type::Bool => Self::Bool,
            Type::Color => Self::Color,
            _ => Self::Other,
        }
    }
}

/// Distinguished constant identities relevant to confluent rewrites.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecialConst {
    None,
    IntZero,
    IntOne,
    FloatZero,
    FloatOne,
    Black,
    Missing,
    Yes,
    No,
}

/// Lightweight operand view shared between `ir::Arena` and `donder-esat`.
#[derive(Clone, Copy, Debug)]
pub struct OperandInfo {
    pub kind: ScalarKind,
    pub special: SpecialConst,
    pub bounds: Band,
    /// Proven finite (non-missing) under real arithmetic.
    pub defined: bool,
    /// Proven finite and non-negative (channel-wise for colors).
    pub nonneg: bool,
}

/// Which existing operand an operator collapses to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChooseArg {
    First,
    Second,
    Third,
}

/// Which canonical constant an operator collapses to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstResult {
    Zero,
    One,
    Black,
    Yes,
    No,
}

/// Confluent binary identities that collapse to one of the existing operands.
#[inline]
pub fn simplify_binary_term(
    op: Binary,
    same: bool,
    a: OperandInfo,
    b: OperandInfo,
) -> Option<ChooseArg> {
    match op {
        Binary::Add => {
            if matches!(
                b.special,
                SpecialConst::IntZero | SpecialConst::FloatZero | SpecialConst::Black
            ) {
                return Some(ChooseArg::First);
            }
            if matches!(
                a.special,
                SpecialConst::IntZero | SpecialConst::FloatZero | SpecialConst::Black
            ) {
                return Some(ChooseArg::Second);
            }
        }
        Binary::Subtract
            if matches!(b.special, SpecialConst::IntZero | SpecialConst::FloatZero) =>
        {
            return Some(ChooseArg::First);
        }
        Binary::Multiply => {
            if matches!(b.special, SpecialConst::IntOne | SpecialConst::FloatOne) {
                return Some(ChooseArg::First);
            }
            if matches!(a.special, SpecialConst::IntOne | SpecialConst::FloatOne) {
                return Some(ChooseArg::Second);
            }
        }
        Binary::Divide if matches!(b.special, SpecialConst::IntOne | SpecialConst::FloatOne) => {
            return Some(ChooseArg::First);
        }
        Binary::Min | Binary::Max => {
            if same {
                return Some(ChooseArg::First);
            }
            if op == Binary::Max {
                if a.special == SpecialConst::Black && b.nonneg {
                    return Some(ChooseArg::Second);
                }
                if b.special == SpecialConst::Black && a.nonneg {
                    return Some(ChooseArg::First);
                }
            }
            if a.kind == ScalarKind::Int
                && let Some(left) = a.bounds.decide_int_minmax(op, b.bounds)
            {
                return Some(if left {
                    ChooseArg::First
                } else {
                    ChooseArg::Second
                });
            }
        }
        Binary::Power if b.special == SpecialConst::FloatOne => {
            return Some(ChooseArg::First);
        }
        Binary::ValueOr if same || a.special == SpecialConst::Missing => {
            return Some(ChooseArg::Second);
        }
        _ => {}
    }
    None
}

/// Confluent binary identities that collapse to a canonical constant.
#[inline]
pub fn simplify_binary_const(
    op: Binary,
    same: bool,
    a: OperandInfo,
    b: OperandInfo,
) -> Option<ConstResult> {
    match op {
        Binary::Multiply => {
            if (a.special == SpecialConst::Black && b.defined)
                || (b.special == SpecialConst::Black && a.defined)
            {
                return Some(ConstResult::Black);
            }
            if b.special == SpecialConst::FloatZero && a.defined {
                if a.kind == ScalarKind::Color {
                    return Some(ConstResult::Black);
                }
                if a.kind == ScalarKind::Float {
                    return Some(ConstResult::Zero);
                }
            }
            if a.special == SpecialConst::FloatZero && b.defined {
                if b.kind == ScalarKind::Color {
                    return Some(ConstResult::Black);
                }
                if b.kind == ScalarKind::Float {
                    return Some(ConstResult::Zero);
                }
            }
        }
        Binary::Power if b.special == SpecialConst::FloatZero && a.bounds.is_finite() => {
            return Some(ConstResult::One);
        }
        Binary::Equal | Binary::NotEqual
            if same && (a.kind != ScalarKind::Float || a.bounds.is_finite()) =>
        {
            return Some(if op == Binary::Equal {
                ConstResult::Yes
            } else {
                ConstResult::No
            });
        }
        _ => {
            if let Some(res) = a.bounds.decide_comparison(op, b.bounds) {
                return Some(if res {
                    ConstResult::Yes
                } else {
                    ConstResult::No
                });
            }
        }
    }
    None
}

/// Confluent ternary identities that collapse to an existing operand.
#[inline]
pub fn simplify_ternary_term(
    op: Ternary,
    same_ab: bool,
    a: OperandInfo,
    b: OperandInfo,
    c: OperandInfo,
) -> Option<ChooseArg> {
    if op == Ternary::Clamp && b.bounds.is_finite() && c.bounds.is_finite() {
        let ai = a.bounds.whole();
        let bi = b.bounds.whole();
        let ci = c.bounds.whole();
        if ai.min <= ai.max && bi.max <= ai.min && ai.max <= ci.min {
            return Some(ChooseArg::First);
        }
    }
    if op == Ternary::Mix {
        if same_ab && a.defined && c.defined {
            return Some(ChooseArg::First);
        }
        if c.special == SpecialConst::FloatZero && b.defined {
            return Some(ChooseArg::First);
        }
        if c.special == SpecialConst::FloatOne && a.defined {
            return Some(ChooseArg::Second);
        }
    }
    None
}

/// Confluent ternary identities that collapse to a canonical constant.
#[inline]
pub fn simplify_ternary_const(
    op: Ternary,
    a: OperandInfo,
    b: OperandInfo,
    c: OperandInfo,
) -> Option<ConstResult> {
    if op == Ternary::Hsv && c.special == SpecialConst::FloatZero && a.defined && b.defined {
        return Some(ConstResult::Black);
    }
    None
}

/// Reciprocal of a finite float constant if `1.0 / c` is finite and away from zero.
#[inline]
pub fn reciprocal(c: &Constant) -> Option<Constant> {
    if c.ty != Type::Float || !Band::datum(&c.value).is_finite() {
        return None;
    }
    let inv = scalar::binary(Binary::Divide, &Value::Float(1.0), &c.value, &Type::Float)?;
    let b = Band::datum(&inv);
    if b.is_finite() && b.away_from_zero() {
        Some(Constant {
            ty: Type::Float,
            value: scalar::numeric(inv),
        })
    } else {
        None
    }
}

/// Confluent `Choose` identities that collapse to an existing operand.
#[inline]
pub fn simplify_choose_term(
    same_ab: bool,
    cond: OperandInfo,
    a: OperandInfo,
    b: OperandInfo,
) -> Option<ChooseArg> {
    if cond.special == SpecialConst::Yes {
        return Some(ChooseArg::Second);
    }
    if cond.special == SpecialConst::No {
        return Some(ChooseArg::Third);
    }
    if same_ab {
        return Some(ChooseArg::Second);
    }
    if a.special == SpecialConst::Yes && b.special == SpecialConst::No {
        return Some(ChooseArg::First);
    }
    None
}

/// Exact point-interval folding for computed scalar terms.
#[inline]
pub fn exact_scalar_value(kind: ScalarKind, bounds: Band) -> Option<Value> {
    match kind {
        ScalarKind::Int => bounds.exact_int().map(Value::Int),
        ScalarKind::Float => bounds.exact_float().map(Value::Float),
        _ => None,
    }
}
