//! Outward numeric transfers used by the interval rules. The inputs
//! are numbers and ranges only.
use donder_language::{ir::Binary, values::Value as Lit};
use std::hash::{Hash, Hasher};

/// An inclusive range of a numeric value, and whether it may be missing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Interval {
    pub min: f64,
    pub max: f64,
    missing: bool,
}

impl Interval {
    pub const ANY: Self = Self {
        min: -(f32::MAX as f64),
        max: f32::MAX as f64,
        missing: true,
    };

    pub fn exact(value: f64) -> Self {
        Self {
            min: value,
            max: value,
            missing: value.is_nan(),
        }
        .normalized()
    }

    pub fn new(min: f64, max: f64, missing: bool) -> Self {
        Self { min, max, missing }.normalized()
    }

    /// Bounds describe present values only. Overflow adds the missing
    /// alternative, even when a later operation narrows the numeric range.
    fn normalized(self) -> Self {
        if self.min.is_nan() || self.max.is_nan() {
            return Self::ANY;
        }
        let limit = f64::from(f32::MAX);
        Self {
            min: self.min.clamp(-limit, limit),
            max: self.max.clamp(-limit, limit),
            missing: self.missing || self.min < -limit || self.max > limit,
        }
    }

    /// Cardinality of a half-open integer range. Endpoint arithmetic
    /// wraps in the language, but counting the iterations never wraps.
    pub fn iterations_to(self, end: Self) -> Self {
        Self::new(
            (end.min - self.max).max(0.0),
            (end.max - self.min).max(0.0),
            false,
        )
    }

    pub fn union(self, other: Self) -> Self {
        Self::new(
            self.min.min(other.min),
            self.max.max(other.max),
            self.missing || other.missing,
        )
    }

    pub fn intersect(self, other: Self) -> Self {
        Self::new(
            self.min.max(other.min),
            self.max.min(other.max),
            self.missing && other.missing,
        )
    }

    fn excludes_zero(self) -> bool {
        self.min > 0.0 || self.max < 0.0
    }

    /// Restrict to a branch where this value is present.
    pub fn present(self) -> Self {
        Self {
            missing: false,
            ..self
        }
    }

    /// A present real. Missing is the only other inhabitant.
    pub fn is_finite(self) -> bool {
        !self.missing
    }

    /// The one finite value the range holds, if it holds one.
    pub fn single(self) -> Option<f64> {
        (!self.missing && self.min == self.max && self.min.is_finite()).then_some(self.min)
    }

    fn corners(self, other: Self, op: impl Fn(f64, f64) -> f64) -> Self {
        let values = [
            op(self.min, other.min),
            op(self.min, other.max),
            op(self.max, other.min),
            op(self.max, other.max),
        ];
        if values.iter().any(|value| value.is_nan()) {
            return Self::ANY;
        }
        Self::new(
            values.iter().copied().fold(f64::INFINITY, f64::min),
            values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.missing || other.missing,
        )
    }

    fn monotonic(self, op: impl Fn(f64) -> f64) -> Self {
        Self::new(op(self.min), op(self.max), self.missing)
    }

    /// An int result: ints wrap, so a range past the int range may hold any int.
    fn wrapped(self) -> Self {
        let (min, max) = (f64::from(i32::MIN), f64::from(i32::MAX));
        if self.min < min || self.max > max {
            Self::new(min, max, false)
        } else {
            self
        }
    }
}

// Intervals have no NaN endpoints. Opposite signed zeros compare equal.
impl Eq for Interval {}
impl PartialOrd for Interval {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Interval {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.min + 0.0)
            .total_cmp(&(other.min + 0.0))
            .then_with(|| (self.max + 0.0).total_cmp(&(other.max + 0.0)))
            .then_with(|| self.missing.cmp(&other.missing))
    }
}
impl Hash for Interval {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.min + 0.0).to_bits().hash(state);
        (self.max + 0.0).to_bits().hash(state);
        self.missing.hash(state);
    }
}

