//! The effect language's builtin names: functions, context values, methods,
//! reducers and type names. Each is listed once here; name resolution, type
//! checking, editor analysis and `docs/effect_builtins.md` all read these
//! tables.
use super::check::{Checker, Val};
use super::syntax::lexer::TextSpan;
use crate::ir::{Binary, Context, Node, Op, Quaternary, Reducer, Ternary, Unary};
use core::fmt::Write;
use donder_runtime_types::{Identifier, Type};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BuiltinGroup {
    Math,
    Rounding,
    MissingValues,
    Color,
    Resources,
    Events,
    Random,
    Collections,
    Points,
    Audio,
    Text,
    Images,
}

impl BuiltinGroup {
    const ALL: [Self; 12] = [
        Self::Math,
        Self::Rounding,
        Self::MissingValues,
        Self::Color,
        Self::Resources,
        Self::Events,
        Self::Random,
        Self::Collections,
        Self::Points,
        Self::Audio,
        Self::Text,
        Self::Images,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Math => "Math",
            Self::Rounding => "Rounding and conversion",
            Self::MissingValues => "Missing values",
            Self::Color => "Color",
            Self::Resources => "Curves and gradients",
            Self::Events => "Marks and crossings",
            Self::Random => "Randomness",
            Self::Collections => "Collections",
            Self::Points => "Points",
            Self::Audio => "Audio",
            Self::Text => "Text",
            Self::Images => "Images",
        }
    }
}

/// What an argument of a builtin takes.
#[derive(Debug)]
pub(crate) enum ArgType {
    /// A value of this type; a float also takes an int, widened.
    Is(Type),
    /// An array of any items.
    Array,
    /// A text: a `text` value or a table of character codes.
    Text,
    /// A point: a tuple of numbers, or one number.
    Point,
}

/// How an argument fits an [`ArgType`], best first.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub(crate) enum Fit {
    Exact,
    /// An int where a float is taken.
    Widened,
    /// A float where an int is taken, rounded down.
    Floored,
}

impl ArgType {
    pub(crate) fn fit(&self, actual: &Type) -> Option<Fit> {
        match (self, actual) {
            (Self::Is(expected), actual) if expected == actual => Some(Fit::Exact),
            (Self::Is(Type::Float), Type::Int) => Some(Fit::Widened),
            (Self::Is(Type::Int), Type::Float) => Some(Fit::Floored),
            (Self::Array, Type::Array(_)) => Some(Fit::Exact),
            (Self::Text, Type::Text) => Some(Fit::Exact),
            (Self::Text, Type::Array(item)) if **item == Type::Int => Some(Fit::Exact),
            _ => None,
        }
    }

    /// The type as scripts spell it.
    pub(crate) fn text(&self) -> String {
        match self {
            Self::Is(ty) => type_text(ty),
            Self::Array => format!("{ARRAY_WORD}<T>"),
            Self::Text => "text".into(),
            Self::Point => "(float, ...)".into(),
        }
    }

    /// The type as diagnostics name it.
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Is(ty) => describe(ty),
            Self::Array => format!("an {ARRAY_WORD}"),
            Self::Text => "a text".into(),
            Self::Point => "a point".into(),
        }
    }
}

/// What a call of one signature becomes in the IR.
#[derive(Debug)]
pub(crate) enum Lowering {
    Unary(Unary),
    Binary(Binary),
    Ternary(Ternary),
    /// Several operations, built from the arguments.
    Expand(fn(&mut Checker, &[Node]) -> Node),
    /// The integral of the float parameter the argument names.
    Integral,
    /// A read of an analysis of the sequence's audio.
    Audio(super::audio::AudioKind),
    /// Several operations on points, built from the argument values.
    Points(fn(&mut Checker, &[Val], &[TextSpan]) -> Option<Val>),
}

/// One way to call a builtin: argument names with types, the result type,
/// and the operation it lowers to.
#[derive(Debug)]
pub(crate) struct Signature {
    pub(crate) args: &'static [(&'static str, ArgType)],
    result: ArgType,
    pub(crate) lowering: Lowering,
}

#[derive(Debug)]
pub struct Builtin {
    pub name: &'static str,
    group: BuiltinGroup,
    /// Whether more arguments than the longest signature takes fold left
    /// through it: `min(a, b, c)` is `min(min(a, b), c)`.
    pub(crate) repeats: bool,
    /// Overloads: a call takes the one its arguments fit best, preferring
    /// exact fits, then ints widened to floats, then floats rounded down to
    /// ints.
    pub(crate) signatures: &'static [Signature],
    pub(crate) summary: &'static str,
    /// Edge cases: NaN, ranges, units and conversions.
    pub(crate) details: &'static str,
    pub(crate) example: &'static str,
}

impl Builtin {
    /// `name(a: float, b: int) -> float`, with `...` where arguments repeat.
    pub(crate) fn label(&self, signature: &Signature) -> String {
        let mut args = signature
            .args
            .iter()
            .map(|(arg, ty)| format!("{arg}: {}", ty.text()))
            .collect::<Vec<_>>();
        if self.repeats && signature.args.len() == self.longest() {
            args.push("...".into());
        }
        format!(
            "{}({}) -> {}",
            self.name,
            args.join(", "),
            signature.result.text()
        )
    }

    /// The most arguments one signature takes.
    pub(crate) fn longest(&self) -> usize {
        self.signatures
            .iter()
            .map(|signature| signature.args.len())
            .max()
            .unwrap_or(0)
    }

    /// The argument counts a call may have, as diagnostics state them.
    pub(crate) fn arity_text(&self) -> String {
        let mut counts = self
            .signatures
            .iter()
            .map(|signature| signature.args.len())
            .collect::<Vec<_>>();
        counts.sort_unstable();
        counts.dedup();
        let plural = |count: usize| if count == 1 { "" } else { "s" };
        let last = *counts.last().unwrap_or(&0);
        if self.repeats {
            return format!("{} or more arguments", counts[0]);
        }
        match counts.split_last() {
            Some((_, [])) => format!("{last} argument{}", plural(last)),
            Some((_, rest)) => format!(
                "{} or {last} arguments",
                rest.iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            None => unreachable!("a builtin has a signature"),
        }
    }
}

const fn sig(
    args: &'static [(&'static str, ArgType)],
    result: Type,
    lowering: Lowering,
) -> Signature {
    Signature {
        args,
        result: ArgType::Is(result),
        lowering,
    }
}

const fn points(
    args: &'static [(&'static str, ArgType)],
    result: ArgType,
    lowering: fn(&mut Checker, &[Val], &[TextSpan]) -> Option<Val>,
) -> Signature {
    Signature {
        args,
        result,
        lowering: Lowering::Points(lowering),
    }
}

const INT: ArgType = ArgType::Is(Type::Int);
const FLOAT: ArgType = ArgType::Is(Type::Float);
const COLOR: ArgType = ArgType::Is(Type::Color);
const BOOL: ArgType = ArgType::Is(Type::Bool);
const CURVE: ArgType = ArgType::Is(Type::Curve);
const MARKS: ArgType = ArgType::Is(Type::Marks);
const ANY_ARRAY: ArgType = ArgType::Array;
const TEXT: ArgType = ArgType::Text;
const FONT: ArgType = ArgType::Is(Type::Font);
const IMAGE: ArgType = ArgType::Is(Type::Image);
const X: &[(&str, ArgType)] = &[("x", FLOAT)];
const POINT: ArgType = ArgType::Point;

/// The most characters a text holds, as tables count them.
const TEXT_LENGTH: i32 = donder_runtime_types::TEXT_LENGTH as i32;

use BuiltinGroup as G;
use Lowering::{Binary as B, Expand as E, Ternary as T, Unary as U};

