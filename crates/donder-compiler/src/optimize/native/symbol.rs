//! The numeric columns of the language use one alphabet. Resolve the
//! symbolic names when loading the rules. User strings never name rules.
use crate::equations::checked;
use donder_language::ir::{Binary, Context, Domain, Quaternary, Reducer, Ternary, Unary};
use donder_language::{Direction, Edges};
use egglog::EGraph;
use egglog::ast::{Expr, Literal};

macro_rules! names {
    ($($ty:ident [$($case:ident),+ $(,)?])+ ; $($extra:ident),* $(,)?) => {
        #[derive(Clone, Copy, Hash, PartialEq, Eq, Debug)]
        pub(crate) enum Name {
            $($($case,)+)+
            $($extra,)*
        }

        impl Name {
            fn resolve(word:&str) -> Option<Self>{
                match word {
                    $($(concat!("$",stringify!($case))=>Some(Self::$case),)+)+
                    $(concat!("$",stringify!($extra))=>Some(Self::$extra),)*
                    _=>None,
                }
            }
            pub(crate) fn at(code:i64)->Self {
                const VALUES: &[Name] = &[$($(Name::$case,)+)+$(Name::$extra,)*];
                VALUES[code as usize]
            }
        }
        $(
        impl From<$ty> for Name {
            fn from(op:$ty)->Self{
                match op {$($ty::$case=>Self::$case,)+}
            }
        }
        impl From<Name> for $ty {
            fn from(op:Name)->Self {
                match op {$(Name::$case=>Self::$case,)+ _=>unreachable!("wrong opcode {op:?} for {}", stringify!($ty))}
            }
        }
        )+
    };
}

names! {
    Unary [IntToFloat, Floor, Ceil, Round, Abs, Sin, Cos, GroupMin, GroupMax, Live,
           Log, Len, Negate, Not, Sqrt, Red, Green, Blue, Tan, Exp, FloatToInt, Smoothstep,
           Rand, Hue, Saturation, Intensity, Invert, FontHeight, ImageWidth, ImageHeight,
           ImageRate, ImageFrames]
    Binary [GradientSample, CurveSample, Atan2, Remainder, Add, Subtract, Multiply,
            Divide, Min, Max, Power, ValueOr, Less, LessEqual, Greater, GreaterEqual,
            Equal, NotEqual, Index, CurveIntegral, Entry, GlyphAdvance, MarkAt,
            MarkDuration, MarkLastIndex]
    Ternary [Clamp, Rgb, Hsv, Mix, CurveFirstCrossing, CurveLastCrossing, TrackAt, MarkText,
             Partition]
    Quaternary [GlyphCoverage, ImageColor]
    Context [Time, Duration, FrameRate, PixelIndex, PixelX, PixelY, PixelZ, PixelMember,
             PixelStrand, PixelAlong, TargetCount, TargetMinX, TargetMinY, TargetMaxX, TargetMaxY,
             TargetMinZ, TargetMaxZ, TargetMembers, TargetStrands, TargetStrandLength, Origin]
    Edges [Skip, Extend, Mirror]
    Direction [Forward, Backward];
    Current,Local,Sum,Any,All,First,Last,Table,RunningSum,
    Absent,Const,Param,Integral,Context,Unary,Binary,Ternary,Quaternary,Choose,Switch,
    Items,Pick,Binder,Fold,Read,Neighbor,Scan,Tap,
    Int,Float,Color,Bool,Enum,Curve,Other,
}

impl From<Reducer> for Name {
    fn from(r: Reducer) -> Self {
        match r {
            Reducer::Min => Self::Min,
            Reducer::Max => Self::Max,
            Reducer::Sum => Self::Sum,
            Reducer::Any => Self::Any,
            Reducer::All => Self::All,
            Reducer::First => Self::First,
            Reducer::Last => Self::Last,
            Reducer::Table => Self::Table,
            Reducer::RunningSum => Self::RunningSum,
        }
    }
}
impl From<Name> for Reducer {
    fn from(n: Name) -> Self {
        match n {
            Name::Min => Self::Min,
            Name::Max => Self::Max,
            Name::Sum => Self::Sum,
            Name::Any => Self::Any,
            Name::All => Self::All,
            Name::First => Self::First,
            Name::Last => Self::Last,
            Name::Table => Self::Table,
            Name::RunningSum => Self::RunningSum,
            _ => unreachable!("bad reducer: {n:?}"),
        }
    }
}

pub(crate) fn code(n: impl Into<Name>) -> i64 {
    n.into() as i64
}

fn number(word: &str) -> Option<i64> {
    let domain = match word {
        "$fixed" => Domain::PARAM,
        "$time" => Domain::TIME,
        "$pixel" => Domain::PIXEL,
        "$group" => Domain::GROUP,
        "$signal" => Domain::SIGNAL,
        "$input" => Domain::INPUT,
        "$target" => Domain::TARGET,
        "$strip" => return Some(donder_language::vm::STRIP as i64),
        _ => return Name::resolve(word).map(code),
    };
    Some(i64::from(domain.bits()))
}

pub(crate) fn load(eg: &mut EGraph, source: &str) {
    let commands = checked(eg.parse_program(None, source))
        .into_iter()
        .map(|cmd| {
            cmd.visit_exprs(&mut |e| {
                if let Expr::Var(ref span, ref word) = e
                    && let Some(n) = number(word)
                {
                    return Expr::Lit(span.clone(), Literal::Int(n));
                }
                e
            })
        })
        .collect();
    checked(eg.run_program(commands));
}
