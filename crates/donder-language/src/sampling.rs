//! One word per optional real. Arithmetic inputs are finite or NaN. At
//! boundaries that can overflow, map both infinities to missing as well.
use alloc::vec::Vec;

use crate::values::{Color, Curve, CurvePoint, Gradient, GradientSpace, GradientStop};

#[cfg(test)]
mod tests;

/// Project a machine result into the language domain. The only private
/// infinities are untouched float extremum seeds, projected on loop exit.
#[inline(always)]
pub fn real(x: f32) -> f32 {
    if x.is_finite() { x } else { f32::NAN }
}

#[inline(always)]
pub fn real_color(c: Color) -> Color {
    rgb(real(c.red), real(c.green), real(c.blue))
}

#[inline(always)]
pub fn value_or(left: f32, right: f32) -> f32 {
    if left.is_finite() { left } else { real(right) }
}

/// The smaller of two floats, or NaN when either is: a failed compare picks
/// the right, so the left is tested for NaN.
#[inline(always)]
pub fn min_float(left: f32, right: f32) -> f32 {
    if left < right || left.is_nan() {
        left
    } else {
        right
    }
}

/// The larger of two floats, or NaN when either is.
#[inline(always)]
pub fn max_float(left: f32, right: f32) -> f32 {
    if left > right || left.is_nan() {
        left
    } else {
        right
    }
}

#[inline(always)]
pub fn clamp_float(value: f32, min: f32, max: f32) -> f32 {
    min_float(max_float(value, min), max)
}

#[inline(always)]
pub fn int_binary(op: crate::IntBinary, left: i32, right: i32) -> i32 {
    use crate::IntBinary;
    match op {
        IntBinary::Add => left.wrapping_add(right),
        IntBinary::Subtract => left.wrapping_sub(right),
        IntBinary::Multiply => left.wrapping_mul(right),
        IntBinary::Remainder => int_remainder(left, right),
        IntBinary::FloorDivide => int_floor_divide(left, right),
        IntBinary::Min => left.min(right),
        IntBinary::Max => left.max(right),
    }
}

/// Floored quotient, consistent with [`int_remainder`]. Integer division by
/// zero traps in hardware, so it is zero.
pub fn int_floor_divide(value: i32, divisor: i32) -> i32 {
    if divisor == 0 {
        return 0;
    }
    let quotient = value.wrapping_div(divisor);
    if value.wrapping_rem(divisor) != 0 && (value < 0) != (divisor < 0) {
        quotient - 1
    } else {
        quotient
    }
}

/// Floored remainder: a nonzero result takes the divisor's sign. Remainder by
/// zero traps in hardware, so it is zero.
pub fn int_remainder(value: i32, divisor: i32) -> i32 {
    if divisor == 0 {
        return 0;
    }
    let remainder = value.wrapping_rem(divisor);
    if remainder != 0 && (remainder < 0) != (divisor < 0) {
        remainder + divisor
    } else {
        remainder
    }
}

/// Floored remainder: a nonzero result takes the divisor's sign.
#[inline(always)]
pub fn float_remainder(value: f32, divisor: f32) -> f32 {
    let remainder = value % divisor;
    if remainder != 0.0 && (remainder < 0.0) != (divisor < 0.0) {
        remainder + divisor
    } else {
        remainder
    }
}

#[inline(always)]
pub fn rgb(red: f32, green: f32, blue: f32) -> Color {
    Color { red, green, blue }
}

/// Exponential steepness scaling for smooth tensions in `(-1.0, 1.0)`.
/// Exact `tension = ±1.0` evaluates as a true stair step (vertical jump at the
/// start or end of the segment).
pub const CURVE_TENSION_STEEPNESS: f32 = 16.0;

/// Maximum normalized chord error when adaptively flattening curved segments
/// for playback tables.
const CURVE_FLATTEN_TOLERANCE: f32 = 1e-4;
const CURVE_FLATTEN_MAX_DEPTH: u8 = 8;

/// Normalized exponential easing on `u` in `0..=1` for signed steepness `k`.
#[inline]
fn exponential_ease(k: f32, u: f32) -> f32 {
    if u <= 0.0 {
        return 0.0;
    }
    if u >= 1.0 {
        return 1.0;
    }
    if libm::fabsf(k) < 1e-4 {
        u + 0.5 * k * u * (u - 1.0)
    } else {
        (libm::expf(k * u) - 1.0) / (libm::expf(k) - 1.0)
    }
}

