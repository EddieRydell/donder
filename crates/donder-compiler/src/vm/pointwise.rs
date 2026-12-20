//! Interpret pointwise expressions through the target algebra.
//! Input slots already denote the operands. The only extra inputs a rule
//! can request are literals. These rules never allocate rows or choose a
//! schedule. A projection aliases its input, RGB packs three components.
use super::fold::Algebra;
use donder_language::ir::{Binary, Constant, Quaternary, Ternary, Unary};
use donder_language::{
    FloatBinary, FloatUnary, IntBinary, IntUnary, vm::Bank, vm::ColorComponent, vm::Colors,
    vm::CompareOp, vm::ContextRead, vm::CurveOp, vm::GlyphOp, vm::ImageOp, vm::MarkOp, vm::Slot,
};
use donder_language::{values::Type, values::Value};

pub(super) fn projection(op: Unary, a: Slot) -> Option<Slot> {
    Some(a.channel(match op {
        Unary::Red => 0,
        Unary::Green => 1,
        Unary::Blue => 2,
        _ => return None,
    }))
}

pub(super) fn unary<B: Algebra>(
    code: &mut B,
    op: Unary,
    ty: &Type,
    dst: Slot,
    a: Slot,
    constant: impl FnOnce(Constant) -> Slot,
) {
    let float = |code: &mut B, op| code.float_unary(op, dst, a);
    match op {
        Unary::Red | Unary::Green | Unary::Blue => unreachable!("projections alias an input"),
        Unary::Invert => code.float_binary(
            FloatBinary::Subtract,
            Colors::NONE.with(1),
            dst,
            constant(Constant {
                value: Value::Float(1.0),
                ty: Type::Float,
            }),
            a,
        ),
        Unary::Not => code.compare(
            CompareOp::Equal,
            Bank::Bool,
            dst,
            a,
            constant(Constant {
                value: Value::Bool(false),
                ty: Type::Bool,
            }),
        ),
        Unary::Negate if *ty != Type::Int => float(code, FloatUnary::Negate),
        Unary::Sin => float(code, FloatUnary::Sin),
        Unary::Cos => float(code, FloatUnary::Cos),
        Unary::Tan => float(code, FloatUnary::Tan),
        Unary::Exp => float(code, FloatUnary::Exp),
        Unary::Log => float(code, FloatUnary::Log),
        Unary::Abs if *ty != Type::Int => float(code, FloatUnary::Abs),
        Unary::Floor => float(code, FloatUnary::Floor),
        Unary::Ceil => float(code, FloatUnary::Ceil),
        Unary::Round => float(code, FloatUnary::Round),
        Unary::Sqrt => float(code, FloatUnary::Sqrt),
        Unary::Smoothstep => float(code, FloatUnary::Smoothstep),
        Unary::Rand => float(code, FloatUnary::Rand),
        Unary::Negate => code.int_unary(IntUnary::Negate, dst, a),
        Unary::Abs => code.int_unary(IntUnary::Abs, dst, a),
        Unary::IntToFloat => code.int_to_float(dst, a),
        Unary::FloatToInt => code.float_to_int(dst, a),
        Unary::Hue | Unary::Saturation | Unary::Intensity => code.color_component(
            match op {
                Unary::Hue => ColorComponent::Hue,
                Unary::Saturation => ColorComponent::Saturation,
                _ => ColorComponent::Intensity,
            },
            dst,
            a,
        ),
        Unary::Len => code.resource_length(*ty == Type::Marks, dst, a),
        Unary::ImageWidth | Unary::ImageHeight | Unary::ImageRate | Unary::ImageFrames => code
            .image(
                match op {
                    Unary::ImageWidth => ImageOp::Width,
                    Unary::ImageHeight => ImageOp::Height,
                    Unary::ImageRate => ImageOp::Rate,
                    _ => ImageOp::Frames,
                },
                dst,
                a,
                Slot::NONE,
                Slot::NONE,
                Slot::NONE,
            ),
        Unary::Live => code.context(dst, ContextRead::Live, a),
        Unary::GroupMin | Unary::GroupMax => {
            code.extent(op == Unary::GroupMax, Bank::for_type(ty), dst, a)
        }
        Unary::FontHeight => {
            code.glyph(GlyphOp::Height, dst, a, Slot::NONE, Slot::NONE, Slot::NONE)
        }
    }
}

pub(crate) fn float_binary(op: Binary) -> Option<FloatBinary> {
    Some(match op {
        Binary::Add => FloatBinary::Add,
        Binary::Subtract => FloatBinary::Subtract,
        Binary::Multiply => FloatBinary::Multiply,
        Binary::Divide => FloatBinary::Divide,
        Binary::Remainder => FloatBinary::Remainder,
        Binary::Min => FloatBinary::Min,
        Binary::Max => FloatBinary::Max,
        Binary::ValueOr => FloatBinary::ValueOr,
        Binary::Atan2 => FloatBinary::Atan2,
        Binary::Power => FloatBinary::Power,
        _ => return None,
    })
}

