//! The numeric columns of the IR share one opcode alphabet.
use donder_language::ir::{Binary, Context, Quaternary, Reducer, Ternary, Unary};
use donder_language::{Direction, Edges};
use oatlog::runtime::{RelationElement, ReprU32};

macro_rules! symbols {
    ($ty:ident [$($case:ident),+ $(,)?]) => {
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
    };
}

macro_rules! names {
    ($($ty:ident [$($case:ident),+ $(,)?])+ ; $($extra:ident),* $(,)?) => {
        #[repr(u32)]
        #[derive(Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord, Debug)]
        pub enum Name {
            $($($case,)+)+
            $($extra,)*
        }

        impl Name {
            pub fn at(code:i64)->Self {
                const VALUES: &[Name] = &[$($(Name::$case,)+)+$(Name::$extra,)*];
                VALUES[code as usize]
            }
        }
        $(symbols!($ty [$($case),+]);)+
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

#[allow(clippy::derivable_impls)]
impl Default for Name {
    fn default() -> Self {
        Self::IntToFloat
    }
}

impl RelationElement for Name {
    const MIN_ID: Self = Self::IntToFloat;
    const MAX_ID: Self = Self::Other;
}

impl ReprU32 for Name {
    #[inline(always)]
    fn into_u32(self) -> u32 {
        self as u32
    }
}

symbols!(Reducer[Min,Max,Sum,Any,All,First,Last,Table,RunningSum]);

pub fn code(n: impl Into<Name>) -> i64 {
    n.into() as i64
}
