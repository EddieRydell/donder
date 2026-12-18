//! Directed rules from typed pointwise applications to virtual instructions.
//! Input slots already denote the operands. The only extra inputs a rule
//! can request are literals. These rules never allocate rows or choose a
//! schedule. A projection aliases its input, RGB packs three components.
use donder_language::ir::{Binary, Constant, Quaternary, Ternary, Unary};
use donder_runtime_types::bytecode::{
    Bank, ColorComponent, Colors, CompareOp, ContextRead, CurveOp, FloatBinary, FloatUnary,
    GlyphOp, ImageOp, Instruction, IntBinary, IntUnary, MarkOp, Slot,
};
use donder_runtime_types::{Type, Value};

pub(super) fn projection(op: Unary, a: Slot) -> Option<Slot> {
    Some(a.channel(match op {
        Unary::Red => 0,
        Unary::Green => 1,
        Unary::Blue => 2,
        _ => return None,
    }))
}

pub(super) fn unary(
    op: Unary,
    ty: &Type,
    dst: Slot,
    a: Slot,
    constant: impl FnOnce(Constant) -> Slot,
) -> Instruction {
    let float = |op| Instruction::FloatUnary { op, dst, a };
    match op {
        Unary::Red | Unary::Green | Unary::Blue => unreachable!("projections alias an input"),
        Unary::Invert => Instruction::FloatBinary {
            op: FloatBinary::Subtract,
            colors: Colors::NONE.with(1),
            dst,
            a: constant(Constant {
                value: Value::Float(1.0),
                ty: Type::Float,
            }),
            b: a,
        },
        Unary::Not => Instruction::Compare {
            op: CompareOp::Equal,
            bank: Bank::Bool,
            dst,
            a,
            b: constant(Constant {
                value: Value::Bool(false),
                ty: Type::Bool,
            }),
        },
        Unary::Negate if *ty != Type::Int => float(FloatUnary::Negate),
        Unary::Sin => float(FloatUnary::Sin),
        Unary::Cos => float(FloatUnary::Cos),
        Unary::Tan => float(FloatUnary::Tan),
        Unary::Exp => float(FloatUnary::Exp),
        Unary::Log => float(FloatUnary::Log),
        Unary::Abs if *ty != Type::Int => float(FloatUnary::Abs),
        Unary::Floor => float(FloatUnary::Floor),
        Unary::Ceil => float(FloatUnary::Ceil),
        Unary::Round => float(FloatUnary::Round),
        Unary::Sqrt => float(FloatUnary::Sqrt),
        Unary::Smoothstep => float(FloatUnary::Smoothstep),
        Unary::Rand => float(FloatUnary::Rand),
        Unary::Negate => Instruction::IntUnary {
            op: IntUnary::Negate,
            dst,
            a,
        },
        Unary::Abs => Instruction::IntUnary {
            op: IntUnary::Abs,
            dst,
            a,
        },
        Unary::IntToFloat => Instruction::IntToFloat { dst, a },
        Unary::FloatToInt => Instruction::FloatToInt { dst, a },
        Unary::Hue | Unary::Saturation | Unary::Intensity => Instruction::ColorComponent {
            op: match op {
                Unary::Hue => ColorComponent::Hue,
                Unary::Saturation => ColorComponent::Saturation,
                _ => ColorComponent::Intensity,
            },
            dst,
            color: a,
        },
        Unary::Len => Instruction::Length {
            marks: *ty == Type::Marks,
            dst,
            resource: a,
        },
        Unary::ImageWidth | Unary::ImageHeight | Unary::ImageRate | Unary::ImageFrames => {
            Instruction::Image {
                op: match op {
                    Unary::ImageWidth => ImageOp::Width,
                    Unary::ImageHeight => ImageOp::Height,
                    Unary::ImageRate => ImageOp::Rate,
                    _ => ImageOp::Frames,
                },
                dst,
                image: a,
                frame: Slot::NONE,
                x: Slot::NONE,
                y: Slot::NONE,
            }
        }
        Unary::Live => Instruction::Context {
            dst,
            read: ContextRead::Live,
            word: a,
        },
        Unary::StripLow | Unary::StripHigh => Instruction::Extent {
            high: op == Unary::StripHigh,
            bank: Bank::for_type(ty),
            dst,
            src: a,
        },
        Unary::FontHeight => Instruction::Glyph {
            op: GlyphOp::Height,
            dst,
            font: a,
            code: Slot::NONE,
            x: Slot::NONE,
            y: Slot::NONE,
        },
    }
}