/// Lifting a scalar binary rule through RGB changes only the operand
/// layout. This also applies to the presence eliminator (ValueOr).
pub(super) fn binary<B: Algebra>(
    code: &mut B,
    op: Binary,
    [left, right]: [Bank; 2],
    result: &Type,
    dst: Slot,
    [a, b]: [Slot; 2],
    constant: impl FnOnce(Constant) -> Slot,
) {
    use Binary::*;
    let float = |code: &mut B, op| {
        code.float_binary(
            op,
            match (left, right) {
                (Bank::Color, Bank::Color) => Colors::NONE.with(0).with(1),
                (Bank::Color, _) => Colors::NONE.with(0),
                _ => Colors::NONE,
            },
            dst,
            a,
            b,
        )
    };
    let int = |code: &mut B, op| code.int_binary(op, dst, a, b);
    let compare = |code: &mut B, op, bank| code.compare(op, bank, dst, a, b);
    let curve = |code: &mut B, op| code.curve(op, dst, a, b, Slot::NONE);
    let mark = |code: &mut B, op| code.mark(op, dst, a, b);
    match op {
        Add | Subtract | Multiply | Divide | Remainder | Min | Max if left == Bank::Int => int(
            code,
            match op {
                Add => IntBinary::Add,
                Subtract => IntBinary::Subtract,
                Multiply => IntBinary::Multiply,
                Divide => IntBinary::FloorDivide,
                Remainder => IntBinary::Remainder,
                Min => IntBinary::Min,
                _ => IntBinary::Max,
            },
        ),
        Add | Subtract | Multiply | Divide | Remainder | Min | Max | ValueOr | Atan2 | Power => {
            float(
                code,
                float_binary(op).unwrap_or_else(|| unreachable!("float primitive")),
            )
        }
        Less => compare(code, CompareOp::Less, left),
        LessEqual => compare(code, CompareOp::LessEqual, left),
        Greater => compare(code, CompareOp::Greater, left),
        GreaterEqual => compare(code, CompareOp::GreaterEqual, left),
        Equal => compare(code, CompareOp::Equal, left),
        NotEqual => compare(code, CompareOp::NotEqual, left),
        CurveSample => curve(code, CurveOp::Sample),
        CurveIntegral => curve(code, CurveOp::Integral),
        GradientSample => code.gradient(dst, a, b, Slot::NONE),
        Index => {
            let ty = result.clone();
            let bank = Bank::for_type(&ty);
            let default = constant(Constant {
                value: ty.default_value(),
                ty,
            });
            code.index(bank, dst, a, b, default)
        }
        Entry => {
            let start = constant(Constant {
                value: Value::Int(0),
                ty: Type::Int,
            });
            code.lookup(Bank::for_type(result), dst, a, b, start)
        }
        GlyphAdvance => code.glyph(GlyphOp::Advance, dst, a, b, Slot::NONE, Slot::NONE),
        MarkAt => mark(code, MarkOp::At),
        MarkDuration => mark(code, MarkOp::Duration),
        MarkLastIndex => mark(code, MarkOp::LastIndex),
    }
}

pub(super) fn ternary<B: Algebra>(
    op: Ternary,
    bank: Bank,
    dst: Slot,
    [a, b, c]: [Slot; 3],
    code: &mut B,
) {
    match op {
        Ternary::Clamp => code.clamp(dst, a, b, c),
        Ternary::Mix => code.mix(
            if bank == Bank::Color {
                Colors::NONE.with(0).with(1)
            } else {
                Colors::NONE
            },
            dst,
            a,
            b,
            c,
        ),
        Ternary::Rgb => {
            for (channel, src) in [a, b, c].into_iter().enumerate() {
                code.copy(Bank::Float, dst.channel(channel as u16), src);
            }
        }
        Ternary::Hsv => code.hsv(dst, a, b, c),
        Ternary::MarkText => code.mark_text(dst, a, b, c),
        Ternary::Partition => code.partition(dst, a, b, c),
        Ternary::TrackAt => code.track(dst, a, b, c),
        Ternary::CurveFirstCrossing => code.curve(CurveOp::Crossing, dst, a, b, c),
        Ternary::CurveLastCrossing => code.curve(CurveOp::LastCrossing, dst, a, b, c),
    }
}

pub(super) fn quaternary<B: Algebra>(
    code: &mut B,
    op: Quaternary,
    dst: Slot,
    [resource, index, x, y]: [Slot; 4],
) {
    match op {
        Quaternary::ImageColor => code.image(ImageOp::Color, dst, resource, index, x, y),
        Quaternary::GlyphCoverage => code.glyph(GlyphOp::Coverage, dst, resource, index, x, y),
    }
}