/// Evaluate a single segment from `start` to `finish` with visual-bow
/// `tension` in `-1.0..=1.0` at normalized fraction `u` in `0.0..=1.0`.
/// At `|tension| == 1.0`, the segment is a true stair step.
#[inline]
pub fn sample_curve_segment(start: f32, finish: f32, tension: f32, u: f32) -> f32 {
    if u.is_nan() {
        return f32::NAN;
    }
    let delta = finish - start;
    if delta == 0.0 || tension == 0.0 {
        return start + delta * u;
    }
    if libm::fabsf(tension) >= 1.0 {
        let jump_at_start = (delta > 0.0) == (tension > 0.0);
        return if jump_at_start {
            if u >= 0.0 { finish } else { start }
        } else if u >= 1.0 {
            finish
        } else {
            start
        };
    }
    let k = if delta > 0.0 {
        -tension * CURVE_TENSION_STEEPNESS
    } else {
        tension * CURVE_TENSION_STEEPNESS
    };
    start + delta * exponential_ease(k, u)
}

/// Exact tension for the sub-interval `[u0, u1]` of a segment with `tension`.
#[inline]
pub fn sub_segment_tension(tension: f32, u0: f32, u1: f32) -> f32 {
    if tension == 0.0 {
        return 0.0;
    }
    if libm::fabsf(tension) >= 1.0 {
        return if u0 <= 0.0 || u1 >= 1.0 {
            if tension > 0.0 { 1.0 } else { -1.0 }
        } else {
            0.0
        };
    }
    clamp_float(tension * (u1 - u0), -1.0, 1.0)
}

/// A curve's exact value at `position`; an empty curve or NaN position is
/// missing, NaN.
pub fn sample_curve(curve: &Curve, position: f32) -> f32 {
    let points = &curve.points;
    let Some(first) = points.first() else {
        return f32::NAN;
    };
    if position.is_nan() {
        return f32::NAN;
    }
    if points.len() == 1 || position < first.position {
        return first.value;
    }
    let last = &points[points.len() - 1];
    if position >= last.position {
        return last.value;
    }
    let index = 1 + points[1..points.len() - 1].partition_point(|point| point.position <= position);
    let previous = &points[index - 1];
    let next = &points[index];
    let span = next.position - previous.position;
    if span == 0.0 {
        return next.value;
    }
    let u = (position - previous.position) / span;
    sample_curve_segment(
        previous.value,
        next.value,
        curve.segment_tension(index - 1),
        u,
    )
}

/// Number of points [`flatten_curve`] emits for `curve`, without allocating.
pub fn flattened_curve_len(curve: &Curve) -> usize {
    if curve.points.is_empty() {
        return 0;
    }
    let mut count = 1usize;
    for (segment, pair) in curve.points.windows(2).enumerate() {
        let (start, finish) = (pair[0], pair[1]);
        let tension = curve.segment_tension(segment);
        let dx = finish.position - start.position;
        let dy = finish.value - start.value;
        if tension == 0.0 || dx <= 0.0 || dy == 0.0 {
            count += 1;
            continue;
        }
        if libm::fabsf(tension) >= 1.0 {
            count += 2;
            continue;
        }
        let k = if dy > 0.0 {
            -tension * CURVE_TENSION_STEEPNESS
        } else {
            tension * CURVE_TENSION_STEEPNESS
        };
        fn extra(k: f32, u0: f32, s0: f32, u1: f32, s1: f32, depth: u8) -> usize {
            let u_mid = 0.5 * (u0 + u1);
            let s_mid = exponential_ease(k, u_mid);
            let chord_mid = 0.5 * (s0 + s1);
            if depth >= CURVE_FLATTEN_MAX_DEPTH
                || libm::fabsf(s_mid - chord_mid) <= CURVE_FLATTEN_TOLERANCE
            {
                return 0;
            }
            1 + extra(k, u0, s0, u_mid, s_mid, depth + 1)
                + extra(k, u_mid, s_mid, u1, s1, depth + 1)
        }
        count += extra(k, 0.0, 0.0, 1.0, 1.0, 0) + 1;
    }
    count
}