pub const BUILTINS: &[Builtin] = &[
    Builtin {
        name: "sin",
        group: G::Math,
        repeats: false,
        signatures: &[sig(X, Type::Float, U(Unary::Sin))],
        summary: "Sine of an angle in radians.",
        details: "NaN gives NaN. Never folded at compile time, so host and device agree.",
        example: "let wave = sin(time * TAU);",
    },
    Builtin {
        name: "cos",
        group: G::Math,
        repeats: false,
        signatures: &[sig(X, Type::Float, U(Unary::Cos))],
        summary: "Cosine of an angle in radians.",
        details: "NaN gives NaN.",
        example: "let wave = cos(pixel.fraction * PI);",
    },
    Builtin {
        name: "tan",
        group: G::Math,
        repeats: false,
        signatures: &[sig(X, Type::Float, U(Unary::Tan))],
        summary: "Tangent of an angle in radians.",
        details: "Grows without bound near odd multiples of PI / 2. NaN gives NaN.",
        example: "let slope = tan(angle);",
    },
    Builtin {
        name: "atan2",
        group: G::Math,
        repeats: false,
        signatures: &[sig(
            &[("y", FLOAT), ("x", FLOAT)],
            Type::Float,
            B(Binary::Atan2),
        )],
        summary: "Angle of the point (x, y) from the positive x axis, in radians from -PI to PI.",
        details: "Note the argument order: y first.",
        example: "let angle = atan2(pixel.y - 1, pixel.x - 1);",
    },
    Builtin {
        name: "length",
        group: G::Points,
        repeats: false,
        signatures: &[points(&[("point", POINT)], FLOAT, Checker::length)],
        summary: "How far a point is from the origin: the square root of the sum of its coordinates' squares.",
        details: "Takes a tuple of any number of coordinates.",
        example: "let radius = length((pixel.x - center_x, pixel.y - center_y));",
    },
    Builtin {
        name: "distance",
        group: G::Points,
        repeats: false,
        signatures: &[points(
            &[("a", POINT), ("b", POINT)],
            FLOAT,
            Checker::distance,
        )],
        summary: "How far apart two points of the same dimension are.",
        details: "",
        example: "let near = distance((pixel.x, pixel.y), (x, y)) < radius;",
    },
    Builtin {
        name: "dot",
        group: G::Points,
        repeats: false,
        signatures: &[points(&[("a", POINT), ("b", POINT)], FLOAT, Checker::dot)],
        summary: "The sum of the products of two points' coordinates.",
        details: "With a direction of length one, how far along it a point lies.",
        example: "let along = dot((pixel.x, pixel.y), (cos(angle), sin(angle)));",
    },
    Builtin {
        name: "normalize",
        group: G::Points,
        repeats: false,
        signatures: &[points(&[("point", POINT)], POINT, Checker::normalize)],
        summary: "The point scaled to length one, keeping its direction.",
        details: "The origin has no direction and gives NaN.",
        example: "let direction = normalize((dx, dy));",
    },
    Builtin {
        name: "rotate",
        group: G::Points,
        repeats: false,
        signatures: &[points(
            &[("point", POINT), ("angle", FLOAT)],
            POINT,
            Checker::rotate,
        )],
        summary: "A point `(x, y)` turned `angle` radians counterclockwise about the origin.",
        details: "",
        example: "let (u, v) = rotate((pixel.x, pixel.y), radians(direction));",
    },
    Builtin {
        name: "radians",
        group: G::Math,
        repeats: false,
        signatures: &[sig(&[("degrees", FLOAT)], Type::Float, E(radians))],
        summary: "An angle in degrees, in radians.",
        details: "",
        example: "let turned = sin(radians(direction));",
    },
    Builtin {
        name: "degrees",
        group: G::Math,
        repeats: false,
        signatures: &[sig(&[("radians", FLOAT)], Type::Float, E(degrees))],
        summary: "An angle in radians, in degrees.",
        details: "",
        example: "let heading = degrees(atan2(dy, dx));",
    },
    Builtin {
        name: "sqrt",
        group: G::Math,
        repeats: false,
        signatures: &[sig(X, Type::Float, U(Unary::Sqrt))],
        summary: "Square root.",
        details: "Negative numbers and NaN give NaN.",
        example: "let distance = sqrt(dx * dx + dy * dy);",
    },
    Builtin {
        name: "exp",
        group: G::Math,
        repeats: false,
        signatures: &[sig(X, Type::Float, U(Unary::Exp))],
        summary: "e raised to `x`.",
        details: "Overflow and missing inputs give missing.",
        example: "let decay = exp(-age * 4.0);",
    },
    Builtin {
        name: "log",
        group: G::Math,
        repeats: false,
        signatures: &[sig(X, Type::Float, U(Unary::Log))],
        summary: "Natural logarithm.",
        details: "Nonpositive or missing inputs give missing.",
        example: "let octave = log(frequency / 440.0) / log(2.0);",
    },
    Builtin {
        name: "pow",
        group: G::Math,
        repeats: false,
        signatures: &[
            sig(&[("base", FLOAT), ("exponent", INT)], Type::Float, E(power)),
            sig(
                &[("base", FLOAT), ("exponent", FLOAT)],
                Type::Float,
                B(Binary::Power),
            ),
        ],
        summary: "`base` raised to `exponent`.",
        details: "Integer exponents convert to float. A small constant exponent can become a shared product. A negative base with a fractional exponent gives NaN.",
        example: "let falloff = pow(1.0 - progress, 3);",
    },
    Builtin {
        name: "abs",
        group: G::Math,
        repeats: false,
        signatures: &[
            sig(&[("x", INT)], Type::Int, U(Unary::Abs)),
            sig(X, Type::Float, U(Unary::Abs)),
        ],
        summary: "Absolute value; an int stays an int.",
        details: "The int minimum wraps to itself, like negation.",
        example: "let distance = abs(pixel.index - center);",
    },
    Builtin {
        name: "sign",
        group: G::Math,
        repeats: false,
        signatures: &[
            sig(&[("x", INT)], Type::Int, E(int_sign)),
            sig(X, Type::Float, E(float_sign)),
        ],
        summary: "-1, 0 or 1 by the sign of `x`; an int stays an int.",
        details: "A float zero keeps its sign and NaN stays NaN.",
        example: "let direction = sign(velocity);",
    },
    Builtin {
        name: "min",
        group: G::Math,
        repeats: true,
        signatures: &[
            sig(&[("a", INT), ("b", INT)], Type::Int, B(Binary::Min)),
            sig(&[("a", FLOAT), ("b", FLOAT)], Type::Float, B(Binary::Min)),
            sig(&[("a", COLOR), ("b", COLOR)], Type::Color, B(Binary::Min)),
        ],
        summary: "The smallest argument, of two or more. Ints give an int; colors take the smallest of each channel.",
        details: "NaN in any float argument gives NaN.",
        example: "let nearest = min(left, right, top, bottom);",
    },
    Builtin {
        name: "max",
        group: G::Math,
        repeats: true,
        signatures: &[
            sig(&[("a", INT), ("b", INT)], Type::Int, B(Binary::Max)),
            sig(&[("a", FLOAT), ("b", FLOAT)], Type::Float, B(Binary::Max)),
            sig(&[("a", COLOR), ("b", COLOR)], Type::Color, B(Binary::Max)),
        ],
        summary: "The largest argument, of two or more. Ints give an int; colors take the largest of each channel.",
        details: "NaN in any float argument gives NaN.",
        example: "let first = max(-radius, -pixel.index);",
    },
    Builtin {
        name: "clamp",
        group: G::Math,
        repeats: false,
        signatures: &[
            sig(X, Type::Float, E(clamp_unit)),
            sig(
                &[("x", INT), ("low", INT), ("high", INT)],
                Type::Int,
                E(int_clamp),
            ),
            sig(
                &[("x", FLOAT), ("low", FLOAT), ("high", FLOAT)],
                Type::Float,
                T(Ternary::Clamp),
            ),
        ],
        summary: "`x` limited to `low..=high`, or to 0..1 without them. Three ints give an int.",
        details: "NaN in any float argument gives NaN. Clamping applies `low` first, so `low > high` gives `high`.",
        example: "let level = clamp(age / fade);",
    },
    Builtin {
        name: "mix",
        group: G::Math,
        repeats: false,
        signatures: &[
            sig(
                &[("a", FLOAT), ("b", FLOAT), ("t", FLOAT)],
                Type::Float,
                T(Ternary::Mix),
            ),
            sig(
                &[("a", COLOR), ("b", COLOR), ("t", FLOAT)],
                Type::Color,
                T(Ternary::Mix),
            ),
        ],
        summary: "Linear interpolation from `a` at `t = 0` to `b` at `t = 1`.",
        details: "`t` outside 0..1 extrapolates. A NaN `t` gives NaN.",
        example: "let color = mix(#ff0000, #0000ff, pixel.fraction);",
    },
    Builtin {
        name: "smoothstep",
        group: G::Math,
        repeats: false,
        signatures: &[sig(
            &[("low", FLOAT), ("high", FLOAT), ("x", FLOAT)],
            Type::Float,
            E(smoothstep),
        )],
        summary: "0 below `low`, 1 above `high`, and a smooth cubic between.",
        details: "Equal endpoints give missing for every input.",
        example: "let edge = smoothstep(0.4, 0.6, pixel.fraction);",
    },
    Builtin {
        name: "step",
        group: G::Math,
        repeats: false,
        signatures: &[sig(&[("edge", FLOAT), ("x", FLOAT)], Type::Float, E(step))],
        summary: "0 when `x < edge`, otherwise 1.",
        details: "NaN in either argument gives NaN.",
        example: "let on = step(0.5, progress);",
    },
    Builtin {
        name: "integral",
        group: G::Math,
        repeats: false,
        signatures: &[sig(
            &[("parameter", FLOAT)],
            Type::Float,
            Lowering::Integral,
        )],
        summary: "A float parameter integrated over time, in its units times seconds.",
        details: "Integrates from the clip's start in an effect, or the sequence's start in an operator. A fixed value gives `parameter * time`; automation is integrated exactly, so a changing speed or rate never jumps. The argument must name a float parameter.",
        example: "let phase = integral(speed) * TAU;",
    },
    Builtin {
        name: "floor",
        group: G::Rounding,
        repeats: false,
        signatures: &[sig(X, Type::Float, U(Unary::Floor))],
        summary: "The largest whole number at most `x`, as a float.",
        details: "A float passed where an int is taken, as an index, a reduction bound or an int argument, is already rounded down. NaN gives NaN.",
        example: "let step = floor(time * 4.0);",
    },
    Builtin {
        name: "ceil",
        group: G::Rounding,
        repeats: false,
        signatures: &[sig(X, Type::Float, U(Unary::Ceil))],
        summary: "The smallest whole number at least `x`, as a float.",
        details: "NaN gives NaN.",
        example: "let bars = ceil(height / 3.0);",
    },
    Builtin {
        name: "round",
        group: G::Rounding,
        repeats: false,
        signatures: &[sig(X, Type::Float, U(Unary::Round))],
        summary: "The nearest whole number, halves away from zero, as a float.",
        details: "`round(2.5)` is 3 and `round(-2.5)` is -3. NaN gives NaN.",
        example: "let step = round(time * 40.0);",
    },
    Builtin {
        name: "fract",
        group: G::Rounding,
        repeats: false,
        signatures: &[sig(X, Type::Float, E(fract))],
        summary: "The fractional part `x - floor(x)`, in `[0, 1)`.",
        details: "Negative numbers wrap: `fract(-0.25)` is 0.75. Missing gives missing.",
        example: "let phase = fract(time * 0.5 + pixel.fraction);",
    },
    Builtin {
        name: "int",
        group: G::Rounding,
        repeats: false,
        signatures: &[sig(X, Type::Int, U(Unary::FloatToInt))],
        summary: "A float converted to an int, truncating toward zero.",
        details: "Saturates at the int range and turns NaN into zero. Rarely needed: a float where an int is taken is rounded down on its own.",
        example: "let whole = int(progress * 10.0) % 2;",
    },
    Builtin {
        name: "float",
        group: G::Rounding,
        repeats: false,
        signatures: &[
            sig(&[("x", INT)], Type::Float, U(Unary::IntToFloat)),
            sig(X, Type::Float, E(identity)),
            sig(&[("x", BOOL)], Type::Float, E(bool_float)),
        ],
        summary: "A number or bool as a float: `true` is 1 and `false` is 0.",
        details: "Ints widen to floats wherever a float is taken, so this is for bools and for naming the type.",
        example: "let lit = float(pixel.index % 2 == 0);",
    },
    Builtin {
        name: "is_present",
        group: G::MissingValues,
        repeats: false,
        signatures: &[sig(X, Type::Bool, E(is_present))],
        summary: "Whether this optional number has a finite value.",
        details: "For colors, test the desired channel, for example is_present(red(c)).",
        example: "guard is_present(last_beat);",
    },
    Builtin {
        name: "is_nan",
        group: G::MissingValues,
        repeats: false,
        signatures: &[sig(X, Type::Bool, E(is_nan))],
        summary: "Whether `x` is NaN, the missing value.",
        details: "Ordered comparisons and equality with NaN are false. Inequality is true.",
        example: "guard !is_nan(last_beat);",
    },
    Builtin {
        name: "value_or",
        group: G::MissingValues,
        repeats: true,
        signatures: &[
            sig(
                &[("x", FLOAT), ("replacement", FLOAT)],
                Type::Float,
                B(Binary::ValueOr),
            ),
            sig(
                &[("x", COLOR), ("replacement", COLOR)],
                Type::Color,
                B(Binary::ValueOr),
            ),
        ],
        summary: "First present value, independently for each channel of a color.",
        details: "Every argument is always computed; use an `if` when a replacement is expensive.",
        example: "let age = value_or(time - mark_at(beats, mark_last_index(beats, time)), 1000.0);",
    },
    Builtin {
        name: "rgb",
        group: G::Color,
        repeats: false,
        signatures: &[sig(
            &[("red", FLOAT), ("green", FLOAT), ("blue", FLOAT)],
            Type::Color,
            T(Ternary::Rgb),
        )],
        summary: "A color from three float channels.",
        details: "Channels may lie outside 0..1 until the color is written, which clamps them; a NaN channel is written as zero.",
        example: "let warm = rgb(1.0, 0.6, 0.2);",
    },
    Builtin {
        name: "hsv",
        group: G::Color,
        repeats: false,
        signatures: &[sig(
            &[("hue", FLOAT), ("saturation", FLOAT), ("value", FLOAT)],
            Type::Color,
            T(Ternary::Hsv),
        )],
        summary: "A color from hue in turns, saturation and value in 0..1.",
        details: "Hue wraps in both directions, so 1.25 is 0.25. Zero chroma gives gray even when hue is missing.",
        example: "let rainbow = hsv(pixel.fraction + time * 0.1, 1.0, 1.0);",
    },
    Builtin {
        name: "hue",
        group: G::Color,
        repeats: false,
        signatures: &[sig(&[("color", COLOR)], Type::Float, U(Unary::Hue))],
        summary: "A color's hue in turns, in `[0, 1)`.",
        details: "Grays have hue zero.",
        example: "let shifted = hsv(hue(source) + 0.5, saturation(source), intensity(source));",
    },
    Builtin {
        name: "saturation",
        group: G::Color,
        repeats: false,
        signatures: &[sig(&[("color", COLOR)], Type::Float, U(Unary::Saturation))],
        summary: "HSV saturation, normally in 0..1 for nonnegative channels.",
        details: "Grays have saturation zero.",
        example: "let pastel = saturation(source) < 0.5;",
    },
    Builtin {
        name: "intensity",
        group: G::Color,
        repeats: false,
        signatures: &[sig(&[("color", COLOR)], Type::Float, U(Unary::Intensity))],
        summary: "A color's HSV value: its brightest channel as a fraction of full brightness.",
        details: "The maximum raw channel can be negative or greater than one.",
        example: "let masked = source * intensity(mask);",
    },
    Builtin {
        name: "red",
        group: G::Color,
        repeats: false,
        signatures: &[sig(&[("color", COLOR)], Type::Float, U(Unary::Red))],
        summary: "A color's raw red channel.",
        details: "`rgb(red(c), green(c), blue(c))` is `c` again.",
        example: "let warmth = red(source) - blue(source);",
    },
    Builtin {
        name: "green",
        group: G::Color,
        repeats: false,
        signatures: &[sig(&[("color", COLOR)], Type::Float, U(Unary::Green))],
        summary: "A color's raw green channel.",
        details: "",
        example: "let swapped = rgb(green(source), red(source), blue(source));",
    },
    Builtin {
        name: "blue",
        group: G::Color,
        repeats: false,
        signatures: &[sig(&[("color", COLOR)], Type::Float, U(Unary::Blue))],
        summary: "A color's raw blue channel.",
        details: "",
        example: "let gray = (red(source) + green(source) + blue(source)) / 3.0;",
    },
    Builtin {
        name: "invert",
        group: G::Color,
        repeats: false,
        signatures: &[sig(&[("color", COLOR)], Type::Color, U(Unary::Invert))],
        summary: "Each channel complemented: full brightness minus the channel.",
        details: "Inverting black gives white.",
        example: "invert(input)",
    },
    Builtin {
        name: "curve_integral",
        group: G::Resources,
        repeats: false,
        signatures: &[sig(
            &[("curve", CURVE), ("position", FLOAT)],
            Type::Float,
            B(Binary::CurveIntegral),
        )],
        summary: "The area under the curve from position 0 to `position`.",
        details: "End values are held beyond the authored points, so the area keeps growing past them; a negative position gives a negative area. Multiply by `duration` to integrate a rate over the clip's seconds. An empty curve or a NaN position gives NaN.",
        example: "let spawned = curve_integral(rate, progress) * duration;",
    },
    Builtin {
        name: "mark_last_index",
        group: G::Events,
        repeats: false,
        signatures: &[sig(
            &[("marks", MARKS), ("time", FLOAT)],
            Type::Int,
            B(Binary::MarkLastIndex),
        )],
        summary: "The zero-based index of the last mark at or before `time`.",
        details: "-1 before the first mark.",
        example: "let beat = mark_last_index(beats, time);",
    },
    Builtin {
        name: "mark_at",
        group: G::Events,
        repeats: false,
        signatures: &[sig(
            &[("marks", MARKS), ("index", INT)],
            Type::Float,
            B(Binary::MarkAt),
        )],
        summary: "The time in seconds of the mark at `index`.",
        details: "NaN outside `0..len(marks)`.",
        example: "let next = mark_at(beats, beat + 1);",
    },
    Builtin {
        name: "image_color",
        group: G::Images,
        repeats: false,
        signatures: &[sig(
            &[("image", IMAGE), ("frame", INT), ("x", FLOAT), ("y", FLOAT)],
            Type::Color,
            E(image_color),
        )],
        summary: "Frame `frame` of the image at `x` pixels right of its left edge and `y` up from its bottom.",
        details: "Colors blend between the centers of its pixels, and fade to black past its edges. Frames repeat, so `frame` may count up forever; a still picture has one frame. The image is chosen once a frame, not per pixel. Black while the image is prepared, or when its file cannot be read.",
        example: "image_color(picture, int(time * image_rate(picture)), pixel.x * 8.0, pixel.y * 8.0)",
    },
    Builtin {
        name: "image_width",
        group: G::Images,
        repeats: false,
        signatures: &[sig(&[("image", IMAGE)], Type::Float, U(Unary::ImageWidth))],
        summary: "How wide the image is in pixels.",
        details: "0 while the image is prepared, or when its file cannot be read.",
        example: "let x = pixel.fraction * image_width(picture);",
    },
    Builtin {
        name: "image_height",
        group: G::Images,
        repeats: false,
        signatures: &[sig(&[("image", IMAGE)], Type::Float, U(Unary::ImageHeight))],
        summary: "How tall the image is in pixels.",
        details: "0 while the image is prepared, or when its file cannot be read.",
        example: "let y = (pixel.y - target.min_y) / (target.max_y - target.min_y) * image_height(picture);",
    },
    Builtin {
        name: "image_frames",
        group: G::Images,
        repeats: false,
        signatures: &[sig(&[("image", IMAGE)], Type::Int, U(Unary::ImageFrames))],
        summary: "How many frames the image has: 1 for a still picture.",
        details: "0 while the image is prepared, or when its file cannot be read.",
        example: "let last = image_frames(picture) - 1;",
    },
    Builtin {
        name: "image_rate",
        group: G::Images,
        repeats: false,
        signatures: &[sig(&[("image", IMAGE)], Type::Float, U(Unary::ImageRate))],
        summary: "How many frames a second the image shows: 0 for a still picture.",
        details: "",
        example: "let shown = int(time * image_rate(picture)) % image_frames(picture);",
    },
    Builtin {
        name: "glyph_coverage",
        group: G::Text,
        repeats: false,
        signatures: &[sig(
            &[("font", FONT), ("text", TEXT), ("x", FLOAT), ("y", FLOAT)],
            Type::Float,
            E(glyph_coverage),
        )],
        summary: "How much of the point `x`, `y` the text covers, 0..1, in the font's pixels: x from the text's start, y up from the bottom of its line.",
        details: "Characters are smoothed; `step(0.5, coverage)` makes them crisp. Points outside the text are 0. Sample several points for outlines and glow.",
        example: "let ink = glyph_coverage(font, message, pixel.x * 10.0 - time * 20.0, pixel.y * 10.0);",
    },
    Builtin {
        name: "text_width",
        group: G::Text,
        repeats: false,
        signatures: &[sig(
            &[("font", FONT), ("text", TEXT)],
            Type::Float,
            E(text_width),
        )],
        summary: "How wide the text is in the font, in its pixels.",
        details: "",
        example: "let start = -text_width(font, message) * progress;",
    },
    Builtin {
        name: "char_index",
        group: G::Text,
        repeats: false,
        signatures: &[sig(
            &[("font", FONT), ("text", TEXT), ("x", FLOAT)],
            Type::Int,
            E(char_index),
        )],
        summary: "Which character of the text is at `x` in the font's pixels, counting from 0.",
        details: "-1 before the text, and its length or more after it.",
        example: "let color = colors[char_index(font, message, x) % len(colors)];",
    },
    Builtin {
        name: "font_height",
        group: G::Text,
        repeats: false,
        signatures: &[sig(&[("font", FONT)], Type::Float, U(Unary::FontHeight))],
        summary: "The height of the font's line in pixels.",
        details: "0 while the font is prepared, or when its file cannot be read.",
        example: "let y = pixel.fraction * font_height(font);",
    },
    Builtin {
        name: "text_length",
        group: G::Text,
        repeats: false,
        signatures: &[sig(&[("text", TEXT)], Type::Int, E(text_length))],
        summary: "How many characters the text has.",
        details: "",
        example: "guard text_length(message) > 0;",
    },
    Builtin {
        name: "mark_text",
        group: G::Text,
        repeats: false,
        signatures: &[sig(
            &[("marks", MARKS), ("index", INT)],
            Type::Text,
            E(mark_text),
        )],
        summary: "The label of the mark at `index`, as text: a lyric, word or phrase.",
        details: "Empty for a mark without a label or an index outside the collection. The index is fixed for the frame, such as `mark_last_index(words, time)`.",
        example: "let word = mark_text(words, mark_last_index(words, time));",
    },
    Builtin {
        name: "number_text",
        group: G::Text,
        repeats: false,
        signatures: &[sig(
            &[("value", FLOAT), ("digits", INT)],
            Type::Text,
            E(number_text),
        )],
        summary: "The whole part of `value` as decimal text, with leading zeros to at least `digits` digits.",
        details: "A negative value starts with `-`. Values beyond about two billion read as their nearest int.",
        example: "let clock = concat(number_text(minutes, 1), \":\", number_text(seconds, 2));",
    },
    Builtin {
        name: "concat",
        group: G::Text,
        repeats: true,
        signatures: &[sig(&[("a", TEXT), ("b", TEXT)], Type::Text, E(concat))],
        summary: "The texts one after another, up to 64 characters.",
        details: "",
        example: "concat(\"Hello \", name)",
    },
    Builtin {
        name: "audio_level",
        group: G::Audio,
        repeats: false,
        signatures: &[sig(
            &[
                ("time", FLOAT),
                ("low", FLOAT),
                ("high", FLOAT),
                ("attack", FLOAT),
                ("decay", FLOAT),
            ],
            Type::Float,
            Lowering::Audio(super::audio::AudioKind::Level),
        )],
        summary: "How loud the sequence's audio is between `low` and `high` hertz at `time` seconds, 0..1 of its loudest.",
        details: "The level rises toward louder sound over `attack` seconds and falls over `decay`. A low of 0 or less keeps the lowest frequencies, and a high at or above half the audio's sample rate the highest. The settings are numbers or parameters, fixed per clip, and a parameter that sets one cannot be automated. Time 0 is the clip's start; outside the audio, and while it is analyzed, the level is 0.",
        example: "let bass = audio_level(time, 0.0, 200.0, 0.0, 0.2);",
    },
    Builtin {
        name: "audio_band",
        group: G::Audio,
        repeats: false,
        signatures: &[sig(
            &[
                ("band", INT),
                ("bands", INT),
                ("time", FLOAT),
                ("attack", FLOAT),
                ("decay", FLOAT),
            ],
            Type::Float,
            Lowering::Audio(super::audio::AudioKind::Band),
        )],
        summary: "How loud band `band` of `bands` (up to 128) is at `time` seconds, 0..1.",
        details: "The bands are spaced evenly in pitch from 30 Hz to 16 kHz, band 0 the lowest; a band outside `0..bands` is 0. Each is measured in decibels: 0 is 60 dB below the loudest band of the audio and 1 is the loudest. `bands`, `attack` and `decay` are numbers or parameters, fixed per clip; `band` may vary by pixel.",
        example: "let height = audio_band(pixel.index % 16, 16, time, 0.0, 0.1);",
    },
    Builtin {
        name: "audio_wave",
        group: G::Audio,
        repeats: false,
        signatures: &[sig(
            &[("time", FLOAT)],
            Type::Float,
            Lowering::Audio(super::audio::AudioKind::Wave),
        )],
        summary: "The sequence's audio signal at `time` seconds, -1..1 of its loudest.",
        details: "Sampled 2000 times a second, so it follows the sound's shape up to 1 kHz.",
        example: "let sample = audio_wave(time - pixel.fraction * 0.05);",
    },
    Builtin {
        name: "mark_duration",
        group: G::Events,
        repeats: false,
        signatures: &[sig(
            &[("marks", MARKS), ("index", INT)],
            Type::Float,
            B(Binary::MarkDuration),
        )],
        summary: "How long the mark at `index` lasts, in seconds.",
        details: "Zero for an instantaneous mark and for every live mark; NaN outside `0..len(marks)`.",
        example: "let span = mark_duration(words, mark_last_index(words, time));",
    },
    Builtin {
        name: "curve_first_crossing",
        group: G::Events,
        repeats: false,
        signatures: &[sig(
            &[("curve", CURVE), ("value", FLOAT)],
            Type::Float,
            E(first_crossing),
        )],
        summary: "The first position in 0..1 where the curve reaches `value`.",
        details: "NaN when it never does, or for an empty curve.",
        example: "let arrival = curve_first_crossing(chase, pixel.fraction);",
    },
    Builtin {
        name: "curve_last_crossing",
        group: G::Events,
        repeats: false,
        signatures: &[sig(
            &[("curve", CURVE), ("value", FLOAT), ("before", FLOAT)],
            Type::Float,
            T(Ternary::CurveLastCrossing),
        )],
        summary: "The last position at or before `before` where the curve reaches `value`.",
        details: "NaN when there is none.",
        example: "let left = curve_last_crossing(chase, pixel.fraction, progress);",
    },
    Builtin {
        name: "rand",
        group: G::Random,
        repeats: true,
        signatures: &[
            sig(&[("seed", FLOAT)], Type::Float, U(Unary::Rand)),
            sig(
                &[("seed", FLOAT), ("key", FLOAT)],
                Type::Float,
                E(rand_keyed),
            ),
        ],
        summary: "A pseudo-random number in `[0, 1)` hashed from its arguments.",
        details: "Pure: the same arguments always give the same value, on every pixel, frame, controller and seek. Pass what identifies a decision (a seed parameter, the pixel, a time bucket, a mark) as separate arguments, the ones fixed for the clip first so their hash is computed once. Integer arguments above 2^24 lose precision. NaN gives NaN.",
        example: "let twinkle = rand(seed, pixel.index, floor(time * 8));",
    },
    Builtin {
        name: "len",
        group: G::Collections,
        repeats: false,
        signatures: &[
            sig(&[("array", ANY_ARRAY)], Type::Int, U(Unary::Len)),
            sig(&[("marks", MARKS)], Type::Int, U(Unary::Len)),
            sig(
                &[("text", ArgType::Is(Type::Text))],
                Type::Int,
                U(Unary::Len),
            ),
        ],
        summary: "How many items an array or marks collection holds, or characters a text.",
        details: "Indexing an array, `array[i]`, clamps `i` to the first or last item and floors a float `i`; an empty array gives the item type's default.",
        example: "let color = colors[pixel.index % len(colors)];",
    },
];

