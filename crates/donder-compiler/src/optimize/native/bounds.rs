//! Outward numeric transfers used by the interval rules. The inputs
//! are numbers and ranges only. No operation can access the database.
use super::Datum;
use crate::equations::Native;
use donder_language::values::Value as Lit;
use egglog::{EGraph, add_primitive, sort::F};
use std::hash::{Hash, Hasher};

/// An inclusive range of a numeric value, and whether it may be missing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Interval {
    pub min: f64,
    pub max: f64,
    missing: bool,
}

impl Interval {
    pub(crate) const ANY: Self = Self {
        min: -(f32::MAX as f64),
        max: f32::MAX as f64,
        missing: true,
    };

    pub(crate) fn exact(value: f64) -> Self {
        Self {
            min: value,
            max: value,
            missing: value.is_nan(),
        }
        .normalized()
    }

    pub(crate) fn new(min: f64, max: f64, missing: bool) -> Self {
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
    pub(crate) fn iterations_to(self, end: Self) -> Self {
        Self::new(
            (end.min - self.max).max(0.0),
            (end.max - self.min).max(0.0),
            false,
        )
    }

    pub(crate) fn union(self, other: Self) -> Self {
        Self::new(
            self.min.min(other.min),
            self.max.max(other.max),
            self.missing || other.missing,
        )
    }

    fn excludes_zero(self) -> bool {
        self.min > 0.0 || self.max < 0.0
    }

    /// Restrict to a branch where this value is present.
    pub(crate) fn present(self) -> Self {
        Self {
            missing: false,
            ..self
        }
    }

    /// A present real. Missing is the only other inhabitant.
    pub(crate) fn is_finite(self) -> bool {
        !self.missing
    }

    /// The one finite value the range holds, if it holds one.
    pub(crate) fn single(self) -> Option<f64> {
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
impl Hash for Interval {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.min + 0.0).to_bits().hash(state);
        (self.max + 0.0).to_bits().hash(state);
        self.missing.hash(state);
    }
}

/// Colors keep independent missing flags. Arrays have a length and a
/// range for entries. A channel range never widens the other channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Band {
    Scalar(Interval),
    Color([Interval; 3]),
    List { length: Interval, entries: Interval },
}
impl egglog::BaseValue for Band {}