/// Adaptively flatten curved segments of `curve` into piecewise-linear points
/// within [`CURVE_FLATTEN_TOLERANCE`] in normalized segment coordinates.
/// Linear, flat and vertical step segments emit no extra points.
pub fn flatten_curve(curve: &Curve) -> Vec<CurvePoint> {
    let Some(first) = curve.points.first() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(curve.points.len());
    out.push(*first);
    for (segment, pair) in curve.points.windows(2).enumerate() {
        let (start, finish) = (pair[0], pair[1]);
        let tension = curve.segment_tension(segment);
        let dx = finish.position - start.position;
        let dy = finish.value - start.value;
        if tension == 0.0 || dx <= 0.0 || dy == 0.0 {
            out.push(finish);
            continue;
        }
        if libm::fabsf(tension) >= 1.0 {
            let jump_at_start = (dy > 0.0) == (tension > 0.0);
            out.push(CurvePoint {
                position: if jump_at_start {
                    start.position
                } else {
                    finish.position
                },
                value: if jump_at_start {
                    finish.value
                } else {
                    start.value
                },
            });
            out.push(finish);
            continue;
        }
        let k = if dy > 0.0 {
            -tension * CURVE_TENSION_STEEPNESS
        } else {
            tension * CURVE_TENSION_STEEPNESS
        };
        #[allow(clippy::too_many_arguments)]
        fn subdivide(
            out: &mut Vec<CurvePoint>,
            start: CurvePoint,
            dx: f32,
            dy: f32,
            k: f32,
            u0: f32,
            s0: f32,
            u1: f32,
            s1: f32,
            depth: u8,
        ) {
            let u_mid = 0.5 * (u0 + u1);
            let s_mid = exponential_ease(k, u_mid);
            let chord_mid = 0.5 * (s0 + s1);
            if depth >= CURVE_FLATTEN_MAX_DEPTH
                || libm::fabsf(s_mid - chord_mid) <= CURVE_FLATTEN_TOLERANCE
            {
                return;
            }
            subdivide(out, start, dx, dy, k, u0, s0, u_mid, s_mid, depth + 1);
            out.push(CurvePoint {
                position: start.position + dx * u_mid,
                value: start.value + dy * s_mid,
            });
            subdivide(out, start, dx, dy, k, u_mid, s_mid, u1, s1, depth + 1);
        }
        subdivide(&mut out, start, dx, dy, k, 0.0, 0.0, 1.0, 1.0, 0);
        out.push(finish);
    }
    out
}

/// The slope of the segment from `start` to `finish`.
#[inline(always)]
fn segment_slope(start: &CurvePoint, finish: &CurvePoint) -> f32 {
    (finish.value - start.value) / (finish.position - start.position)
}

/// Each point's slope from the point before it, for [`sample_curve_sloped`];
/// the first point's is zero.
pub fn curve_slopes(points: &[CurvePoint], slopes: &mut [f32]) {
    slopes[0] = 0.0;
    for (index, slope) in slopes.iter_mut().enumerate().take(points.len()).skip(1) {
        *slope = segment_slope(&points[index - 1], &points[index]);
    }
}

/// A curve's value at `position`, holding its end values beyond its points,
/// with each segment's slope given by the index of its last point: a search,
/// then a multiply-add. A curve has at least one point.
#[inline(always)]
pub fn sample_curve_sloped(
    points: &[CurvePoint],
    slope: impl Fn(usize) -> f32,
    position: f32,
) -> f32 {
    let first = &points[0];
    if points.len() == 1 || position < first.position {
        return first.value;
    }
    let last = &points[points.len() - 1];
    if position >= last.position {
        return last.value;
    }
    let index = 1 + points[1..points.len() - 1].partition_point(|point| point.position <= position);
    let previous = &points[index - 1];
    previous.value + (position - previous.position) * slope(index)
}

/// Each point's area from the first point, for [`curve_integral_table`].
pub fn curve_prefix_areas(points: &[CurvePoint], areas: &mut [f32]) {
    let mut area = 0.0;
    for (index, slot) in areas.iter_mut().enumerate().take(points.len()) {
        *slot = area;
        if let Some(finish) = points.get(index + 1) {
            let start = &points[index];
            area += (finish.position - start.position) * (start.value + finish.value) * 0.5;
        }
    }
}

/// The area under the curve from position 0 to `position`, holding end
/// values beyond the authored points as in sampling, from the points' prefix
/// areas: a search for the
/// segment, not a walk over the segments before it.
pub fn curve_integral_table(points: &[CurvePoint], areas: &[f32], position: f32) -> f32 {
    area_from_start_table(points, areas, position) - area_from_start_table(points, areas, 0.0)
}

fn area_from_start_table(points: &[CurvePoint], areas: &[f32], position: f32) -> f32 {
    let first = &points[0];
    if position <= first.position {
        return (position - first.position) * first.value;
    }
    let segment = points[1..].partition_point(|point| point.position <= position);
    if let Some(finish) = points.get(segment + 1) {
        let start = &points[segment];
        let fraction = (position - start.position) / (finish.position - start.position);
        let value = start.value + (finish.value - start.value) * fraction;
        return areas[segment] + (position - start.position) * (start.value + value) * 0.5;
    }
    let last = &points[points.len() - 1];
    areas[points.len() - 1] + (position - last.position) * last.value
}

/// Latest arrival at `value`, including an exact touch, or NaN. A plateau
/// triggers on arrival, not continuously while held or again when leaving
/// it. Endpoint extension is a sampling rule and does not create crossing
/// events.
pub fn curve_last_crossing(points: &[CurvePoint], value: f32, before: f32) -> f32 {
    let end = points.partition_point(|point| point.position <= before);
    // Include the segment containing the query position, if there is one.
    for pair in points[..(end + 1).min(points.len())].windows(2).rev() {
        let (start, finish) = (&pair[0], &pair[1]);
        if value == start.value
            || value < start.value.min(finish.value)
            || value > start.value.max(finish.value)
        {
            continue;
        }
        // Equal-position points form a step. Only landing on the requested
        // value counts, not values skipped by the discontinuity.
        if start.position == finish.position && value != finish.value {
            continue;
        }
        let position = if value == finish.value {
            finish.position
        } else {
            start.position
                + (finish.position - start.position) * (value - start.value)
                    / (finish.value - start.value)
        };
        if position <= before {
            return position;
        }
    }
    let first = &points[0];
    if first.value == value && first.position <= before {
        first.position
    } else {
        f32::NAN
    }
}