// Context values built from other context values.

/// `time / duration`.
fn progress(checker: &mut Checker) -> Node {
    let graph = &mut checker.graph;
    let time = graph.add(Op::Context(Context::Time));
    let duration = graph.add(Op::Context(Context::Duration));
    graph.binary(Binary::Divide, time, duration)
}

/// The frame nearest `time`, halves rounding up.
fn frame(checker: &mut Checker) -> Node {
    let graph = &mut checker.graph;
    let time = graph.add(Op::Context(Context::Time));
    let rate = graph.add(Op::Context(Context::FrameRate));
    let frames = graph.binary(Binary::Multiply, time, rate);
    let half = graph.float(0.5);
    let rounded = graph.binary(Binary::Add, frames, half);
    graph.unary(Unary::FloatToInt, rounded)
}

/// `pixel.index / (target.count - 1)`, or 0 for a single pixel.
fn pixel_fraction(checker: &mut Checker) -> Node {
    let graph = &mut checker.graph;
    let index = graph.add(Op::Context(Context::PixelIndex));
    let count = graph.add(Op::Context(Context::TargetCount));
    let one = graph.int(1);
    let last = graph.binary(Binary::Subtract, count, one);
    let last = graph.binary(Binary::Max, last, one);
    let (index, last) = (
        graph.unary(Unary::IntToFloat, index),
        graph.unary(Unary::IntToFloat, last),
    );
    graph.binary(Binary::Divide, index, last)
}