impl Band {
    pub(crate) const ANY: Self = Self::Scalar(Interval::ANY);
    pub(crate) fn whole(self) -> Interval {
        match self {
            Self::Scalar(a) => a,
            Self::Color([r, g, b]) => r.union(g).union(b),
            Self::List { .. } => Interval::ANY,
        }
    }
    pub(crate) fn scalar(min: f64, max: f64, missing: bool) -> Self {
        Self::Scalar(Interval::new(min, max, missing))
    }
    pub(crate) fn real() -> Self {
        Self::Scalar(Interval::ANY.present())
    }
    pub(crate) fn time() -> Self {
        Self::Scalar(Interval::new(-(u64::MAX as f64), u64::MAX as f64, false))
    }
    pub(crate) fn duration() -> Self {
        Self::Scalar(Interval::new(0.0, u64::MAX as f64, false))
    }
    pub(crate) fn ordinal() -> Self {
        Self::Scalar(Interval::new(0.0, f64::from(i32::MAX), false))
    }
    pub(crate) fn is_finite(self) -> bool {
        self.whole().is_finite()
    }
    pub(crate) fn present_only(self) -> Self {
        Self::Scalar(self.whole().present())
    }
    pub(crate) fn optional(self) -> Self {
        self.map(|x| Interval { missing: true, ..x })
    }
    pub(crate) fn nonnegative(self) -> bool {
        self.whole().min >= 0.0
    }
    pub(crate) fn away_from_zero(self) -> bool {
        self.whole().min >= f64::from(f32::MIN_POSITIVE)
            || self.whole().max <= -f64::from(f32::MIN_POSITIVE)
    }
    pub(crate) fn entirely_less(self, other: Self) -> bool {
        self.whole().max < other.whole().min
    }
    pub(crate) fn entirely_le(self, other: Self) -> bool {
        self.whole().max <= other.whole().min
    }
    pub(crate) fn exact_int(self) -> Option<i32> {
        self.whole().single().map(|v| v as i32)
    }
    pub(crate) fn exact_float(self) -> Option<f32> {
        self.whole().single().map(|v| v as f32)
    }
    pub(crate) fn covers(self, lo: f64, hi: f64) -> bool {
        self.whole().is_finite() && lo <= self.whole().min && hi >= self.whole().max
    }
    pub(crate) fn interior_range(self, inner: Self) -> bool {
        let (x, y) = (self.whole(), inner.whole());
        x.min < x.max && x.min <= y.min && y.max <= x.max
    }
    pub(crate) fn zero_range(self) -> bool {
        self.whole().min == 0.0 && self.whole().max == 0.0
    }
    pub(crate) fn neg(self) -> Self {
        self.map(|x| Interval::new(-x.max, -x.min, x.missing))
    }
    pub(crate) fn abs(self) -> Self {
        self.map(|x| {
            let lo = if x.excludes_zero() {
                x.min.abs().min(x.max.abs())
            } else {
                0.0
            };
            Interval::new(lo, x.min.abs().max(x.max.abs()), x.missing)
        })
    }
    pub(crate) fn floor(self) -> Self {
        self.map(|x| x.monotonic(f64::floor))
    }
    pub(crate) fn ceil(self) -> Self {
        self.map(|x| x.monotonic(f64::ceil))
    }
    pub(crate) fn round(self) -> Self {
        self.map(|x| x.monotonic(f64::round))
    }
    pub(crate) fn exp(self) -> Self {
        self.map(|x| x.monotonic(f64::exp))
    }
    pub(crate) fn sqrt(self) -> Self {
        self.map(|x| {
            Interval::new(
                x.min.max(0.0).sqrt(),
                x.max.max(0.0).sqrt(),
                x.missing || x.min < 0.0,
            )
        })
    }
    pub(crate) fn wrap(self) -> Self {
        self.map(Interval::wrapped)
    }
    pub(crate) fn to_float(self) -> Self {
        self.map(|x| {
            Interval::new(
                x.min.max(f64::from(i32::MIN)) as f32 as f64,
                x.max.min(f64::from(i32::MAX as f32)) as f32 as f64,
                false,
            )
        })
    }
    pub(crate) fn trunc(self) -> Self {
        self.map(|x| Interval::new(f64::from(x.min as i32), f64::from(x.max as i32), false))
    }
    pub(crate) fn plus(self, other: Self) -> Self {
        self.pair(other, |x, y| x.corners(y, |l, h| l + h))
    }
    pub(crate) fn minus(self, other: Self) -> Self {
        self.pair(other, |x, y| x.corners(y, |l, h| l - h))
    }
    pub(crate) fn times(self, other: Self) -> Self {
        self.pair(other, |x, y| x.corners(y, |l, h| l * h))
    }
    pub(crate) fn quotient(self, other: Self) -> Self {
        self.pair(other, |x, y| {
            if y.excludes_zero() {
                x.corners(y, |l, h| l / h)
            } else {
                Interval::ANY
            }
        })
    }
    pub(crate) fn remainder(self, other: Self, delta: i64) -> Self {
        self.pair(other, |x, y| {
            if !y.excludes_zero() {
                return Interval::ANY;
            }
            let m = y.min.abs().max(y.max.abs()) - delta as f64;
            Interval::new(-m, m, x.missing || y.missing)
        })
    }
    pub(crate) fn min_band(self, other: Self) -> Self {
        self.pair(other, |x, y| {
            Interval::new(x.min.min(y.min), x.max.min(y.max), x.missing || y.missing)
        })
    }
    pub(crate) fn max_band(self, other: Self) -> Self {
        self.pair(other, |x, y| {
            Interval::new(x.min.max(y.min), x.max.max(y.max), x.missing || y.missing)
        })
    }
    pub(crate) fn coalesce(self, other: Self) -> Self {
        self.pair(other, |x, y| {
            Interval::new(x.min.min(y.min), x.max.max(y.max), x.missing && y.missing)
        })
    }
    pub(crate) fn color(a: Self, b: Self, c: Self) -> Self {
        Self::Color([a.whole(), b.whole(), c.whole()])
    }
    pub(crate) fn channel(self, i: usize) -> Self {
        Self::Scalar(self.ch(i))
    }
    pub(crate) fn array(n: usize, entries: Self) -> Self {
        Self::List {
            length: Interval::exact(n as f64),
            entries: entries.whole(),
        }
    }
    pub(crate) fn length_band(self) -> Self {
        Self::Scalar(self.length())
    }
    pub(crate) fn entry(self) -> Self {
        match self {
            Self::List { entries, .. } => Self::Scalar(entries),
            _ => Self::ANY,
        }
    }
    pub(crate) fn last_mark(self) -> Self {
        Self::Scalar(Interval::new(-1.0, self.length().max - 1.0, false))
    }
    pub(crate) fn half_open(lo: Self, hi: Self) -> Self {
        Self::Scalar(Interval::new(lo.whole().min, hi.whole().max - 1.0, false))
    }
    pub(crate) fn cardinality(lo: Self, hi: Self) -> Self {
        Self::Scalar(lo.whole().iterations_to(hi.whole()))
    }
    pub(crate) fn upper_int(self) -> u32 {
        self.whole().max.ceil() as u32
    }
    pub(crate) fn zero_to(self) -> Self {
        Self::Scalar(Interval::new(0.0, self.whole().max, false))
    }
    pub(crate) fn one_to(self) -> Self {
        Self::Scalar(Interval::new(1.0, self.whole().max, false))
    }
    pub(crate) fn includes_origin(lo: Self, hi: Self) -> bool {
        lo.whole().max <= 0.0 && hi.whole().min > 0.0
    }
    pub(crate) fn list_range(n: Self, x: Self) -> Self {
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
    pub(crate) fn union(self, other: Self) -> Self {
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
    pub(crate) fn intersect(self, other: Self) -> Self {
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
    pub(crate) fn datum(v: &Lit) -> Self {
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
}

pub(super) fn install(eg: &mut EGraph) {
    Native::<Band>::new("Band").register(eg);
    add_primitive!(
        eg,
        "interior-range" = |a: Band, b: Band| -> bool { a.interior_range(b) }
    );
    add_primitive!(eg, "zero-range" = |b: Band| -> bool { b.zero_range() });
    add_primitive!(
        eg,
        "covers" = |x: Band, l: F, h: F| -> bool { x.covers(l.0.0, h.0.0) }
    );
    add_primitive!(eg, "finite" = |x: Band| -> bool { x.whole().is_finite() });
    add_primitive!(
        eg,
        "present-only" = |x: Band| -> Band { Band::Scalar(x.whole().present()) }
    );
    add_primitive!(
        eg,
        "nonnegative" = |x: Band| -> bool { x.whole().min >= 0.0 }
    );
    add_primitive!(
        eg,
        "away-from-zero" = |x: Band| -> bool {
            x.whole().min >= f64::from(f32::MIN_POSITIVE)
                || x.whole().max <= -f64::from(f32::MIN_POSITIVE)
        }
    );
    add_primitive!(
        eg,
        "entirely-less" = |x: Band, y: Band| -> bool { x.whole().max < y.whole().min }
    );
    add_primitive!(
        eg,
        "entirely-le" = |x: Band, y: Band| -> bool { x.whole().max <= y.whole().min }
    );
    add_primitive!(eg,"exact-float"=|x:Band| -?> Datum {
        x.whole().single().map(|v|Datum::new(Lit::Float(v as f32)))
    });
    add_primitive!(eg,"exact-int"=|x:Band| -?> Datum {
        x.whole().single().map(|v|Datum::new(Lit::Int(v as i32)))
    });
    add_primitive!(eg, "unknown" = || -> Band { Band::ANY });
    add_primitive!(
        eg,
        "real-bounds" = || -> Band { Band::Scalar(Interval::ANY.present()) }
    );
    add_primitive!(
        eg,
        "time-bounds" =
            || -> Band { Band::Scalar(Interval::new(-(u64::MAX as f64), u64::MAX as f64, false)) }
    );
    add_primitive!(
        eg,
        "duration-bounds" = || -> Band { Band::Scalar(Interval::new(0.0, u64::MAX as f64, false)) }
    );
    add_primitive!(
        eg,
        "ordinal-bounds" =
            || -> Band { Band::Scalar(Interval::new(0.0, f64::from(i32::MAX), false)) }
    );
    add_primitive!(
        eg,
        "value-bounds" = |v: Datum| -> Band { Band::datum(v.val()) }
    );
    add_primitive!(
        eg,
        "meet-bounds" = |a: Band, b: Band| -> Band { a.intersect(b) }
    );
    add_primitive!(
        eg,
        "join-bounds" = |a: Band, b: Band| -> Band { a.union(b) }
    );
    // These primitives are interval arithmetic only. Which operations
    // wrap, can be missing, preserve a channel or admit a tighter proof
    // is specified by the rules for the corresponding native constructor.
    add_primitive!(
        eg,
        "band" = |l: F, h: F, missing: bool| -> Band {
            Band::Scalar(Interval::new(l.0.0, h.0.0, missing))
        }
    );
    add_primitive!(
        eg,
        "optional" = |a: Band| -> Band { a.map(|x| Interval { missing: true, ..x }) }
    );
    add_primitive!(
        eg,
        "neg-range" = |a: Band| -> Band { a.map(|x| Interval::new(-x.max, -x.min, x.missing)) }
    );
    add_primitive!(
        eg,
        "abs-range" = |a: Band| -> Band {
            a.map(|x| {
                let lo = if x.excludes_zero() {
                    x.min.abs().min(x.max.abs())
                } else {
                    0.0
                };
                Interval::new(lo, x.min.abs().max(x.max.abs()), x.missing)
            })
        }
    );
    add_primitive!(
        eg,
        "floor-range" = |a: Band| -> Band { a.map(|x| x.monotonic(f64::floor)) }
    );
    add_primitive!(
        eg,
        "ceil-range" = |a: Band| -> Band { a.map(|x| x.monotonic(f64::ceil)) }
    );
    add_primitive!(
        eg,
        "round-range" = |a: Band| -> Band { a.map(|x| x.monotonic(f64::round)) }
    );
    add_primitive!(
        eg,
        "exp-range" = |a: Band| -> Band { a.map(|x| x.monotonic(f64::exp)) }
    );
    add_primitive!(
        eg,
        "sqrt-range" = |a: Band| -> Band {
            a.map(|x| {
                Interval::new(
                    x.min.max(0.0).sqrt(),
                    x.max.max(0.0).sqrt(),
                    x.missing || x.min < 0.0,
                )
            })
        }
    );
    add_primitive!(
        eg,
        "wrap-range" = |a: Band| -> Band { a.map(Interval::wrapped) }
    );
    add_primitive!(
        eg,
        "float-range" = |a: Band| -> Band {
            a.map(|x| {
                Interval::new(
                    x.min.max(f64::from(i32::MIN)) as f32 as f64,
                    x.max.min(f64::from(i32::MAX as f32)) as f32 as f64,
                    false,
                )
            })
        }
    );
    add_primitive!(
        eg,
        "trunc-range" = |a: Band| -> Band {
            a.map(|x| Interval::new(f64::from(x.min as i32), f64::from(x.max as i32), false))
        }
    );
    add_primitive!(
        eg,
        "plus-range" = |a: Band, b: Band| -> Band { a.pair(b, |x, y| x.corners(y, |l, h| l + h)) }
    );
    add_primitive!(
        eg,
        "minus-range" = |a: Band, b: Band| -> Band { a.pair(b, |x, y| x.corners(y, |l, h| l - h)) }
    );
    add_primitive!(
        eg,
        "times-range" = |a: Band, b: Band| -> Band { a.pair(b, |x, y| x.corners(y, |l, h| l * h)) }
    );
    add_primitive!(
        eg,
        "quotient-range" = |a: Band, b: Band| -> Band {
            a.pair(b, |x, y| {
                if y.excludes_zero() {
                    x.corners(y, |l, h| l / h)
                } else {
                    Interval::ANY
                }
            })
        }
    );
    add_primitive!(
        eg,
        "remainder-range" = |a: Band, b: Band, delta: i64| -> Band {
            a.pair(b, |x, y| {
                if !y.excludes_zero() {
                    return Interval::ANY;
                }
                let m = y.min.abs().max(y.max.abs()) - delta as f64;
                Interval::new(-m, m, x.missing || y.missing)
            })
        }
    );
    add_primitive!(
        eg,
        "min-range" = |a: Band, b: Band| -> Band {
            a.pair(b, |x, y| {
                Interval::new(x.min.min(y.min), x.max.min(y.max), x.missing || y.missing)
            })
        }
    );
    add_primitive!(
        eg,
        "max-range" = |a: Band, b: Band| -> Band {
            a.pair(b, |x, y| {
                Interval::new(x.min.max(y.min), x.max.max(y.max), x.missing || y.missing)
            })
        }
    );
    add_primitive!(
        eg,
        "coalesce-range" = |a: Band, b: Band| -> Band {
            a.pair(b, |x, y| {
                Interval::new(x.min.min(y.min), x.max.max(y.max), x.missing && y.missing)
            })
        }
    );
    add_primitive!(
        eg,
        "color-bounds" =
            |a: Band, b: Band, c: Band| -> Band { Band::Color([a.whole(), b.whole(), c.whole()]) }
    );
    add_primitive!(
        eg,
        "channel-bounds" = |a: Band, i: i64| -> Band { Band::Scalar(a.ch(i as usize)) }
    );
    add_primitive!(
        eg,
        "array-bounds" = |n: i64, v: Band| -> Band {
            Band::List {
                length: Interval::exact(n as f64),
                entries: v.whole(),
            }
        }
    );
    add_primitive!(
        eg,
        "length-bounds" = |xs: Band| -> Band { Band::Scalar(xs.length()) }
    );
    add_primitive!(
        eg,
        "entry-bounds" = |xs: Band| -> Band {
            match xs {
                Band::List { entries, .. } => Band::Scalar(entries),
                _ => Band::ANY,
            }
        }
    );
    add_primitive!(
        eg,
        "last-bounds" =
            |xs: Band| -> Band { Band::Scalar(Interval::new(-1.0, xs.length().max - 1.0, false)) }
    );
    add_primitive!(
        eg,
        "half-open" = |lo: Band, hi: Band| -> Band {
            Band::Scalar(Interval::new(lo.whole().min, hi.whole().max - 1.0, false))
        }
    );
    add_primitive!(
        eg,
        "cardinality" =
            |lo: Band, hi: Band| -> Band { Band::Scalar(lo.whole().iterations_to(hi.whole())) }
    );
    add_primitive!(
        eg,
        "upper-int" = |r: Band| -> i64 { i64::from(r.whole().max.ceil() as u32) }
    );
    add_primitive!(
        eg,
        "zero-to" = |r: Band| -> Band { Band::Scalar(Interval::new(0.0, r.whole().max, false)) }
    );
    add_primitive!(
        eg,
        "one-to" = |r: Band| -> Band { Band::Scalar(Interval::new(1.0, r.whole().max, false)) }
    );
    add_primitive!(
        eg,
        "includes-origin" =
            |l: Band, h: Band| -> bool { l.whole().max <= 0.0 && h.whole().min > 0.0 }
    );
    add_primitive!(
        eg,
        "list-range" = |n: Band, x: Band| -> Band {
            Band::List {
                length: n.whole(),
                entries: x.whole(),
            }
        }
    );
}