/// Whether a curve's segments only rise, only fall, or both.
pub const CROSSINGS_INCREASING: u32 = 0;
pub const CROSSINGS_DECREASING: u32 = 1;
pub const CROSSINGS_MIXED: u32 = 2;

/// A curve segment solved for position: the position where it reaches a
/// value from `min_value` to `max_value`.
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct CrossingSegment {
    pub position_bias: f32,
    pub position_scale: f32,
    pub min_value: f32,
    pub max_value: f32,
}

/// A curve: its points and the tables that sample, integrate and invert it.
/// A curve has at least one point.
#[derive(Clone, Copy, Debug)]
pub struct CurveView<'a> {
    pub points: &'a [CurvePoint],
    /// Each point's area from the first ([`curve_prefix_areas`]).
    pub areas: &'a [f32],
    /// Each point's slope from the point before it ([`curve_slopes`]).
    pub slopes: &'a [f32],
    /// The crossings' kind ([`curve_crossings`]).
    pub kind: u32,
    pub crossings: &'a [CrossingSegment],
}

impl CurveView<'_> {
    pub fn sample(self, position: f32) -> f32 {
        sample_curve_sloped(self.points, |index| self.slopes[index], position)
    }

    pub fn integral(self, position: f32) -> f32 {
        curve_integral_table(self.points, self.areas, position)
    }

    pub fn last_crossing(self, value: f32, before: f32) -> f32 {
        curve_last_crossing(self.points, value, before)
    }

    /// The first position at or after `after` where the curve reaches
    /// `value`, or NaN; a flat segment at `value` is reached where it starts,
    /// or at `after` when it starts before. Rising or falling curves search
    /// their segments; others scan them.
    pub fn crossing(self, value: f32, after: f32) -> f32 {
        let reach = |segment: &CrossingSegment| {
            (value >= segment.min_value && value <= segment.max_value)
                .then_some(segment.position_bias + value * segment.position_scale)
        };
        let segments = self.crossings;
        let first = match segments {
            [] => None,
            [segment] => reach(segment),
            _ => match self.kind {
                CROSSINGS_INCREASING => {
                    let index = segments.partition_point(|segment| segment.max_value < value);
                    segments.get(index).and_then(reach)
                }
                CROSSINGS_DECREASING => {
                    let index = segments.partition_point(|segment| segment.min_value > value);
                    segments.get(index).and_then(reach)
                }
                _ => segments.iter().find_map(reach),
            },
        };
        match first {
            None => f32::NAN,
            Some(position) if position >= after => position,
            // Reached before `after`: search the segments ending at or after it.
            Some(_) => {
                let start = self.points[1..].partition_point(|point| point.position < after);
                segments
                    .iter()
                    .skip(start)
                    .find_map(|segment| match reach(segment) {
                        Some(position) if position >= after => Some(position),
                        Some(_) if segment.position_scale == 0.0 => Some(after),
                        _ => None,
                    })
                    .unwrap_or(f32::NAN)
            }
        }
    }
}

/// The crossing segments of `points` into `output`, at least
/// `points.len().max(1)` long; returns their kind and count.
pub fn curve_crossings(points: &[CurvePoint], output: &mut [CrossingSegment]) -> (u32, usize) {
    let mut increasing = true;
    let mut decreasing = true;
    let mut len = 0;
    for pair in points.windows(2) {
        let (start, end) = (&pair[0], &pair[1]);
        increasing &= start.value <= end.value;
        decreasing &= start.value >= end.value;
        let span = end.value - start.value;
        let position_scale = if span == 0.0 {
            0.0
        } else {
            (end.position - start.position) / span
        };
        output[len] = CrossingSegment {
            position_bias: start.position - start.value * position_scale,
            position_scale,
            min_value: start.value.min(end.value),
            max_value: start.value.max(end.value),
        };
        len += 1;
    }
    if let [point] = points {
        output[0] = CrossingSegment {
            position_bias: point.position,
            position_scale: 0.0,
            min_value: point.value,
            max_value: point.value,
        };
        len = 1;
    }
    let kind = if increasing {
        CROSSINGS_INCREASING
    } else if decreasing {
        CROSSINGS_DECREASING
    } else {
        CROSSINGS_MIXED
    };
    (kind, len)
}

