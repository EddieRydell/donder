use crate::{Type, Value};
use std::hash::{Hash, Hasher};
/// What a value varies with. Domains join by union; an empty domain is a
/// compile-time constant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Domain(u8);

impl Domain {
    pub const CONSTANT: Self = Self(0);

    pub fn bits(self) -> u8 {
        self.0
    }

    pub fn from_bits(bits: u8) -> Self {
        assert!(bits & 128 == 0);
        Self(bits)
    }
    /// Fixed for one instance: bound parameters, the clip duration.
    pub const PARAM: Self = Self(1);
    /// The query time: `time`, `progress`, automated parameters.
    pub const TIME: Self = Self(2);
    /// The target run: pixel count of mixed fixtures and target bounds.
    pub const TARGET: Self = Self(4);
    /// The current pixel.
    pub const PIXEL: Self = Self(8);
    /// An upstream signal sample, which only playback can provide.
    pub const SIGNAL: Self = Self(16);
    /// The set of pixels under observation. Bounds are uniform over this set.
    pub const GROUP: Self = Self(32);
    /// An opaque live input identity. It cannot be specialized as an integer.
    pub const INPUT: Self = Self(64);

    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// Fixed once an instance is bound: evaluable before playback.
    pub fn is_instance_fixed(self) -> bool {
        self.0 & !Self::PARAM.0 == 0
    }

    /// Varies by pixel.
    pub fn per_pixel(self) -> bool {
        self.intersects(Self::PIXEL.union(Self::SIGNAL))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Context {
    Time,
    Duration,
    FrameRate,
    PixelIndex,
    PixelX,
    PixelY,
    PixelZ,
    PixelMember,
    PixelStrand,
    PixelAlong,
    TargetCount,
    TargetMinX,
    TargetMinY,
    TargetMaxX,
    TargetMaxY,
    TargetMinZ,
    TargetMaxZ,
    TargetMembers,
    TargetStrands,
    TargetStrandLength,
    /// The show's seconds at which `time` is zero: an invocation's start.
    /// Automation reads it; no script names it.
    Origin,
}

impl Context {
    pub fn ty(self) -> Type {
        match self {
            Self::PixelIndex
            | Self::PixelMember
            | Self::PixelStrand
            | Self::PixelAlong
            | Self::TargetCount
            | Self::TargetMembers
            | Self::TargetStrands
            | Self::TargetStrandLength => Type::Int,
            Self::Time
            | Self::Duration
            | Self::FrameRate
            | Self::PixelX
            | Self::PixelY
            | Self::PixelZ
            | Self::TargetMinX
            | Self::TargetMinY
            | Self::TargetMaxX
            | Self::TargetMaxY
            | Self::TargetMinZ
            | Self::TargetMaxZ
            | Self::Origin => Type::Float,
        }
    }

    pub fn domain(self) -> Domain {
        match self {
            Self::Time | Self::Origin => Domain::TIME,
            Self::Duration | Self::FrameRate => Domain::PARAM,
            Self::PixelIndex
            | Self::PixelX
            | Self::PixelY
            | Self::PixelZ
            | Self::PixelMember
            | Self::PixelStrand
            | Self::PixelAlong => Domain::PIXEL,
            Self::TargetCount
            | Self::TargetMinX
            | Self::TargetMinY
            | Self::TargetMaxX
            | Self::TargetMaxY
            | Self::TargetMinZ
            | Self::TargetMaxZ
            | Self::TargetMembers
            | Self::TargetStrands
            | Self::TargetStrandLength => Domain::TARGET,
        }
    }
}

/// Operations of one operand. The operand's type chooses the semantics: `Negate`
/// and `Abs` of an int wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Unary {
    Negate,
    Not,
    Sin,
    Cos,
    Tan,
    Exp,
    /// Natural logarithm; NaN below zero.
    Log,
    Abs,
    Floor,
    Ceil,
    Round,
    Sqrt,
    IntToFloat,
    FloatToInt,
    /// Clamped cubic of an already normalized position.
    Smoothstep,
    Rand,
    Hue,
    Saturation,
    Intensity,
    Red,
    Green,
    Blue,
    Invert,
    Len,
    /// A font's line height.
    FontHeight,
    /// An image's width, height and frames a second.
    ImageWidth,
    ImageHeight,
    ImageRate,
    ImageFrames,
    /// Observe the live scalar named by an input parameter.
    Live,
    /// The least or greatest value over the observed pixels. A single-pixel observation is its own bound.
    GroupMin,
    GroupMax,
}

/// Operations of two operands. The operands' types choose the semantics:
/// int arithmetic wraps, an int `Divide` is the floored quotient with
/// division by zero giving zero, color arithmetic works per channel, and a
/// color `Multiply` by a float scales it. `Power` raises a float to a float
/// exponent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Binary {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Min,
    Max,
    ValueOr,
    Atan2,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    /// Same-typed scalar equality; floats compare by IEEE rules.
    Equal,
    NotEqual,
    CurveSample,
    CurveIntegral,
    GradientSample,
    Index,
    /// A table's entry at an index within its length.
    Entry,
    /// How far a character moves the pen in a font.
    GlyphAdvance,
    MarkAt,
    MarkDuration,
    MarkLastIndex,
    Power,
}