/// Colors keep independent missing flags. Arrays have a length and a
/// range for entries. A channel range never widens the other channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Band {
    Scalar(Interval),
    Color([Interval; 3]),
    List { length: Interval, entries: Interval },
}
impl Default for Band {
    fn default() -> Self {
        Self::ANY
    }
}
impl oatlog::runtime::RelationElement for Band {
    const MIN_ID: Self = Self::Scalar(Interval {
        min: -(f32::MAX as f64),
        max: -(f32::MAX as f64),
        missing: false,
    });
    const MAX_ID: Self = Self::List {
        length: Interval {
            min: f32::MAX as f64,
            max: f32::MAX as f64,
            missing: true,
        },
        entries: Interval {
            min: f32::MAX as f64,
            max: f32::MAX as f64,
            missing: true,
        },
    };
}

impl Band {
    pub const ANY: Self = Self::Scalar(Interval::ANY);
    pub fn whole(self) -> Interval {
        match self {
            Self::Scalar(a) => a,
            Self::Color([r, g, b]) => r.union(g).union(b),
            Self::List { .. } => Interval::ANY,
        }
    }
    pub fn scalar(min: f64, max: f64, missing: bool) -> Self {
        Self::Scalar(Interval::new(min, max, missing))
    }
    pub fn real() -> Self {
        Self::Scalar(Interval::ANY.present())
    }
    pub fn time() -> Self {
        Self::Scalar(Interval::new(-(u64::MAX as f64), u64::MAX as f64, false))
    }
    pub fn duration() -> Self {
        Self::Scalar(Interval::new(0.0, u64::MAX as f64, false))
    }
    pub fn ordinal() -> Self {
        Self::Scalar(Interval::new(0.0, f64::from(i32::MAX), false))
    }
    pub fn is_finite(self) -> bool {
        self.whole().is_finite()
    }
    pub fn present_only(self) -> Self {
        Self::Scalar(self.whole().present())
    }
    pub fn optional(self) -> Self {
        self.map(|x| Interval { missing: true, ..x })
    }
    pub fn nonnegative(self) -> bool {
        self.whole().min >= 0.0
    }
    pub fn away_from_zero(self) -> bool {
        self.whole().min >= f64::from(f32::MIN_POSITIVE)
            || self.whole().max <= -f64::from(f32::MIN_POSITIVE)
    }
    pub fn entirely_less(self, other: Self) -> bool {
        self.whole().max < other.whole().min
    }
    pub fn entirely_le(self, other: Self) -> bool {
        self.whole().max <= other.whole().min
    }
    pub fn exact_int(self) -> Option<i32> {
        self.whole().single().map(|v| v as i32)
    }
    pub fn exact_float(self) -> Option<f32> {
        self.whole().single().map(|v| v as f32)
    }
    pub fn covers(self, lo: f64, hi: f64) -> bool {
        self.whole().is_finite() && lo <= self.whole().min && hi >= self.whole().max
    }
    pub fn interior_range(self, inner: Self) -> bool {
        let (x, y) = (self.whole(), inner.whole());
        x.min < x.max && x.min <= y.min && y.max <= x.max
    }
    pub fn zero_range(self) -> bool {
        self.whole().min == 0.0 && self.whole().max == 0.0
    }
    pub fn negate(self) -> Self {
        self.map(|x| Interval::new(-x.max, -x.min, x.missing))
    }
    pub fn abs(self) -> Self {
        self.map(|x| {
            let lo = if x.excludes_zero() {
                x.min.abs().min(x.max.abs())
            } else {
                0.0
            };
            Interval::new(lo, x.min.abs().max(x.max.abs()), x.missing)
        })
    }
    pub fn floor(self) -> Self {
        self.map(|x| x.monotonic(f64::floor))
    }
    pub fn ceil(self) -> Self {
        self.map(|x| x.monotonic(f64::ceil))
    }
    pub fn round(self) -> Self {
        self.map(|x| x.monotonic(f64::round))
    }
    pub fn exp(self) -> Self {
        self.map(|x| x.monotonic(f64::exp))
    }
    pub fn log(self) -> Self {
        self.map(|x| {
            if x.max <= 0.0 {
                Interval::ANY
            } else if x.min >= f64::from(f32::MIN_POSITIVE) {
                Interval::new(x.min.ln(), x.max.ln(), x.missing)
            } else {
                Interval::new(f64::from(f32::MIN_POSITIVE).ln(), x.max.ln(), true)
            }
        })
    }
    pub fn sqrt(self) -> Self {
        self.map(|x| {
            Interval::new(
                x.min.max(0.0).sqrt(),
                x.max.max(0.0).sqrt(),
                x.missing || x.min < 0.0,
            )
        })
    }
    pub fn wrap(self) -> Self {
        self.map(Interval::wrapped)
    }
    pub fn to_float(self) -> Self {
        self.map(|x| {
            Interval::new(
                x.min.max(f64::from(i32::MIN)) as f32 as f64,
                x.max.min(f64::from(i32::MAX as f32)) as f32 as f64,
                false,
            )
        })
    }
    pub fn trunc(self) -> Self {
        self.map(|x| Interval::new(f64::from(x.min as i32), f64::from(x.max as i32), false))
    }
    pub fn plus(self, other: Self) -> Self {
        self.pair(other, |x, y| x.corners(y, |l, h| l + h))
    }
    pub fn minus(self, other: Self) -> Self {
        self.pair(other, |x, y| x.corners(y, |l, h| l - h))
    }
    pub fn times(self, other: Self) -> Self {
        self.pair(other, |x, y| x.corners(y, |l, h| l * h))
    }
    pub fn quotient(self, other: Self) -> Self {
        self.pair(other, |x, y| {
            if y.excludes_zero() {
                x.corners(y, |l, h| l / h)
            } else {
                Interval::ANY
            }
        })
    }
    pub fn remainder(self, other: Self, delta: i64) -> Self {
        self.pair(other, |x, y| {
            if !y.excludes_zero() {
                return Interval::ANY;
            }
            let m = y.min.abs().max(y.max.abs()) - delta as f64;
            Interval::new(-m, m, x.missing || y.missing)
        })
    }
    pub fn min_band(self, other: Self) -> Self {
        self.pair(other, |x, y| {
            Interval::new(x.min.min(y.min), x.max.min(y.max), x.missing || y.missing)
        })
    }
    pub fn max_band(self, other: Self) -> Self {
        self.pair(other, |x, y| {
            Interval::new(x.min.max(y.min), x.max.max(y.max), x.missing || y.missing)
        })
    }
    pub fn coalesce(self, other: Self) -> Self {
        self.pair(other, |x, y| {
            Interval::new(x.min.min(y.min), x.max.max(y.max), x.missing && y.missing)
        })
    }
    pub fn color(a: Self, b: Self, c: Self) -> Self {
        Self::Color([a.whole(), b.whole(), c.whole()])
    }
    pub fn hsv(h: Self, s: Self, v: Self) -> Self {
        let (hi, si, vi) = (h.whole(), s.whole(), v.whole());
        if si.min >= 0.0 && si.max <= 1.0 && vi.min >= 0.0 {
            Self::Scalar(Interval::new(
                0.0,
                vi.max,
                !hi.is_finite() || !si.is_finite() || !vi.is_finite(),
            ))
        } else {
            Self::ANY
        }
    }
    pub fn channel(self, i: usize) -> Self {
        Self::Scalar(self.ch(i))
    }
    pub fn array(n: usize, entries: Self) -> Self {
        Self::List {
            length: Interval::exact(n as f64),
            entries: entries.whole(),
        }
    }
    pub fn length_band(self) -> Self {
        Self::Scalar(self.length())
    }
    pub fn entry(self) -> Self {
        match self {
            Self::List { entries, .. } => Self::Scalar(entries),
            _ => Self::ANY,
        }
    }
    pub fn last_mark(self) -> Self {
        Self::Scalar(Interval::new(-1.0, self.length().max - 1.0, false))
    }
    pub fn half_open(lo: Self, hi: Self) -> Self {
        Self::Scalar(Interval::new(lo.whole().min, hi.whole().max - 1.0, false))
    }
    pub fn cardinality(lo: Self, hi: Self) -> Self {
        Self::Scalar(lo.whole().iterations_to(hi.whole()))
    }
    pub fn upper_int(self) -> u32 {
        self.whole().max.ceil() as u32
    }
    pub fn zero_to(self) -> Self {
        Self::Scalar(Interval::new(0.0, self.whole().max, false))
    }
    pub fn one_to(self) -> Self {
        Self::Scalar(Interval::new(1.0, self.whole().max, false))
    }
    pub fn includes_origin(lo: Self, hi: Self) -> bool {
        lo.whole().max <= 0.0 && hi.whole().min > 0.0
    }
    pub fn list_range(n: Self, x: Self) -> Self {
        Self::List {
            length: n.whole(),
            entries: x.whole(),
        }
    }
    fn length(self) -> Interval {
        match self {
            Self::List { length, .. } => length,
            _ => Interval::new(0.0, f64::from(i32::MAX), false),
        }
    }
    fn ch(self, i: usize) -> Interval {
        match self {
            Self::Color(a) => a[i],
            _ => self.whole(),
        }
    }
    fn map(self, f: impl Fn(Interval) -> Interval) -> Self {
        self.pair(self, |x, _| f(x))
    }