/// A curve's points and tables as a show image holds them. An empty curve is
/// missing: one NaN point, so evaluation never meets an empty one.
#[derive(Clone, Debug)]
pub struct CurveTables {
    pub points: Vec<CurvePoint>,
    pub areas: Vec<f32>,
    pub slopes: Vec<f32>,
    pub crossings: Vec<CrossingSegment>,
    pub kind: u32,
}

impl CurveTables {
    pub fn new(curve: &Curve) -> Self {
        let flattened = flatten_curve(curve);
        let points = if flattened.is_empty() {
            alloc::vec![CurvePoint {
                position: 0.0,
                value: f32::NAN,
            }]
        } else {
            flattened
        };
        let mut areas = alloc::vec![0.0; points.len()];
        curve_prefix_areas(&points, &mut areas);
        let mut slopes = alloc::vec![0.0; points.len()];
        curve_slopes(&points, &mut slopes);
        let mut crossings = alloc::vec![CrossingSegment::default(); points.len()];
        let (kind, len) = curve_crossings(&points, &mut crossings);
        crossings.truncate(len);
        Self {
            points,
            areas,
            slopes,
            crossings,
            kind,
        }
    }

    pub fn view(&self) -> CurveView<'_> {
        CurveView {
            points: &self.points,
            areas: &self.areas,
            slopes: &self.slopes,
            kind: self.kind,
            crossings: &self.crossings,
        }
    }
}

#[inline]
pub fn sample_gradient(gradient: &Gradient, position: f32) -> Color {
    // An authored gradient may be empty, which is black; images never are.
    if gradient.stops.is_empty() {
        return Color::BLACK;
    }
    let stops = encode_gradient_stops(gradient.space, &gradient.stops);
    sample_gradient_stops(gradient.space, &stops, position)
}

/// A gradient's stops with their colors in the coordinates `space`
/// interpolates in, which [`sample_gradient_stops`] takes: the colors
/// themselves for linear RGB; hue (in turns, unwrapped along the shorter arc
/// from each stop to the next), saturation and value for HSV; cube-rooted LMS
/// for Oklab. A color whose hue or saturation means nothing, gray or black,
/// takes it from the nearest stop that has one.
pub fn encode_gradient_stops(space: GradientSpace, stops: &[GradientStop]) -> Vec<GradientStop> {
    let mut encoded: Vec<GradientStop> = stops
        .iter()
        .map(|stop| GradientStop {
            position: stop.position,
            color: space.encode(stop.color),
        })
        .collect();
    if space == GradientSpace::Hsv {
        let mut hues: Vec<f32> = encoded.iter().map(|stop| stop.color.red).collect();
        let mut saturations: Vec<f32> = encoded.iter().map(|stop| stop.color.green).collect();
        let hue_means_something: Vec<bool> = encoded
            .iter()
            .map(|stop| stop.color.green > 0.0 && stop.color.blue > 0.0)
            .collect();
        let saturation_means_something: Vec<bool> =
            encoded.iter().map(|stop| stop.color.blue > 0.0).collect();
        borrow_from_neighbors(&mut hues, &hue_means_something);
        borrow_from_neighbors(&mut saturations, &saturation_means_something);
        let mut previous = hues.first().copied().unwrap_or(0.0);
        for ((stop, hue), saturation) in encoded.iter_mut().zip(hues).zip(saturations) {
            let step = hue - previous;
            previous += step - libm::floorf(step + 0.5);
            stop.color.red = previous;
            stop.color.green = saturation;
        }
    }
    encoded
}

/// Replaces each value that means nothing with the one before it that does,
/// or for a leading run the first that does.
fn borrow_from_neighbors(values: &mut [f32], means_something: &[bool]) {
    let Some(first) = means_something.iter().position(|&valid| valid) else {
        return;
    };
    let mut last = values[first];
    for (value, &valid) in values.iter_mut().zip(means_something) {
        if valid {
            last = *value;
        } else {
            *value = last;
        }
    }
}

impl GradientSpace {
    /// `color` as the coordinates this space interpolates in, before hue
    /// unwrapping.
    fn encode(self, color: Color) -> Color {
        match self {
            Self::LinearRgb => color,
            Self::Hsv => Color {
                red: color_hue(color),
                green: color_saturation(color),
                blue: color_intensity(color),
            },
            Self::Oklab => {
                let (red, green, blue) = (color.red, color.green, color.blue);
                Color {
                    red: libm::cbrtf(
                        0.412_221_47 * red + 0.536_332_55 * green + 0.051_445_995 * blue,
                    ),
                    green: libm::cbrtf(
                        0.211_903_5 * red + 0.680_699_5 * green + 0.107_396_96 * blue,
                    ),
                    blue: libm::cbrtf(
                        0.088_302_46 * red + 0.281_718_85 * green + 0.629_978_7 * blue,
                    ),
                }
            }
        }
    }