impl Binary {
    pub fn commutative(self) -> bool {
        matches!(
            self,
            Self::Add | Self::Multiply | Self::Min | Self::Max | Self::Equal | Self::NotEqual
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Ternary {
    Clamp,
    /// Of floats, or of colors by a float.
    Mix,
    Rgb,
    Hsv,
    /// The first position at or after a position where a curve reaches a value.
    CurveFirstCrossing,
    CurveLastCrossing,
    /// A track's channel at a time.
    TrackAt,
    /// A character of a mark's label.
    MarkText,
    /// How many of an ascending table's first entries are at most a value.
    Partition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Quaternary {
    /// A character's coverage in a font at a point.
    GlyphCoverage,
    /// An image frame's color at a point.
    ImageColor,
}

pub use crate::Reducer;
/// A typed constant compared and hashed by bit pattern, so NaN and signed zero
/// are distinct values. The type names an enum's options or an empty array's item.
#[derive(Clone, Debug)]
pub struct Constant {
    pub value: Value,
    pub ty: Type,
}

impl PartialEq for Constant {
    fn eq(&self, other: &Self) -> bool {
        self.ty == other.ty && self.value.same(&other.value)
    }
}

impl Eq for Constant {}

impl Hash for Constant {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_value(&self.value, state);
    }
}

pub fn value_type(value: &Value) -> Type {
    match value {
        Value::Void => Type::Void,
        Value::Int(_) => Type::Int,
        Value::Float(_) => Type::Float,
        Value::Bool(_) => Type::Bool,
        Value::Color(_) => Type::Color,
        Value::Marks(_) => Type::Marks,
        Value::Track(_) => Type::Track,
        Value::Font(_) => Type::Font,
        Value::Image(_) => Type::Image,
        Value::Curve(_) => Type::Curve,
        Value::Gradient(_) => Type::Gradient,
        Value::Array(items) => Type::array(items.first().map_or(Type::Void, value_type)),
        Value::Enum(name) => Type::Enum(vec![name.clone()]),
    }
}

/// The result declaration of a checked scalar operation. The frontend
/// and native IR use this same table, independent of any expression.
pub enum ScalarOutput {
    First,
    Element,
    Fixed(Type),
}

impl ScalarOutput {
    #[cfg(feature = "surface")]
    pub(crate) fn resolve(self, first: &Type) -> Type {
        match self {
            Self::First => first.clone(),
            Self::Element => first.element_type(),
            Self::Fixed(t) => t,
        }
    }
}

impl Type {
    pub fn element_type(&self) -> Type {
        match self {
            Self::Array(item) => item.as_ref().clone(),
            Self::Text => Type::Int,
            _ => Type::Void,
        }
    }
}

impl Unary {
    pub fn output(self) -> ScalarOutput {
        match self {
            Unary::Negate | Unary::Abs | Unary::GroupMin | Unary::GroupMax => ScalarOutput::First,
            Unary::FloatToInt | Unary::Len | Unary::ImageFrames => ScalarOutput::Fixed(Type::Int),
            Unary::Not => ScalarOutput::Fixed(Type::Bool),
            Unary::FontHeight | Unary::ImageWidth | Unary::ImageHeight | Unary::ImageRate => {
                ScalarOutput::Fixed(Type::Float)
            }
            Unary::Invert => ScalarOutput::Fixed(Type::Color),
            Unary::Sin
            | Unary::Cos
            | Unary::Tan
            | Unary::Exp
            | Unary::Log
            | Unary::Floor
            | Unary::Ceil
            | Unary::Round
            | Unary::Sqrt
            | Unary::IntToFloat
            | Unary::Smoothstep
            | Unary::Rand
            | Unary::Hue
            | Unary::Red
            | Unary::Green
            | Unary::Blue
            | Unary::Saturation
            | Unary::Intensity
            | Unary::Live => ScalarOutput::Fixed(Type::Float),
        }
    }
}

impl Binary {
    pub fn output(self) -> ScalarOutput {
        match self {
            Binary::Add
            | Binary::Subtract
            | Binary::Multiply
            | Binary::Divide
            | Binary::Remainder
            | Binary::Min
            | Binary::Max
            | Binary::ValueOr => ScalarOutput::First,
            Binary::Atan2
            | Binary::CurveSample
            | Binary::CurveIntegral
            | Binary::MarkAt
            | Binary::MarkDuration
            | Binary::GlyphAdvance
            | Binary::Power => ScalarOutput::Fixed(Type::Float),
            Binary::MarkLastIndex => ScalarOutput::Fixed(Type::Int),
            Binary::Less
            | Binary::LessEqual
            | Binary::Greater
            | Binary::GreaterEqual
            | Binary::Equal
            | Binary::NotEqual => ScalarOutput::Fixed(Type::Bool),
            Binary::GradientSample => ScalarOutput::Fixed(Type::Color),
            Binary::Index | Binary::Entry => ScalarOutput::Element,
        }
    }
}

impl Ternary {
    pub fn output(self) -> ScalarOutput {
        match self {
            Ternary::Mix => ScalarOutput::First,
            Ternary::Clamp
            | Ternary::CurveFirstCrossing
            | Ternary::CurveLastCrossing
            | Ternary::TrackAt => ScalarOutput::Fixed(Type::Float),
            Ternary::MarkText | Ternary::Partition => ScalarOutput::Fixed(Type::Int),
            Ternary::Rgb | Ternary::Hsv => ScalarOutput::Fixed(Type::Color),
        }
    }
}

impl Quaternary {
    pub fn output(self) -> ScalarOutput {
        ScalarOutput::Fixed(match self {
            Self::GlyphCoverage => Type::Float,
            Self::ImageColor => Type::Color,
        })
    }
}

fn hash_value<H: Hasher>(value: &Value, state: &mut H) {
    core::mem::discriminant(value).hash(state);
    match value {
        Value::Void => {}
        Value::Int(value) => value.hash(state),
        Value::Float(value) => value.to_bits().hash(state),
        Value::Bool(value) => value.hash(state),
        Value::Color(value) => value.hash(state),
        Value::Enum(value) => value.hash(state),
        Value::Marks(value) => value.hash(state),
        Value::Track(value) => value.hash(state),
        Value::Font(value) => value.hash(state),
        Value::Image(value) => value.hash(state),
        Value::Curve(value) => {
            for point in &value.points {
                point.position.to_bits().hash(state);
                point.value.to_bits().hash(state);
            }
        }
        Value::Gradient(value) => {
            for stop in &value.stops {
                stop.position.to_bits().hash(state);
                stop.color.hash(state);
            }
        }
        Value::Array(items) => {
            items.len().hash(state);
            for item in items.iter() {
                hash_value(item, state);
            }
        }
    }
}

/// A parameter leaf: its type, the domain its value varies in, and the range
/// its declaration promises every value lies in.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub ty: Type,
    pub domain: Domain,
    pub range: Option<(f64, f64)>,
}

use crate::{Color, FloatBinary, FloatUnary, sampling};
/// Missing is a scalar value, distinct from the evaluator's inability
/// to observe a node (None). Array entries cross this boundary on lookup.
pub fn numeric(value: Value) -> Value {
    match value {
        Value::Float(x) => Value::Float(sampling::real(x)),
        Value::Color(c) => Value::Color(sampling::real_color(c)),
        other => other,
    }
}

pub fn unary(op: Unary, value: &Value) -> Option<Value> {
    use Unary::*;
    let float = |op| Some(Value::Float(sampling::float_unary(op, as_float(value)?)));
    match op {
        Negate => match value {
            Value::Int(value) => Some(Value::Int(value.wrapping_neg())),
            _ => Some(Value::Float(-as_float(value)?)),
        },
        Not => Some(Value::Bool(!as_bool(value)?)),
        Abs => match value {
            Value::Int(value) => Some(Value::Int(value.wrapping_abs())),
            _ => float(FloatUnary::Abs),
        },
        Floor => float(FloatUnary::Floor),
        Ceil => float(FloatUnary::Ceil),
        Round => float(FloatUnary::Round),
        Sqrt => float(FloatUnary::Sqrt),
        IntToFloat => Some(Value::Float(as_int(value)? as f32)),
        // `as` truncates toward zero, saturates, and maps NaN to zero.
        FloatToInt => Some(Value::Int(as_float(value)? as i32)),
        Smoothstep => Some(Value::Float(sampling::smoothstep(as_float(value)?))),
        Rand => Some(Value::Float(sampling::deterministic_random_seed(as_float(
            value,
        )?))),
        Hue => Some(Value::Float(sampling::color_hue(as_color(value)?))),
        Red => Some(Value::Float(as_color(value)?.red)),
        Green => Some(Value::Float(as_color(value)?.green)),
        Blue => Some(Value::Float(as_color(value)?.blue)),
        Saturation => Some(Value::Float(sampling::color_saturation(as_color(value)?))),
        Intensity => Some(Value::Float(sampling::color_intensity(as_color(value)?))),
        Invert => Some(Value::Color(sampling::invert_color(as_color(value)?))),
        Len => match value {
            Value::Array(items) => Some(Value::Int(items.len() as i32)),
            Value::Marks(marks) => Some(Value::Int(marks.len() as i32)),
            _ => None,
        },
        ImageWidth | ImageHeight | ImageRate | ImageFrames => match value {
            Value::Image(image) => Some(match op {
                ImageWidth => Value::Float(image.width as f32),
                ImageHeight => Value::Float(image.height as f32),
                ImageRate => Value::Float(image.rate),
                _ => Value::Int(image.frames as i32),
            }),
            _ => None,
        },
        Live | GroupMin | GroupMax => None,
        FontHeight => match value {
            Value::Font(font) => Some(Value::Float(font.height)),
            _ => None,
        },
        Sin | Tan if as_float(value) == Some(0.0) => Some(Value::Float(0.0)),
        Cos if as_float(value) == Some(0.0) => Some(Value::Float(1.0)),
        Sin | Cos | Tan | Exp | Log => None,
    }
}

pub fn binary(op: Binary, left: &Value, right: &Value, ty: &Type) -> Option<Value> {
    use Binary::*;
    let floats = || Some((as_float(left)?, as_float(right)?));
    let ints = || Some((as_int(left)?, as_int(right)?));
    let int_left = matches!(left, Value::Int(_));
    Some(match op {
        Add | Subtract | Multiply | Divide | Remainder | Min | Max if int_left => {
            let (a, b) = ints()?;
            Value::Int(match op {
                Add => a.wrapping_add(b),
                Subtract => a.wrapping_sub(b),
                Multiply => a.wrapping_mul(b),
                Divide => sampling::int_floor_divide(a, b),
                Remainder => sampling::int_remainder(a, b),
                Min => a.min(b),
                _ => a.max(b),
            })
        }
        // Per channel, by a color or by one float for every channel.
        Add | Subtract | Multiply | Divide | Min | Max | ValueOr
            if matches!(left, Value::Color(_)) =>
        {
            let a = as_color(left)?;
            let b = match right {
                Value::Color(b) => *b,
                _ => {
                    let scale = as_float(right)?;
                    Color {
                        red: scale,
                        green: scale,
                        blue: scale,
                    }
                }
            };
            let op = match op {
                Add => FloatBinary::Add,
                Subtract => FloatBinary::Subtract,
                Multiply => FloatBinary::Multiply,
                Divide => FloatBinary::Divide,
                Min => FloatBinary::Min,
                ValueOr => FloatBinary::ValueOr,
                _ => FloatBinary::Max,
            };
            Value::Color(sampling::per_channel(a, b, |a, b| {
                sampling::float_binary(op, a, b)
            }))
        }
        Add => floats().map(|(a, b)| Value::Float(a + b))?,
        Subtract => floats().map(|(a, b)| Value::Float(a - b))?,
        Multiply => floats().map(|(a, b)| Value::Float(a * b))?,
        Divide => floats().map(|(a, b)| Value::Float(a / b))?,
        Remainder => floats().map(|(a, b)| Value::Float(sampling::float_remainder(a, b)))?,
        Min => {
            floats().map(|(a, b)| Value::Float(sampling::float_binary(FloatBinary::Min, a, b)))?
        }
        Max => {
            floats().map(|(a, b)| Value::Float(sampling::float_binary(FloatBinary::Max, a, b)))?
        }
        ValueOr => floats()
            .map(|(a, b)| Value::Float(sampling::float_binary(FloatBinary::ValueOr, a, b)))?,
        Less | LessEqual | Greater | GreaterEqual if int_left => {
            let (a, b) = ints()?;
            Value::Bool(match op {
                Less => a < b,
                LessEqual => a <= b,
                Greater => a > b,
                _ => a >= b,
            })
        }
        Less => floats().map(|(a, b)| Value::Bool(a < b))?,
        LessEqual => floats().map(|(a, b)| Value::Bool(a <= b))?,
        Greater => floats().map(|(a, b)| Value::Bool(a > b))?,
        GreaterEqual => floats().map(|(a, b)| Value::Bool(a >= b))?,
        Equal => Value::Bool(scalar_equal(left, right)?),
        NotEqual => Value::Bool(!scalar_equal(left, right)?),
        GradientSample => match left {
            Value::Gradient(gradient) => {
                Value::Color(sampling::sample_gradient(gradient, as_float(right)?))
            }
            _ => return None,
        },
        CurveSample => match left {
            Value::Curve(curve) => Value::Float(
                sampling::CurveTables::new(&curve.points)
                    .view()
                    .sample(as_float(right)?),
            ),
            _ => return None,
        },
        CurveIntegral => match left {
            Value::Curve(curve) => Value::Float(
                sampling::CurveTables::new(&curve.points)
                    .view()
                    .integral(as_float(right)?),
            ),
            _ => return None,
        },
        Index | Entry => match left {
            Value::Array(items) if items.is_empty() => ty.default_value(),
            Value::Array(items) => {
                items[sampling::clamp_array_index(as_int(right)?, items.len())].clone()
            }
            _ => return None,
        },
        MarkAt => match left {
            Value::Marks(marks) => Value::Float(sampling::mark_at(&marks.view(), as_int(right)?)),
            _ => return None,
        },
        GlyphAdvance => match left {
            Value::Font(font) => {
                Value::Float(sampling::glyph_advance(&font.view(), as_int(right)?))
            }
            _ => return None,
        },
        MarkDuration => match left {
            Value::Marks(marks) => {
                Value::Float(sampling::mark_duration(&marks.view(), as_int(right)?))
            }
            _ => return None,
        },
        MarkLastIndex => match left {
            Value::Marks(marks) => Value::Int(sampling::previous_mark_index(
                &marks.view(),
                as_float(right)?,
                &core::cell::Cell::new(0),
            )),
            _ => return None,
        },
        // The general power is transcendental, so playback computes it.
        Power => return None,
        Atan2 => return None,
    })
}

pub fn ternary(op: Ternary, a: &Value, b: &Value, c: &Value) -> Option<Value> {
    Some(match op {
        Ternary::Clamp => Value::Float(sampling::clamp_float(
            as_float(a)?,
            as_float(b)?,
            as_float(c)?,
        )),
        Ternary::Mix if matches!(a, Value::Color(_)) => Value::Color(sampling::mix_colors(
            as_color(a)?,
            as_color(b)?,
            as_float(c)?,
        )),
        Ternary::Mix => {
            let (left, right, amount) = (as_float(a)?, as_float(b)?, as_float(c)?);
            Value::Float(left + (right - left) * amount)
        }
        Ternary::Rgb => Value::Color(sampling::rgb(as_float(a)?, as_float(b)?, as_float(c)?)),
        Ternary::Hsv => Value::Color(sampling::hsv(as_float(a)?, as_float(b)?, as_float(c)?)),
        Ternary::MarkText => match a {
            Value::Marks(marks) => Value::Int(sampling::mark_label_char(
                &marks.view(),
                as_int(b)?,
                as_int(c)?,
            )),
            _ => return None,
        },
        Ternary::Partition => match a {
            Value::Array(entries) => {
                let len = (as_int(b)?.max(0) as usize).min(entries.len());
                let at_most = |entry: &Value| match (entry, c) {
                    (Value::Float(entry), Value::Float(value)) => Some(entry <= value),
                    _ => None,
                };
                let mut count = 0;
                for entry in &entries[..len] {
                    if !at_most(entry)? {
                        break;
                    }
                    count += 1;
                }
                Value::Int(count)
            }
            _ => return None,
        },
        Ternary::TrackAt => match a {
            Value::Track(track) => {
                Value::Float(sampling::track_at(&track.view(), as_int(b)?, as_float(c)?))
            }
            _ => return None,
        },
        Ternary::CurveFirstCrossing => match a {
            Value::Curve(curve) => Value::Float(
                sampling::CurveTables::new(&curve.points)
                    .view()
                    .crossing(as_float(b)?, as_float(c)?),
            ),
            _ => return None,
        },
        Ternary::CurveLastCrossing => match a {
            Value::Curve(curve) => Value::Float(
                sampling::CurveTables::new(&curve.points)
                    .view()
                    .last_crossing(as_float(b)?, as_float(c)?),
            ),
            _ => return None,
        },
    })
}

/// The value of a reduction with no contributions. `first` and `last` use
/// their default instead.
pub fn reduce_identity(reducer: Reducer, ty: &Type) -> Option<Value> {
    Some(match (reducer, ty) {
        (Reducer::Max | Reducer::Min, Type::Float) => Value::Float(f32::NAN),
        (Reducer::Sum, Type::Float) => Value::Float(0.0),
        (Reducer::Max, Type::Int) => Value::Int(i32::MIN),
        (Reducer::Min, Type::Int) => Value::Int(i32::MAX),
        (Reducer::Sum, Type::Int) => Value::Int(0),
        (Reducer::Max | Reducer::Sum, Type::Color) => Value::Color(Color::BLACK),
        (Reducer::Any, Type::Bool) => Value::Bool(false),
        (Reducer::All, Type::Bool) => Value::Bool(true),
        _ => return None,
    })
}

impl Reducer {
    pub fn combine(self) -> Option<Binary> {
        match self {
            Self::Max => Some(Binary::Max),
            Self::Min => Some(Binary::Min),
            Self::Sum => Some(Binary::Add),
            _ => None,
        }
    }
}

pub fn combine(reducer: Reducer, accumulator: &Value, value: &Value) -> Option<Value> {
    binary(reducer.combine()?, accumulator, value, &Type::Void)
}

/// Equality of two scalars of one type; resources are never compared.
fn scalar_equal(left: &Value, right: &Value) -> Option<bool> {
    Some(match (left, right) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Color(a), Value::Color(b)) => a == b,
        (Value::Enum(a), Value::Enum(b)) => a == b,
        _ => return None,
    })
}

pub fn as_float(value: &Value) -> Option<f32> {
    match value {
        Value::Float(value) => Some(*value),
        _ => None,
    }
}

pub fn as_int(value: &Value) -> Option<i32> {
    match value {
        Value::Int(value) => Some(*value),
        _ => None,
    }
}

pub fn as_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(value) => Some(*value),
        _ => None,
    }
}

pub fn as_color(value: &Value) -> Option<Color> {
    match value {
        Value::Color(value) => Some(*value),
        _ => None,
    }
}