// Builtins that desugar to several operations.

fn power(checker: &mut Checker, args: &[Node]) -> Node {
    let (base, exponent) = (args[0], args[1]);
    let exponent = checker.graph.unary(Unary::IntToFloat, exponent);
    checker.graph.binary(Binary::Power, base, exponent)
}

fn int_sign(checker: &mut Checker, args: &[Node]) -> Node {
    let graph = &mut checker.graph;
    let value = args[0];
    let zero = graph.int(0);
    let positive = graph.binary(Binary::Greater, value, zero);
    let negative = graph.binary(Binary::Less, value, zero);
    let (one, minus_one) = (graph.int(1), graph.int(-1));
    let low = graph.select(negative, minus_one, zero);
    graph.select(positive, one, low)
}

fn float_sign(checker: &mut Checker, args: &[Node]) -> Node {
    checker.float_sign(args[0])
}

fn clamp_unit(checker: &mut Checker, args: &[Node]) -> Node {
    let (zero, one) = (checker.graph.float(0.0), checker.graph.float(1.0));
    checker.graph.ternary(Ternary::Clamp, args[0], zero, one)
}

fn identity(_: &mut Checker, args: &[Node]) -> Node {
    args[0]
}

fn bool_float(checker: &mut Checker, args: &[Node]) -> Node {
    let (one, zero) = (checker.graph.float(1.0), checker.graph.float(0.0));
    checker.graph.select(args[0], one, zero)
}