    fn pair(self, other: Self, f: impl Fn(Interval, Interval) -> Interval) -> Self {
        if matches!(self, Self::Color(_)) || matches!(other, Self::Color(_)) {
            Self::Color(std::array::from_fn(|i| f(self.ch(i), other.ch(i))))
        } else {
            Self::Scalar(f(self.whole(), other.whole()))
        }
    }
    pub fn union(self, other: Self) -> Self {
        if let (
            Self::List {
                length: a,
                entries: x,
            },
            Self::List {
                length: b,
                entries: y,
            },
        ) = (self, other)
        {
            Self::List {
                length: a.union(b),
                entries: x.union(y),
            }
        } else {
            self.pair(other, Interval::union)
        }
    }
    pub fn intersect(self, other: Self) -> Self {
        let meet = |a: Interval, b: Interval| {
            Interval::new(a.min.max(b.min), a.max.min(b.max), a.missing && b.missing)
        };
        match (self, other) {
            (
                Self::List {
                    length: a,
                    entries: x,
                },
                Self::List {
                    length: b,
                    entries: y,
                },
            ) => Self::List {
                length: meet(a, b),
                entries: meet(x, y),
            },
            (v, Self::List { .. }) if v == Self::ANY => other,
            (Self::List { .. }, v) if v == Self::ANY => self,
            _ => self.pair(other, meet),
        }
    }
    pub fn datum(v: &Lit) -> Self {
        let list = |n: usize| Self::List {
            length: Interval::exact(n as f64),
            entries: Interval::ANY,
        };
        match v {
            Lit::Int(n) => Self::Scalar(Interval::exact(f64::from(*n))),
            Lit::Float(x) => Self::Scalar(Interval::exact(f64::from(*x))),
            Lit::Color(c) => {
                Self::Color([c.red, c.green, c.blue].map(|x| Interval::exact(f64::from(x))))
            }
            Lit::Array(items) => list(items.len()),
            Lit::Marks(items) => list(items.len()),
            _ => Self::ANY,
        }
    }

