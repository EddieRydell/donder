//! Scalar and signal operations shared by the languages.
/// Most iterations of one reduction.
pub const MAX_ITERATIONS: i32 = 10_000;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FloatUnary {
    Negate,
    Sin,
    Cos,
    Tan,
    Exp,
    /// Natural logarithm.
    Log,
    Abs,
    Floor,
    /// x - floor(x), including for negative inputs.
    Fract,
    Ceil,
    Round,
    Sqrt,
    Smoothstep,
    Rand,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FloatBinary {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Min,
    Max,
    /// The left operand unless it is NaN, otherwise the right.
    ValueOr,
    /// Angle in radians: left is y, right is x.
    Atan2,
    /// Left raised to the right.
    Power,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum IntUnary {
    Negate,
    Abs,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum IntBinary {
    Add,
    Subtract,
    Multiply,
    Remainder,
    /// Floored quotient; division by zero is zero.
    FloorDivide,
    Min,
    Max,
}

/// Coordinate domain of a signal query. Local indices stay within the current
/// fixture. A shifted query adds a local offset with an explicit edge rule.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub enum SignalPixel<T> {
    Current,
    Local(T),
    Shifted(T, Edges),
}

/// Which way a scan carries its value along each fixture's pixels.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub enum Direction {
    Forward,
    Backward,
}

/// What a shifted read reads past its fixture's ends.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub enum Edges {
    /// Black, so a neighborhood reduction skips the missing neighbors.
    Skip,
    /// The end pixel.
    Extend,
    /// The pixels reflected about the end pixel, which is not repeated.
    Mirror,
}

impl Edges {
    /// The local index read at local index `index` of a fixture of `count`
    /// pixels, or `None` past its ends when skipping.
    #[inline(always)]
    pub fn local(self, index: i32, count: i32) -> Option<i32> {
        let last = count - 1;
        if (0..count).contains(&index) {
            return Some(index);
        }
        match self {
            Self::Skip => None,
            Self::Extend => Some(index.clamp(0, last.max(0))),
            Self::Mirror => {
                let reflected = if index < 0 { -index } else { 2 * last - index };
                Some(reflected.clamp(0, last.max(0)))
            }
        }
    }
}

impl<T> SignalPixel<T> {
    pub fn map<U>(self, mut map: impl FnMut(T) -> U) -> SignalPixel<U> {
        match self {
            Self::Current => SignalPixel::Current,
            Self::Local(index) => SignalPixel::Local(map(index)),
            Self::Shifted(offset, edges) => SignalPixel::Shifted(map(offset), edges),
        }
    }

    #[cfg(feature = "vm")]
    pub(crate) fn index_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Current => None,
            Self::Local(index) | Self::Shifted(index, _) => Some(index),
        }
    }

    pub fn index(&self) -> Option<&T> {
        match self {
            Self::Current => None,
            Self::Local(index) | Self::Shifted(index, _) => Some(index),
        }
    }
}