fn radians(checker: &mut Checker, args: &[Node]) -> Node {
    let scale = checker.graph.float(0.017_453_292);
    checker.graph.binary(Binary::Multiply, args[0], scale)
}

fn degrees(checker: &mut Checker, args: &[Node]) -> Node {
    // Rounded once from the exact ratio; dividing in f32 is an ulp off.
    let scale = checker.graph.float(57.295_78);
    checker.graph.binary(Binary::Multiply, args[0], scale)
}

/// The hash of `seed` offsets `key`, so different seeds give unrelated
/// sequences over the same keys and a fixed seed's hash is computed once.
fn rand_keyed(checker: &mut Checker, args: &[Node]) -> Node {
    let graph = &mut checker.graph;
    let mixed = graph.unary(Unary::Rand, args[0]);
    let spread = graph.float(1024.0);
    let offset = graph.binary(Binary::Multiply, mixed, spread);
    let keyed = graph.binary(Binary::Add, offset, args[1]);
    graph.unary(Unary::Rand, keyed)
}

fn int_clamp(checker: &mut Checker, args: &[Node]) -> Node {
    let raised = checker.graph.binary(Binary::Max, args[0], args[1]);
    checker.graph.binary(Binary::Min, raised, args[2])
}

fn smoothstep(checker: &mut Checker, args: &[Node]) -> Node {
    let graph = &mut checker.graph;
    let (low, high, value) = (args[0], args[1], args[2]);
    let width = graph.binary(Binary::Subtract, high, low);
    let offset = graph.binary(Binary::Subtract, value, low);
    let position = graph.binary(Binary::Divide, offset, width);
    graph.unary(Unary::Smoothstep, position)
}