    /// The color at coordinates [`Self::encode`] and interpolation produced.
    #[inline(always)]
    fn decode(self, coordinates: Color) -> Color {
        match self {
            Self::LinearRgb => coordinates,
            Self::Hsv => hsv(coordinates.red, coordinates.green, coordinates.blue),
            Self::Oklab => {
                let l = coordinates.red * coordinates.red * coordinates.red;
                let m = coordinates.green * coordinates.green * coordinates.green;
                let s = coordinates.blue * coordinates.blue * coordinates.blue;
                Color {
                    red: 4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_93 * s,
                    green: -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
                    blue: -0.004_196_086 * l - 0.703_418_6 * m + 1.707_614_7 * s,
                }
            }
        }
    }
}

/// A gradient stop as an image or an authored value holds it.
pub trait Stop: Sized {
    fn position(&self) -> f32;
    fn color(&self) -> Color;
    /// One over the width of the span from this stop to `next`.
    #[inline(always)]
    fn inverse(&self, next: &Self) -> f32 {
        1.0 / (next.position() - self.position())
    }
}

impl Stop for GradientStop {
    #[inline(always)]
    fn position(&self) -> f32 {
        self.position
    }
    #[inline(always)]
    fn color(&self) -> Color {
        self.color
    }
}

/// A gradient's color at `position`, from stops whose colors
/// [`encode_gradient_stops`] put in `space`'s coordinates. Equal-position
/// stops form a step: the last stop wins at the exact position. A gradient
/// has at least one stop.
pub fn sample_gradient_stops<S: Stop>(space: GradientSpace, stops: &[S], position: f32) -> Color {
    let first = &stops[0];
    if stops.len() == 1 || position < first.position() {
        return space.decode(first.color());
    }
    let last = &stops[stops.len() - 1];
    if position >= last.position() {
        return space.decode(last.color());
    }
    // Gradients hold a few stops: a scan finds the span. It ends before the
    // last stop, which is past `position`.
    let mut index = 1;
    while stops[index].position() <= position {
        index += 1;
    }
    let previous = &stops[index - 1];
    let stop = &stops[index];
    space.decode(mix_colors(
        previous.color(),
        stop.color(),
        (position - previous.position()) * previous.inverse(stop),
    ))
}

/// `f` of each channel of `a` and `b`.
#[inline(always)]
pub fn per_channel(a: Color, b: Color, f: impl Fn(f32, f32) -> f32) -> Color {
    Color {
        red: f(a.red, b.red),
        green: f(a.green, b.green),
        blue: f(a.blue, b.blue),
    }
}

/// `left` to `right` by `t`.
#[inline(always)]
pub fn mix_colors(left: Color, right: Color, t: f32) -> Color {
    per_channel(left, right, |a, b| a + (b - a) * t)
}

#[inline(always)]
pub fn scale_color(color: Color, scale: f32) -> Color {
    Color {
        red: color.red * scale,
        green: color.green * scale,
        blue: color.blue * scale,
    }
}

#[inline(always)]
pub fn invert_color(color: Color) -> Color {
    Color {
        red: 1.0 - color.red,
        green: 1.0 - color.green,
        blue: 1.0 - color.blue,
    }
}

#[inline(always)]
fn brightest(color: Color) -> f32 {
    max_float(max_float(color.red, color.green), color.blue)
}

#[inline(always)]
fn dimmest(color: Color) -> f32 {
    min_float(min_float(color.red, color.green), color.blue)
}

#[inline(always)]
pub fn color_intensity(color: Color) -> f32 {
    brightest(color)
}

/// HSV hue in turns, in [0, 1). Achromatic colors have hue zero.
#[inline]
pub fn color_hue(color: Color) -> f32 {
    let (max, min) = (brightest(color), dimmest(color));
    if max == min {
        return 0.0;
    }
    let chroma = max - min;
    let sector = if max == color.red {
        (color.green - color.blue) / chroma
    } else if max == color.green {
        (color.blue - color.red) / chroma + 2.0
    } else {
        (color.red - color.green) / chroma + 4.0
    };
    let hue = sector * (1.0 / 6.0);
    if hue < 0.0 { hue + 1.0 } else { hue }
}

/// HSV saturation in [0, 1]. Black has saturation zero.
#[inline]
pub fn color_saturation(color: Color) -> f32 {
    let (max, min) = (brightest(color), dimmest(color));
    if max == 0.0 { 0.0 } else { (max - min) / max }
}

/// `color` with its hue replaced by `hue`, or shifted by it when `shift`,
/// keeping its saturation and intensity.
pub fn recolor(color: Color, hue: f32, shift: bool) -> Color {
    let (max, min) = (brightest(color), dimmest(color));
    // Saturation is defined as zero at zero intensity, even if a
    // different channel is negative. Match the unfused HSV expression.
    if max == 0.0 {
        return Color::BLACK;
    }
    let hue = if shift { color_hue(color) + hue } else { hue };
    hue_color(hue, max - min, min)
}