    /// Decide an integer `Min` or `Max` solely from operand bounds.
    /// Returns `Some(true)` if the left operand always wins, `Some(false)` if
    /// the right operand always wins.
    pub fn decide_int_minmax(self, op: Binary, other: Self) -> Option<bool> {
        match op {
            Binary::Min => {
                if self.entirely_le(other) {
                    Some(true)
                } else if other.entirely_le(self) {
                    Some(false)
                } else {
                    None
                }
            }
            Binary::Max => {
                if other.entirely_le(self) {
                    Some(true)
                } else if self.entirely_le(other) {
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Decide a scalar comparison or equality solely from finite operand bounds.
    pub fn decide_comparison(self, op: Binary, other: Self) -> Option<bool> {
        if !self.is_finite() || !other.is_finite() {
            return None;
        }
        match op {
            Binary::Less => {
                if self.entirely_less(other) {
                    Some(true)
                } else if other.entirely_le(self) {
                    Some(false)
                } else {
                    None
                }
            }
            Binary::LessEqual => {
                if self.entirely_le(other) {
                    Some(true)
                } else if other.entirely_less(self) {
                    Some(false)
                } else {
                    None
                }
            }
            Binary::Greater => {
                if other.entirely_less(self) {
                    Some(true)
                } else if self.entirely_le(other) {
                    Some(false)
                } else {
                    None
                }
            }
            Binary::GreaterEqual => {
                if other.entirely_le(self) {
                    Some(true)
                } else if self.entirely_less(other) {
                    Some(false)
                } else {
                    None
                }
            }
            Binary::Equal | Binary::NotEqual => {
                if self.entirely_less(other) || other.entirely_less(self) {
                    Some(op == Binary::NotEqual)
                } else if self.entirely_le(other) && other.entirely_le(self) {
                    Some(op == Binary::Equal)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}