fn step(checker: &mut Checker, args: &[Node]) -> Node {
    let graph = &mut checker.graph;
    let (edge, value) = (args[0], args[1]);
    let above = graph.binary(Binary::GreaterEqual, value, edge);
    let below = graph.binary(Binary::Less, value, edge);
    let (one, zero, nan) = (graph.float(1.0), graph.float(0.0), graph.float(f32::NAN));
    let low = graph.select(below, zero, nan);
    graph.select(above, one, low)
}

/// The first crossing anywhere: at or after the least finite position.
fn first_crossing(checker: &mut Checker, args: &[Node]) -> Node {
    let graph = &mut checker.graph;
    let after = graph.float(f32::MIN);
    graph.ternary(Ternary::CurveFirstCrossing, args[0], args[1], after)
}

fn fract(checker: &mut Checker, args: &[Node]) -> Node {
    let floor = checker.graph.unary(Unary::Floor, args[0]);
    checker.graph.binary(Binary::Subtract, args[0], floor)
}

fn is_present(checker: &mut Checker, args: &[Node]) -> Node {
    checker.graph.binary(Binary::Equal, args[0], args[0])
}

fn is_nan(checker: &mut Checker, args: &[Node]) -> Node {
    checker.graph.binary(Binary::NotEqual, args[0], args[0])
}

/// The running total of each character's advance: entry `k` is where
/// character `k` starts, and the last entry the text's width.
fn starts(checker: &mut Checker, font: Node, text: Node) -> Node {
    let characters = checker.characters(text);
    checker.tabulated(Reducer::RunningSum, TEXT_LENGTH, |checker, index| {
        let code = checker.graph.binary(Binary::Index, characters, index);
        checker.graph.binary(Binary::GlyphAdvance, font, code)
    })
}

/// The character at `x`: -1 before the text.
fn placed(checker: &mut Checker, starts: Node, x: Node) -> Node {
    let entries = checker.graph.int(TEXT_LENGTH + 1);
    let placed = checker
        .graph
        .ternary(Ternary::Partition, starts, entries, x);
    let one = checker.graph.int(1);
    checker.graph.binary(Binary::Subtract, placed, one)
}

fn glyph_coverage(checker: &mut Checker, args: &[Node]) -> Node {
    let (font, text, x, y) = (args[0], args[1], args[2], args[3]);
    let characters = checker.characters(text);
    let starts = starts(checker, font, characters);
    let index = placed(checker, starts, x);
    let graph = &mut checker.graph;
    let zero = graph.int(0);
    let before = graph.binary(Binary::Less, index, zero);
    let code = graph.binary(Binary::Index, characters, index);
    let code = graph.select(before, zero, code);
    let pen = graph.binary(Binary::Index, starts, index);
    let local = graph.binary(Binary::Subtract, x, pen);
    graph.quaternary(Quaternary::GlyphCoverage, font, code, local, y)
}

fn image_color(checker: &mut Checker, args: &[Node]) -> Node {
    let (image, frame, x, y) = (args[0], args[1], args[2], args[3]);
    checker.require_per_frame(image, "an image is chosen once a frame, not per pixel");
    checker
        .graph
        .quaternary(Quaternary::ImageColor, image, frame, x, y)
}

fn text_width(checker: &mut Checker, args: &[Node]) -> Node {
    let starts = starts(checker, args[0], args[1]);
    let last = checker.graph.int(TEXT_LENGTH);
    checker.graph.binary(Binary::Index, starts, last)
}

fn char_index(checker: &mut Checker, args: &[Node]) -> Node {
    let starts = starts(checker, args[0], args[1]);
    placed(checker, starts, args[2])
}

fn text_length(checker: &mut Checker, args: &[Node]) -> Node {
    let characters = checker.characters(args[0]);
    let counts = checker.tabulated(Reducer::RunningSum, TEXT_LENGTH, |checker, index| {
        let graph = &mut checker.graph;
        let code = graph.binary(Binary::Index, characters, index);
        let zero = graph.int(0);
        let present = graph.binary(Binary::NotEqual, code, zero);
        let one = graph.int(1);
        graph.select(present, one, zero)
    });
    let last = checker.graph.int(TEXT_LENGTH);
    checker.graph.binary(Binary::Index, counts, last)
}

fn mark_text(checker: &mut Checker, args: &[Node]) -> Node {
    let (marks, mark) = (args[0], args[1]);
    checker.tabulated(Reducer::Table, TEXT_LENGTH, |checker, index| {
        checker.graph.ternary(Ternary::MarkText, marks, mark, index)
    })
}

/// Decimal digits of an int: powers of ten up to the largest an int holds.
const POWERS: [i32; 10] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
];

fn number_text(checker: &mut Checker, args: &[Node]) -> Node {
    let (value, digits) = (args[0], args[1]);
    let graph = &mut checker.graph;
    let whole = graph.unary(Unary::FloatToInt, value);
    let magnitude = graph.unary(Unary::Abs, whole);
    let zero = graph.int(0);
    let negative = graph.binary(Binary::Less, whole, zero);
    let powers: Vec<Node> = POWERS.iter().map(|&power| graph.int(power)).collect();
    let powers = graph.add(Op::Items(powers.into()));
    // Digits past the first: the powers of ten the magnitude reaches.
    let reached = checker.tabulated(
        Reducer::RunningSum,
        POWERS.len() as i32 - 1,
        |checker, index| {
            let graph = &mut checker.graph;
            let one = graph.int(1);
            let next = graph.binary(Binary::Add, index, one);
            let power = graph.binary(Binary::Index, powers, next);
            let reaches = graph.binary(Binary::GreaterEqual, magnitude, power);
            let zero = graph.int(0);
            graph.select(reaches, one, zero)
        },
    );
    let graph = &mut checker.graph;
    let last = graph.int(POWERS.len() as i32 - 1);
    let extra = graph.binary(Binary::Index, reached, last);
    let one = graph.int(1);
    let own = graph.binary(Binary::Add, extra, one);
    let most = graph.int(POWERS.len() as i32);
    let digits = graph.binary(Binary::Min, digits, most);
    let count = graph.binary(Binary::Max, own, digits);
    let sign = graph.select(negative, one, zero);
    let length = graph.binary(Binary::Add, count, sign);
    checker.tabulated(Reducer::Table, TEXT_LENGTH, |checker, index| {
        let graph = &mut checker.graph;
        let zero = graph.int(0);
        let one = graph.int(1);
        let past = graph.binary(Binary::GreaterEqual, index, length);
        let at_sign = graph.binary(Binary::Less, index, sign);
        let place = graph.binary(Binary::Subtract, index, sign);
        let from_end = graph.binary(Binary::Subtract, count, place);
        let power_index = graph.binary(Binary::Subtract, from_end, one);
        let power = graph.binary(Binary::Index, powers, power_index);
        let shifted = graph.binary(Binary::Divide, magnitude, power);
        let ten = graph.int(10);
        let digit = graph.binary(Binary::Remainder, shifted, ten);
        let zero_code = graph.int(i32::from(b'0'));
        let digit_code = graph.binary(Binary::Add, digit, zero_code);
        let minus = graph.int(i32::from(b'-'));
        let character = graph.select(at_sign, minus, digit_code);
        graph.select(past, zero, character)
    })
}