pub(super) fn float_binary(op: Binary) -> Option<FloatBinary> {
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
pub(super) fn binary(
    op: Binary,
    [left, right]: [Bank; 2],
    result: &Type,
    dst: Slot,
    [a, b]: [Slot; 2],
    constant: impl FnOnce(Constant) -> Slot,
) -> Instruction {
    use Binary::*;
    let float = |op| Instruction::FloatBinary {
        op,
        colors: match (left, right) {
            (Bank::Color, Bank::Color) => Colors::NONE.with(0).with(1),
            (Bank::Color, _) => Colors::NONE.with(0),
            _ => Colors::NONE,
        },
        dst,
        a,
        b,
    };
    let int = |op| Instruction::IntBinary { op, dst, a, b };
    let compare = |op, bank| Instruction::Compare {
        op,
        bank,
        dst,
        a,
        b,
    };
    let curve = |op| Instruction::Curve {
        op,
        dst,
        curve: a,
        value: b,
        before: Slot::NONE,
    };
    let mark = |op| Instruction::Mark {
        op,
        dst,
        marks: a,
        operand: b,
    };
    match op {
        Add | Subtract | Multiply | Divide | Remainder | Min | Max if left == Bank::Int => {
            int(match op {
                Add => IntBinary::Add,
                Subtract => IntBinary::Subtract,
                Multiply => IntBinary::Multiply,
                Divide => IntBinary::FloorDivide,
                Remainder => IntBinary::Remainder,
                Min => IntBinary::Min,
                _ => IntBinary::Max,
            })
        }
        Add | Subtract | Multiply | Divide | Remainder | Min | Max | ValueOr | Atan2 | Power => {
            float(float_binary(op).unwrap_or_else(|| unreachable!("float primitive")))
        }
        Less => compare(CompareOp::Less, left),
        LessEqual => compare(CompareOp::LessEqual, left),
        Greater => compare(CompareOp::Greater, left),
        GreaterEqual => compare(CompareOp::GreaterEqual, left),
        Equal => compare(CompareOp::Equal, left),
        NotEqual => compare(CompareOp::NotEqual, left),
        CurveSample => curve(CurveOp::Sample),
        CurveIntegral => curve(CurveOp::Integral),
        GradientSample => Instruction::Gradient {
            dst,
            gradient: a,
            position: b,
            scale: Slot::NONE,
        },
        Index => {
            let ty = result.clone();
            let bank = Bank::for_type(&ty);
            let default = constant(Constant {
                value: ty.default_value(),
                ty,
            });
            Instruction::Index {
                bank,
                dst,
                array: a,
                index: b,
                default,
            }
        }
        Entry => {
            let start = constant(Constant {
                value: Value::Int(0),
                ty: Type::Int,
            });
            Instruction::Lookup {
                bank: Bank::for_type(result),
                dst,
                table: a,
                index: b,
                start,
            }
        }
        GlyphAdvance => Instruction::Glyph {
            op: GlyphOp::Advance,
            dst,
            font: a,
            code: b,
            x: Slot::NONE,
            y: Slot::NONE,
        },
        MarkAt => mark(MarkOp::At),
        MarkDuration => mark(MarkOp::Duration),
        MarkLastIndex => mark(MarkOp::LastIndex),
    }
}

pub(super) fn ternary(
    op: Ternary,
    bank: Bank,
    dst: Slot,
    [a, b, c]: [Slot; 3],
    code: &mut Vec<Instruction>,
) {
    match op {
        Ternary::Clamp => code.push(Instruction::Clamp {
            dst,
            value: a,
            min: b,
            max: c,
        }),
        Ternary::Mix => code.push(Instruction::Mix {
            colors: if bank == Bank::Color {
                Colors::NONE.with(0).with(1)
            } else {
                Colors::NONE
            },
            dst,
            a,
            b,
            amount: c,
        }),
        Ternary::Rgb => {
            for (channel, src) in [a, b, c].into_iter().enumerate() {
                code.push(Instruction::Move {
                    bank: Bank::Float,
                    dst: dst.channel(channel as u16),
                    src,
                });
            }
        }
        Ternary::Hsv => code.push(Instruction::Hsv {
            dst,
            hue: a,
            saturation: b,
            value: c,
        }),
        Ternary::MarkText => code.push(Instruction::MarkText {
            dst,
            marks: a,
            index: b,
            char: c,
        }),
        Ternary::Partition => code.push(Instruction::Partition {
            dst,
            table: a,
            len: b,
            value: c,
        }),
        Ternary::TrackAt => code.push(Instruction::Track {
            dst,
            track: a,
            channel: b,
            time: c,
        }),
        Ternary::CurveFirstCrossing => code.push(Instruction::Curve {
            op: CurveOp::Crossing,
            dst,
            curve: a,
            value: b,
            before: c,
        }),
        Ternary::CurveLastCrossing => code.push(Instruction::Curve {
            op: CurveOp::LastCrossing,
            dst,
            curve: a,
            value: b,
            before: c,
        }),
    }
}

pub(super) fn quaternary(
    op: Quaternary,
    dst: Slot,
    [resource, index, x, y]: [Slot; 4],
) -> Instruction {
    match op {
        Quaternary::ImageColor => Instruction::Image {
            op: ImageOp::Color,
            dst,
            image: resource,
            frame: index,
            x,
            y,
        },
        Quaternary::GlyphCoverage => Instruction::Glyph {
            op: GlyphOp::Coverage,
            dst,
            font: resource,
            code: index,
            x,
            y,
        },
    }
}
