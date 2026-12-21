use crate::{Binder, ClipId, Clock, EnumId, ResourceId, ResourceKind, Scope, Show, TargetId};
use donder_values::{Kind, Primitive, Scalar};

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Literal {
    Unit,
    Scalar(Scalar),
    Text(String),
    Resource(ResourceId),
}

/// Each Range consumes two signed bound operands in left-to-right order.
/// The resulting field carries its instantiated bounds with it.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Domain {
    Range,
    Product(Box<Domain>, Box<Domain>),
    Target(TargetId),
    Fixture,
    Layout,
    Queries,
}

impl Domain {
    pub fn index_type(&self) -> Type {
        match self {
            Self::Range => Type::Scalar(Kind::Int),
            Self::Queries => Type::Query,
            Self::Product(a, b) => Type::Product(vec![a.index_type(), b.index_type()]),
            Self::Target(_) | Self::Fixture | Self::Layout => Type::Pixel,
        }
    }

    pub fn finite(&self) -> bool {
        match self {
            Self::Queries => false,
            Self::Product(a, b) => a.finite() && b.finite(),
            _ => true,
        }
    }

    pub fn bounds(&self) -> usize {
        match self {
            Self::Range => 2,
            Self::Product(a, b) => a.bounds() + b.bounds(),
            _ => 0,
        }
    }

    pub fn signal() -> Self {
        Self::Product(Box::new(Self::Queries), Box::new(Self::Layout))
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Type {
    Unit,
    Scalar(Kind),
    Text,
    Resource(ResourceKind),
    Enum(EnumId),
    Query,
    Pixel,
    Product(Vec<Type>),
    Function(Box<Type>, Box<Type>),
    Field(Domain, Box<Type>),
    Opt(Box<Type>),
    Clip,
    Show,
}

impl Type {
    pub fn signal() -> Self {
        Self::Field(Domain::signal(), Box::new(Self::Scalar(Kind::Color)))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Observation {
    Query,
    Pixel,
    Time,
    Duration,
    Progress,
    Frame,
    FrameRate,
    Index,
    Fraction,
    X,
    Y,
    Z,
    Member,
    Strand,
    Along,
    Count,
    Velocity,
    PitchClass,
    Axis(crate::Control),
    TextLength,
    MarkCount,
    MarkAt,
    MarkLastIndex,
    MinX,
    MinY,
    MinZ,
    MaxX,
    MaxY,
    MaxZ,
    Members,
    Strands,
    StrandLength,
    CurveAt,
    GradientAt,
    CurveIntegral,
    CurveFirstCrossing,
    CurveLastCrossing,
    MarkDuration,
    MarkText,
    NumberText,
    Concat,
    TextAt,
    GlyphCoverage,
    TextWidth,
    CharIndex,
    FontHeight,
    ImageColor,
    ImageWidth,
    ImageHeight,
    ImageFrames,
    ImageRate,
    AudioLevel,
    AudioBand,
    AudioWave,
    Automation,
    Integral,
}

impl Observation {
    pub fn result(self, args: &[Type]) -> Option<Type> {
        use Kind::{Color, Float, Int};
        use ResourceKind::{Curve, Font, Gradient, Image, Marks};
        use Type::{Resource as R, Scalar as S, Text};
        let f = S(Float);
        let i = S(Int);
        let (inputs, result): (&[Type], Type) = match self {
            Self::TextLength => (&[Text], i),
            Self::TextAt => (&[Text, S(Int)], i),
            Self::NumberText => (&[f, i], Text),
            Self::Concat => (&[Text, Text], Text),
            Self::MarkCount => (&[R(Marks)], i),
            Self::MarkAt | Self::MarkDuration => (&[R(Marks), i], f),
            Self::MarkLastIndex => (&[R(Marks), f], i),
            Self::MarkText => (&[R(Marks), i], Text),
            Self::CurveAt | Self::CurveIntegral | Self::CurveFirstCrossing => {
                (&[R(Curve), S(Float)], f)
            }
            Self::CurveLastCrossing => (&[R(Curve), S(Float), S(Float)], f),
            Self::GradientAt => (&[R(Gradient), f], S(Color)),
            Self::Automation | Self::Integral => (&[R(ResourceKind::Automation)], f),
            Self::GlyphCoverage => (&[R(Font), Text, S(Float), S(Float)], f),
            Self::TextWidth => (&[R(Font), Text], f),
            Self::CharIndex => (&[R(Font), Text, f], i),
            Self::FontHeight => (&[R(Font)], f),
            Self::ImageWidth | Self::ImageHeight | Self::ImageRate => (&[R(Image)], f),
            Self::ImageFrames => (&[R(Image)], i),
            Self::ImageColor => (&[R(Image), i, S(Float), S(Float)], S(Color)),
            Self::AudioLevel => (&[S(Float), S(Float), S(Float), S(Float), S(Float)], f),
            Self::AudioBand => (&[S(Int), S(Int), S(Float), S(Float), S(Float)], f),
            Self::AudioWave => (&[S(Float)], f),
            Self::Query => (&[], Type::Query),
            Self::Pixel => (&[], Type::Pixel),
            Self::Frame
            | Self::Index
            | Self::Member
            | Self::Strand
            | Self::Along
            | Self::Count
            | Self::Members
            | Self::Strands
            | Self::StrandLength => (&[], i),
            Self::Time
            | Self::Duration
            | Self::Progress
            | Self::FrameRate
            | Self::Fraction
            | Self::X
            | Self::Y
            | Self::Z
            | Self::MinX
            | Self::MinY
            | Self::MinZ
            | Self::MaxX
            | Self::MaxY
            | Self::MaxZ
            | Self::Velocity
            | Self::PitchClass
            | Self::Axis(_) => (&[], f),
        };
        (args == inputs).then_some(result)
    }
}

/// Binding operators scope their parameters over the final operand only.
/// Fold and scan operands are bounds, seed, step. Show operands are output,
/// followed by the individually retained clips and signals.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Op {
    Var(Binder),
    Literal(Literal),
    Observe(Observation),
    Prim(Primitive),
    Variant(EnumId, usize),
    Payload(usize),
    If,
    Tuple,
    Project(usize),
    Lambda(Binder),
    Apply,
    Let(Binder),
    Tabulate(Domain, Binder),
    At,
    Fold(Domain, Binder, Binder),
    Scan(Domain, Binder, Binder),
    Skip(Type),
    Keep,
    CaseOpt(Binder),
    Clip(ClipId, TargetId, Scope, Clock),
    Layer,
    Mix,
    Show(Show),
}

/// The single ordered node functor. Only Builder can admit nodes into an arena.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Term<C> {
    pub op: Op,
    pub children: Box<[C]>,
}

impl<C> Term<C> {
    pub fn map<D>(&self, f: impl FnMut(&C) -> D) -> Term<D> {
        Term {
            op: self.op.clone(),
            children: self.children.iter().map(f).collect(),
        }
    }
}