fn concat(checker: &mut Checker, args: &[Node]) -> Node {
    let first = checker.characters(args[0]);
    let second = checker.characters(args[1]);
    let length = text_length(checker, &[first]);
    checker.tabulated(Reducer::Table, TEXT_LENGTH, |checker, index| {
        let graph = &mut checker.graph;
        let within = graph.binary(Binary::Less, index, length);
        let own = graph.binary(Binary::Index, first, index);
        let after = graph.binary(Binary::Subtract, index, length);
        let other = graph.binary(Binary::Index, second, after);
        graph.select(within, own, other)
    })
}

pub(crate) fn builtin(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|builtin| builtin.name == name)
}

/// What a context value reads.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Read {
    Context(Context),
    Constant(f32),
    /// Several operations on other context values.
    Expand(fn(&mut Checker) -> Node),
}

/// A context value: a reserved name or a field of `pixel` or `target`.
#[derive(Debug)]
pub struct ContextValue {
    /// `time`, or `pixel.index` for a field.
    pub(crate) name: &'static str,
    pub(crate) ty: Type,
    pub(crate) summary: &'static str,
    pub(crate) read: Read,
}

impl ContextValue {
    /// The scope and field of a field like `pixel.index`.
    pub(crate) fn field(&self) -> Option<(&'static str, &'static str)> {
        self.name.split_once('.')
    }
}

/// The context value `name` names, when it is no field.
pub(crate) fn context_value(name: &str) -> Option<&'static ContextValue> {
    CONTEXT.iter().find(|value| value.name == name)
}

/// The context field `scope.field`.
pub(crate) fn context_field(scope: &str, field: &str) -> Option<&'static ContextValue> {
    CONTEXT
        .iter()
        .find(|value| value.field() == Some((scope, field)))
}

/// Whether `name` is the scope of context fields, like `pixel`.
pub(crate) fn is_context_scope(name: &str) -> bool {
    CONTEXT
        .iter()
        .any(|value| value.field().is_some_and(|(scope, _)| scope == name))
}

/// Whether `name` is a context value or the scope of context fields, like
/// `time` or `pixel`.
pub(crate) fn is_context_name(name: &str) -> bool {
    context_value(name).is_some() || is_context_scope(name)
}

/// The type of an IR context read.
pub(crate) fn context_type(context: Context) -> Type {
    CONTEXT
        .iter()
        .find(|value| matches!(value.read, Read::Context(read) if read == context))
        .map_or_else(
            || unreachable!("every context has a table row"),
            |value| value.ty.clone(),
        )
}

pub const CONTEXT: &[ContextValue] = &[
    ContextValue {
        name: "time",
        ty: Type::Float,
        summary: "Seconds since the effect's clip started; in an operator, since the sequence started.",
        read: Read::Context(Context::Time),
    },
    ContextValue {
        name: "duration",
        ty: Type::Float,
        summary: "The clip's duration in seconds; in an operator, the sequence's.",
        read: Read::Context(Context::Duration),
    },
    ContextValue {
        name: "progress",
        ty: Type::Float,
        summary: "`time / duration`, in 0..1.",
        read: Read::Expand(progress),
    },
    ContextValue {
        name: "frame",
        ty: Type::Int,
        summary: "Frames since the effect's clip started, the nearest frame to `time`; in an operator, since the sequence started.",
        read: Read::Expand(frame),
    },
    ContextValue {
        name: "frame_rate",
        ty: Type::Float,
        summary: "The sequence's frames per second.",
        read: Read::Context(Context::FrameRate),
    },
    ContextValue {
        name: "pixel.index",
        ty: Type::Int,
        summary: "The pixel's zero-based index within the target; in an operator, within its fixture instance.",
        read: Read::Context(Context::PixelIndex),
    },
    ContextValue {
        name: "pixel.fraction",
        ty: Type::Float,
        summary: "The pixel's index scaled to 0..1 across the target; in an operator, across its fixture instance.",
        read: Read::Expand(pixel_fraction),
    },
    ContextValue {
        name: "pixel.x",
        ty: Type::Float,
        summary: "The pixel's layout x coordinate in meters, after fixture transforms.",
        read: Read::Context(Context::PixelX),
    },
    ContextValue {
        name: "pixel.y",
        ty: Type::Float,
        summary: "The pixel's layout y coordinate in meters.",
        read: Read::Context(Context::PixelY),
    },
    ContextValue {
        name: "pixel.z",
        ty: Type::Float,
        summary: "The pixel's layout z coordinate in meters, toward the viewer.",
        read: Read::Context(Context::PixelZ),
    },
    ContextValue {
        name: "pixel.member",
        ty: Type::Int,
        summary: "Which member of the clip's target the pixel belongs to, a fixture or slice, counting from 0 in member order.",
        read: Read::Context(Context::PixelMember),
    },
    ContextValue {
        name: "pixel.strand",
        ty: Type::Int,
        summary: "The strand the pixel lies on, counting from 0: each element of a fixture is one, and each row or column of a grid as it is wired. A whole target numbers its members' strands in member order; per fixture, each fixture's own.",
        read: Read::Context(Context::PixelStrand),
    },
    ContextValue {
        name: "pixel.along",
        ty: Type::Int,
        summary: "The pixel's place along its strand in wiring order, counting from 0.",
        read: Read::Context(Context::PixelAlong),
    },
    ContextValue {
        name: "target.count",
        ty: Type::Int,
        summary: "How many pixels the target has; in an operator, its fixture instance.",
        read: Read::Context(Context::TargetCount),
    },
    ContextValue {
        name: "target.min_x",
        ty: Type::Float,
        summary: "The smallest x coordinate of the target's pixels.",
        read: Read::Context(Context::TargetMinX),
    },
    ContextValue {
        name: "target.min_y",
        ty: Type::Float,
        summary: "The smallest y coordinate of the target's pixels.",
        read: Read::Context(Context::TargetMinY),
    },
    ContextValue {
        name: "target.max_x",
        ty: Type::Float,
        summary: "The largest x coordinate of the target's pixels.",
        read: Read::Context(Context::TargetMaxX),
    },
    ContextValue {
        name: "target.max_y",
        ty: Type::Float,
        summary: "The largest y coordinate of the target's pixels.",
        read: Read::Context(Context::TargetMaxY),
    },
    ContextValue {
        name: "target.min_z",
        ty: Type::Float,
        summary: "The smallest z coordinate of the target's pixels.",
        read: Read::Context(Context::TargetMinZ),
    },
    ContextValue {
        name: "target.max_z",
        ty: Type::Float,
        summary: "The largest z coordinate of the target's pixels.",
        read: Read::Context(Context::TargetMaxZ),
    },
    ContextValue {
        name: "target.members",
        ty: Type::Int,
        summary: "How many members, fixtures or slices, the clip's target has, per fixture as for the whole target.",
        read: Read::Context(Context::TargetMembers),
    },
    ContextValue {
        name: "target.strands",
        ty: Type::Int,
        summary: "How many strands the target has: per fixture, the fixture's.",
        read: Read::Context(Context::TargetStrands),
    },
    ContextValue {
        name: "target.strand_length",
        ty: Type::Int,
        summary: "How many pixels the target's longest strand has.",
        read: Read::Context(Context::TargetStrandLength),
    },
    ContextValue {
        name: "missing",
        ty: Type::Float,
        summary: "An absent number. Undefined arithmetic and overflow also yield missing.",
        read: Read::Constant(f32::NAN),
    },
    ContextValue {
        name: "PI",
        ty: Type::Float,
        summary: "π, half a turn in radians.",
        read: Read::Constant(core::f32::consts::PI),
    },
    ContextValue {
        name: "TAU",
        ty: Type::Float,
        summary: "2π, a full turn in radians.",
        read: Read::Constant(core::f32::consts::TAU),
    },
];