/// The color of `hue` with `chroma` above the dimmest channel `base`.
fn hue_color(hue: f32, chroma: f32, base: f32) -> Color {
    // Achromatic colors have no hue, including when hue is missing.
    if chroma == 0.0 {
        return rgb(base, base, base);
    }
    let sector = (hue - libm::floorf(hue)) * 6.0;
    let whole = sector as i32;
    let rise = sector - whole as f32;
    let (up, down) = (chroma * rise, chroma * (1.0 - rise));
    let (red, green, blue) = match whole {
        0 => (chroma, up, 0.0),
        1 => (down, chroma, 0.0),
        2 => (0.0, chroma, up),
        3 => (0.0, down, chroma),
        4 => (up, 0.0, chroma),
        _ => (chroma, 0.0, down),
    };
    rgb(red + base, green + base, blue + base)
}

/// HSV from hue in turns, and saturation and value.
#[inline]
pub fn hsv(h: f32, s: f32, v: f32) -> Color {
    let chroma = v * s;
    hue_color(h, chroma, v - chroma)
}

/// MurmurHash3's 32-bit avalanche finalizer over the seed's bits: stateless,
/// allocation-free and 32-bit.
#[inline(always)]
pub fn deterministic_random_seed(seed: f32) -> f32 {
    if seed.is_nan() {
        return seed;
    }
    let mut value = seed.to_bits();
    value ^= value >> 16;
    value = value.wrapping_mul(0x85eb_ca6b);
    value ^= value >> 13;
    value = value.wrapping_mul(0xc2b2_ae35);
    value ^= value >> 16;
    // The upper 24 bits convert exactly to f32 and cannot round up to 1.
    (value >> 8) as f32 * (1.0 / 16_777_216.0)
}

#[inline(always)]
pub fn float_unary(op: crate::FloatUnary, value: f32) -> f32 {
    use crate::FloatUnary;
    match op {
        FloatUnary::Negate => -value,
        FloatUnary::Smoothstep => smoothstep(value),
        FloatUnary::Rand => deterministic_random_seed(value),
        FloatUnary::Sin => real(micromath::F32Ext::sin(value)),
        FloatUnary::Cos => real(micromath::F32Ext::cos(value)),
        FloatUnary::Tan => real(tan(value)),
        FloatUnary::Exp => exp(value),
        FloatUnary::Log => real(log(value)),
        FloatUnary::Abs => f32::abs(value),
        FloatUnary::Floor => libm::floorf(value),
        FloatUnary::Fract => value - libm::floorf(value),
        FloatUnary::Ceil => libm::ceilf(value),
        FloatUnary::Round => round(value),
        FloatUnary::Sqrt => libm::sqrtf(value),
    }
}

/// Nearest, with ties away from zero. Adding 0.5 first can already
/// round a value just below one half up to one.
#[inline(always)]
pub fn round(value: f32) -> f32 {
    let whole = libm::truncf(value);
    if (value - whole).abs() >= 0.5 {
        whole + 1.0_f32.copysign(value)
    } else {
        whole
    }
}

pub fn float_binary(op: crate::FloatBinary, left: f32, right: f32) -> f32 {
    use crate::FloatBinary;
    real(match op {
        FloatBinary::Add => left + right,
        FloatBinary::Subtract => left - right,
        FloatBinary::Multiply => left * right,
        FloatBinary::Divide => left / right,
        FloatBinary::Remainder => float_remainder(left, right),
        FloatBinary::ValueOr => value_or(left, right),
        FloatBinary::Min => min_float(left, right),
        FloatBinary::Max => max_float(left, right),
        FloatBinary::Atan2 if left == 0.0 && right == 0.0 => f32::NAN,
        FloatBinary::Atan2 => libm::atan2f(left, right),
        FloatBinary::Power if left.is_nan() || right.is_nan() => f32::NAN,
        FloatBinary::Power => power(left, right),
    })
}

// Large math routines stay out of line, so firmware keeps them in flash
// rather than copying them into every caller in instruction RAM.
// f32 throughout: libm's `tanf` computes in double precision.
#[inline(never)]
fn tan(value: f32) -> f32 {
    micromath::F32Ext::tan(value)
}

/// Below this conservative cutoff exp rounds to zero even with subnormals.
/// Avoid expf's deliberate underflow operation on the entire zero tail.
pub const EXP_ZERO: f32 = -104.0;

