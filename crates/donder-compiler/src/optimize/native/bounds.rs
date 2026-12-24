//! Outward numeric transfers used by the interval rules. The inputs
//! are numbers and ranges only. No operation can access the database.
use super::{Datum, Name};
use crate::equations::Native;
use donder_language::{
    ir::{Binary, Unary},
    values::Value as Lit,
};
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

    fn union(self, other: Self) -> Self {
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

fn unary(op: Unary, value: Interval, int: bool) -> Interval {
    match op {
        Unary::Negate if int => Interval::new(-value.max, -value.min, false).wrapped(),
        Unary::Negate => Interval::new(-value.max, -value.min, value.missing),
        Unary::Abs => {
            let low = if value.min <= 0.0 && value.max >= 0.0 {
                0.0
            } else {
                value.min.abs().min(value.max.abs())
            };
            let abs = Interval::new(low, value.min.abs().max(value.max.abs()), value.missing);
            if int { abs.wrapped() } else { abs }
        }
        Unary::Floor => value.monotonic(f64::floor),
        Unary::Ceil => value.monotonic(f64::ceil),
        Unary::Round => value.monotonic(f64::round),
        Unary::Sqrt => Interval::new(
            value.min.max(0.0).sqrt(),
            value.max.max(0.0).sqrt(),
            value.missing || value.min < 0.0,
        ),
        Unary::IntToFloat => {
            let (min, max) = (f64::from(i32::MIN), f64::from(i32::MAX as f32));
            Interval::new(
                value.min.max(min) as f32 as f64,
                value.max.min(max) as f32 as f64,
                false,
            )
        }
        // Truncation saturates at the int range, and NaN becomes zero.
        Unary::FloatToInt => {
            let min = value
                .min
                .trunc()
                .clamp(f64::from(i32::MIN), f64::from(i32::MAX));
            let max = value
                .max
                .trunc()
                .clamp(f64::from(i32::MIN), f64::from(i32::MAX));
            let converted = Interval::new(min, max, false);
            if value.missing {
                converted.union(Interval::exact(0.0))
            } else {
                converted
            }
        }
        Unary::Smoothstep | Unary::Rand => Interval::new(0.0, 1.0, value.missing),
        Unary::Intensity => value,
        Unary::Exp => value.monotonic(f64::exp),
        Unary::Sin | Unary::Cos => Interval::new(-1.0, 1.0, !value.is_finite()),
        _ => Interval::ANY,
    }
}

fn binary(op: Binary, left: Interval, right: Interval, int: bool, square: bool) -> Interval {
    match op {
        Binary::Add if int => left.corners(right, |a, b| a + b).wrapped(),
        Binary::Subtract if int => left.corners(right, |a, b| a - b).wrapped(),
        Binary::Multiply if int => left.corners(right, |a, b| a * b).wrapped(),
        // A square is never negative.
        Binary::Multiply if square => {
            let (low, high) = (left.min * left.min, left.max * left.max);
            let least = if left.min <= 0.0 && left.max >= 0.0 {
                0.0
            } else {
                low.min(high)
            };
            Interval::new(least, low.max(high), left.missing)
        }
        Binary::Add => left.corners(right, |a, b| a + b),
        Binary::Subtract => left.corners(right, |a, b| a - b),
        Binary::Multiply => left.corners(right, |a, b| a * b),
        Binary::Divide if !int && right.excludes_zero() => left.corners(right, |a, b| a / b),
        Binary::Min => Interval::new(
            left.min.min(right.min),
            left.max.min(right.max),
            left.missing || right.missing,
        ),
        Binary::Max => Interval::new(
            left.min.max(right.min),
            left.max.max(right.max),
            left.missing || right.missing,
        ),
        // The range of a fixed curve bounds its linear interpolation.
        // Position and degenerate segments can still produce missing.
        Binary::CurveSample if left.is_finite() => Interval::new(left.min, left.max, true),
        Binary::ValueOr => Interval::new(
            left.min.min(right.min),
            left.max.max(right.max),
            left.missing && right.missing,
        ),
        Binary::Remainder if !int && right.excludes_zero() => {
            let magnitude = right.min.abs().max(right.max.abs());
            Interval::new(-magnitude, magnitude, left.missing || right.missing)
        }
        Binary::Remainder if int && right.excludes_zero() => {
            let magnitude = right.min.abs().max(right.max.abs()) - 1.0;
            Interval::new(-magnitude, magnitude, false)
        }
        _ => Interval::ANY,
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
    pub(super) const ANY: Self = Self::Scalar(Interval::ANY);
    pub(crate) fn whole(self) -> Interval {
        match self {
            Self::Scalar(a) => a,
            Self::Color([r, g, b]) => r.union(g).union(b),
            Self::List { .. } => Interval::ANY,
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
    fn pair(self, other: Self, f: impl Fn(Interval, Interval) -> Interval) -> Self {
        if matches!(self, Self::Color(_)) || matches!(other, Self::Color(_)) {
            Self::Color(std::array::from_fn(|i| f(self.ch(i), other.ch(i))))
        } else {
            Self::Scalar(f(self.whole(), other.whole()))
        }
    }
    fn union(self, other: Self) -> Self {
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
    fn intersect(self, other: Self) -> Self {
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
    pub(super) fn datum(v: &Lit) -> Self {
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
        "coefficient-bounds" = |v: Datum, b: Band| -> Band {
            coefficient(v.val(), b.whole())
                .map_or(Band::ANY, |(l, h)| Band::Scalar(Interval::new(l, h, false)))
        }
    );
    add_primitive!(
        eg,
        "zero-range" = |b: Band| -> bool { b.whole().min == 0.0 && b.whole().max == 0.0 }
    );
    add_primitive!(
        eg,
        "covers" = |x: Band, l: F, h: F| -> bool {
            x.whole().is_finite() && l.0.0 <= x.whole().min && h.0.0 >= x.whole().max
        }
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
    add_primitive!(
        eg,
        "unary-bounds" = |op: i64, a: Band, int: bool| -> Band {
            Band::Scalar(unary(Name::at(op).into(), a.whole(), int))
        }
    );
    add_primitive!(
        eg,
        "binary-bounds" = |op: i64, a: Band, b: Band, int: bool| -> Band {
            a.pair(b, |x, y| binary(Name::at(op).into(), x, y, int, false))
        }
    );
    add_primitive!(
        eg,
        "square-bounds" =
            |a: Band| -> Band { a.pair(a, |x, y| binary(Binary::Multiply, x, y, false, true)) }
    );
    add_primitive!(
        eg,
        "frac-bounds" =
            |a: Band| -> Band { Band::Scalar(Interval::new(0.0, 1.0, !a.whole().is_finite())) }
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
        "mix-bounds" = |a: Band, b: Band, t: Band| -> Band {
            a.pair(b, |x, y| {
                let delta = y.corners(x, |a, b| a - b);
                x.corners(delta.corners(t.whole(), |a, b| a * b), |a, b| a + b)
            })
        }
    );
    add_primitive!(
        eg,
        "clamp-bounds" = |v: Band, l: Band, h: Band| -> Band {
            {
                let (x, l, h) = (v.whole(), l.whole(), h.whole());
                Band::Scalar(Interval::new(
                    x.min.max(l.min).min(h.min),
                    x.max.max(l.max).min(h.max),
                    x.missing || l.missing || h.missing,
                ))
            }
        }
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
        "possibly-empty" = |x: Band, n: Band| -> Band {
            {
                let a = x.whole();
                Band::Scalar(Interval::new(
                    a.min,
                    a.max,
                    a.missing || n.whole().min <= 0.0,
                ))
            }
        }
    );
    add_primitive!(
        eg,
        "repeated-int" = |x: Band, n: Band| -> Band {
            if x.whole().is_finite() {
                Band::Scalar(x.whole().corners(n.whole(), |x, n| x * n).wrapped())
            } else {
                Band::ANY
            }
        }
    );
    add_primitive!(
        eg,
        "table-bounds" = |n: Band, x: Band| -> Band {
            Band::List {
                length: n.whole(),
                entries: x.whole().union(Interval::exact(0.0)),
            }
        }
    );
    add_primitive!(
        eg,
        "prefix-bounds" = |n: Band, x: Band| -> Band {
            Band::List {
                length: n.whole().monotonic(|a| a + 1.0),
                entries: x.whole(),
            }
        }
    );
}

const FINITE: (f64, f64) = (-(f32::MAX as f64), f32::MAX as f64);

/// Retain coarse facts across the fixed frontier. Two templates of the
/// same shape share code regardless of the particular coefficients.
fn coefficient(v: &Lit, bounds: Interval) -> Option<(f64, f64)> {
    match v {
        Lit::Color(c)
            if [c.red, c.green, c.blue]
                .iter()
                .all(|x| (0.0..=1.0).contains(x)) =>
        {
            Some((0.0, 1.0))
        }
        Lit::Float(x) if (0.0..=1.0).contains(x) => Some((0.0, 1.0)),
        // A bounded coefficient remains bounded when prepared. Retain the
        // proof supplied by its expression, without specializing to x.
        Lit::Float(x)
            if x.is_finite()
                && bounds.min < bounds.max
                && (bounds.min..=bounds.max).contains(&f64::from(*x)) =>
        {
            Some((bounds.min, bounds.max))
        }
        Lit::Float(x) if x.is_finite() => Some(FINITE),
        Lit::Gradient(g)
            if g.stops.iter().all(|s| (0.0..=1.0).contains(&s.position))
                && g.stops.windows(2).all(|p| p[0].position < p[1].position) =>
        {
            Some((0.0, 1.0))
        }
        Lit::Curve(c)
            if c.points.iter().all(|p| (0.0..=1.0).contains(&p.value))
                && c.points.windows(2).all(|p| p[0].position < p[1].position) =>
        {
            Some((0.0, 1.0))
        }
        _ => None,
    }
}