impl Reducer {
    /// Every reducer, in reference order.
    pub(crate) const ALL: [Self; 9] = [
        Self::Max,
        Self::Min,
        Self::Sum,
        Self::Any,
        Self::All,
        Self::First,
        Self::Last,
        Self::Table,
        Self::RunningSum,
    ];

    /// The words scripts write.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Max => "max",
            Self::Min => "min",
            Self::Sum => "sum",
            Self::Any => "any",
            Self::All => "all",
            Self::First => "first",
            Self::Last => "last",
            Self::Table => "table",
            Self::RunningSum => "table sum",
        }
    }

    pub(crate) fn summary(self) -> &'static str {
        match self {
            Self::Max => "The largest value of the body over the range.",
            Self::Min => "The smallest value of the body over the range.",
            Self::Sum => "The sum of the body over the range.",
            Self::Any => "Whether the body holds for some index.",
            Self::All => "Whether the body holds for every index.",
            Self::First => "The body at the first index whose guards pass, or `else`.",
            Self::Last => "The body at the last index whose guards pass, or `else`.",
            Self::Table => {
                "An array of the body at each index of at most 128, computed once per frame from parameters, time and the target; index it with `[k]` from 0."
            }
            Self::RunningSum => {
                "The body's running sums over at most 127 indices: entry `k` sums the first `k` values, so entry 0 is zero and the last is the total."
            }
        }
    }

    /// The reducer a one-word name spells.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reducer| reducer.name() == name)
    }
}

/// The type names scripts write; other types are `enum { ... }` and
/// `array<...>`.
pub(crate) const NAMED_TYPES: [(&str, Type); 10] = [
    ("int", Type::Int),
    ("float", Type::Float),
    ("bool", Type::Bool),
    ("color", Type::Color),
    ("curve", Type::Curve),
    ("gradient", Type::Gradient),
    ("marks", Type::Marks),
    ("text", Type::Text),
    ("font", Type::Font),
    ("image", Type::Image),
];
pub(crate) const ENUM_WORD: &str = "enum";
pub(crate) const ARRAY_WORD: &str = "array";

/// A type as scripts spell it.
pub(crate) fn type_text(ty: &Type) -> String {
    match ty {
        Type::Void => "void".into(),
        Type::Array(item) => format!("{ARRAY_WORD}<{}>", type_text(item)),
        Type::Enum(options) => format!(
            "{ENUM_WORD} {{ {} }}",
            options
                .iter()
                .map(Identifier::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        named => NAMED_TYPES
            .iter()
            .find(|(_, candidate)| candidate == named)
            .map_or_else(
                || unreachable!("every other type has a name"),
                |(name, _)| (*name).to_string(),
            ),
    }
}

/// A type as diagnostics name it: `an int`, `an array of float`, `marks`.
pub(crate) fn describe(ty: &Type) -> String {
    match ty {
        Type::Void => "nothing".into(),
        Type::Marks => type_text(ty),
        Type::Array(item) => format!("an {ARRAY_WORD} of {}", type_text(item)),
        Type::Enum(options) => format!(
            "an {ENUM_WORD} of {}",
            options
                .iter()
                .map(Identifier::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Type::Int => format!("an {}", type_text(ty)),
        _ => format!("a {}", type_text(ty)),
    }
}

/// The generated builtin reference, `docs/effect_builtins.md`.
pub fn builtin_reference() -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "# Effect language builtins\n\n\
         <!-- Generated from crates/donder-language/src/script/builtins.rs by \
         `pnpm generate:builtins`; do not edit. -->\n\n\
         Every builtin function, context value and signal method of the [effect \
         language](effect_language.md). A call takes a signature its arguments \
         fit exactly, and otherwise one they fit with int arguments widened to \
         floats, so an int is accepted wherever a float is expected and \
         signatures with int forms keep ints as ints when every argument is \
         an int, and a float where an int is taken rounds down. A builtin \
         marked `...` takes more arguments, folding them left. Given tuples, \
         a builtin of numbers applies item by item.\n\n## Context values\n\n\
         | Name | Type | Meaning |\n| --- | --- | --- |"
    );
    for value in CONTEXT {
        let _ = writeln!(
            text,
            "| `{}` | {} | {} |",
            value.name,
            type_text(&value.ty),
            value.summary
        );
    }
    for group in BuiltinGroup::ALL {
        let _ = writeln!(text, "\n## {}", group.title());
        for builtin in BUILTINS.iter().filter(|builtin| builtin.group == group) {
            let _ = writeln!(text, "\n### `{}`\n\n```text", builtin.name);
            for signature in builtin.signatures {
                let _ = writeln!(text, "{}", builtin.label(signature));
            }
            let _ = writeln!(text, "```\n\n{}", builtin.summary);
            if !builtin.details.is_empty() {
                let _ = writeln!(text, "{}", builtin.details);
            }
            let _ = writeln!(text, "\n```text\n{}\n```", builtin.example);
        }
    }
    text
}

#[test]
fn every_signature_elaborates_and_has_a_source_observation() {
    use donder_runtime_types::Value;
    struct Query;
    impl crate::ir::Observation for Query {
        fn context(&self, name: crate::ir::Context) -> Option<Value> {
            match name {
                crate::ir::Context::Time => Some(Value::Float(0.25)),
                _ => None,
            }
        }
    }
    for builtin in BUILTINS {
        for signature in builtin.signatures {
            let args = signature
                .args
                .iter()
                .map(|(_, arg)| match arg {
                    ArgType::Point => "(0.25,0.75)",
                    ArgType::Array => "[1,2]",
                    ArgType::Text | ArgType::Is(Type::Text) => r#""abc""#,
                    ArgType::Is(Type::Color) => "#804020",
                    ArgType::Is(Type::Int) => "1",
                    ArgType::Is(Type::Float) => "amount",
                    ArgType::Is(Type::Bool) => "true",
                    ArgType::Is(Type::Marks) => "events",
                    ArgType::Is(Type::Image) => "picture",
                    ArgType::Is(Type::Font) => "face",
                    ArgType::Is(Type::Curve) => "path",
                    _ => panic!("supply an input for {arg:?}"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let result = match &signature.result {
                ArgType::Point => "rgb(x.0,x.1,0.0)",
                ArgType::Is(Type::Color) => "x",
                ArgType::Is(Type::Bool) => "if x { #ffffff } else { #000000 }",
                ArgType::Is(Type::Text) => "rgb(text_length(x),0.0,0.0)",
                ArgType::Is(Type::Float | Type::Int) => "rgb(x,0.0,0.0)",
                other => panic!("supply an observation for {other:?}"),
            };
            let source = format!(
                "effect Probe {{ param amount: float in 0.0..1.0; param events: marks; param face: font; param picture: image; param path: curve in 0.0..1.0; sample {{ let x = {}({args}); {result} }} }}",
                builtin.name
            );
            let defs =
                super::check_script(&source).unwrap_or_else(|err| panic!("{source}: {err:?}"));
            let admitted = donder_compiler::compile_script(&source)
                .unwrap_or_else(|err| panic!("{source}: {err:?}"));
            donder_compiler::compile_baseline(&admitted[0])
                .unwrap_or_else(|err| panic!("{source}: {err:?}"));
            let d = &defs[0];
            let values = d
                .body()
                .graph
                .params()
                .iter()
                .map(|p| p.ty.default_value())
                .collect();
            assert!(d.bind(values).unwrap().sample(&Query).is_some(), "{source}");
        }
    }
}