#[inline(always)]
fn exp(value: f32) -> f32 {
    if value.is_nan() || value > 88.722_84 {
        return f32::NAN;
    }
    if value <= EXP_ZERO {
        return 0.0;
    }
    const INV_LN2: f32 = core::f32::consts::LOG2_E;
    const LN2_HI: f32 = 0.693_145_75;
    const LN2_LO: f32 = 1.428_606_8e-6;
    let kf = value * INV_LN2;
    let k = (kf + 0.5_f32.copysign(kf)) as i32;
    let kd = k as f32;
    let r = (value - kd * LN2_HI) - kd * LN2_LO;
    let p = 1.0
        + r * (1.0
            + r * (0.5
                + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0 + r * (1.0 / 720.0))))));
    if (-126..=127).contains(&k) {
        let scale = f32::from_bits(((k + 127) as u32) << 23);
        real(p * scale)
    } else {
        let k1 = k / 2;
        let k2 = k - k1;
        let s1 = f32::from_bits(((k1 + 127) as u32) << 23);
        let s2 = f32::from_bits(((k2 + 127) as u32) << 23);
        real((p * s1) * s2)
    }
}

#[inline(never)]
fn log(value: f32) -> f32 {
    libm::logf(value)
}

#[inline(never)]
fn power(base: f32, exponent: f32) -> f32 {
    libm::powf(base, exponent)
}

/// Cubic interpolation of a position clamped to 0..1.
#[inline(always)]
pub fn smoothstep(value: f32) -> f32 {
    let t = clamp_float(value, 0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline(always)]
pub fn gradient_color_scaled<S: Stop>(
    space: GradientSpace,
    stops: &[S],
    position: f32,
    scale: f32,
) -> Color {
    // Restrict the stop search and color conversion to the active lanes.
    // A missing weight still propagates through the multiplication.
    if scale <= 0.0 && !position.is_nan() {
        return Color::BLACK;
    }
    scale_color(
        sample_gradient_stops(space, stops, position),
        clamp_float(scale, 0.0, 1.0),
    )
}

/// Time of the mark at `index`, or NaN for a missing index.
pub fn mark_at(marks: &crate::values::MarkWindow<'_>, index: i32) -> f32 {
    marks.seconds(index as usize)
}

/// Character `char` of the label of the mark at `index`, or 0 past its end.
// Text is drawn by few programs: it stays in flash, out of instruction RAM.
#[inline(never)]
pub fn mark_label_char(marks: &crate::values::MarkWindow<'_>, index: i32, char: i32) -> i32 {
    marks.label_char(index, char)
}

/// How long the mark at `index` lasts in seconds, or NaN for a missing index.
pub fn mark_duration(marks: &crate::values::MarkWindow<'_>, index: i32) -> f32 {
    marks.duration_seconds(index as usize)
}

/// The last mark at or before `seconds`: its index and its time in seconds.
#[inline(never)]
pub fn previous_mark(
    marks: &crate::values::MarkWindow<'_>,
    seconds: f32,
    cursor: &core::cell::Cell<usize>,
) -> Option<(usize, f32)> {
    marks.previous(seconds, cursor)
}

#[inline(never)]
pub fn previous_mark_index(
    marks: &crate::values::MarkWindow<'_>,
    seconds: f32,
    cursor: &core::cell::Cell<usize>,
) -> i32 {
    previous_mark(marks, seconds, cursor).map_or(-1, |(index, _)| index as i32)
}

/// Array indices clamp to the first or last element of a nonempty array.
#[inline(always)]
pub fn clamp_array_index(index: i32, nonempty_length: usize) -> usize {
    (index.max(0) as usize).min(nonempty_length - 1)
}

/// Channel `channel` of `track` at `seconds`, or silence outside it.
pub fn track_at(track: &crate::values::TrackView<'_>, channel: i32, seconds: f32) -> f32 {
    track.at(channel, seconds)
}

/// How far character `code` moves the pen in `font`, in pixels.
// Text is drawn by few programs: it stays in flash, out of instruction RAM.
#[inline(never)]
pub fn glyph_advance(font: &crate::values::FontView<'_>, code: i32) -> f32 {
    font.advance(code)
}

/// Frame `frame` of `image` at `x` right of its left edge and `y` up from
/// its bottom.
// Pictures are drawn by few programs: they stay in flash, out of instruction RAM.
#[inline(never)]
pub fn image_color(image: &crate::values::ImageView<'_>, frame: i32, x: f32, y: f32) -> Color {
    image.color(frame, x, y)
}

/// Character `code`'s coverage in `font` at `x` right of its pen and `y` up
/// from the line's bottom.
// Text is drawn by few programs: it stays in flash, out of instruction RAM.
#[inline(never)]
pub fn glyph_coverage(font: &crate::values::FontView<'_>, code: i32, x: f32, y: f32) -> f32 {
    font.coverage(code, x, y)
}

// Four bounds per tile fit in one strip row.
pub const TILE: usize = 8;

#[inline(always)]
pub fn gap(low: f32, high: f32, x: f32) -> f32 {
    if x < low {
        low - x
    } else if x > high {
        x - high
    } else {
        0.0
    }
}
