//! One portable implementation of immutable and live resource observations.
use donder_machine::{Analysis, CurveData, Data, Origin, Query, Read, Sense, Source, Stack};
use donder_values::{Color, Kind, Number, Scalar, TEXT_LIMIT, Tick};

fn integer(stack: &mut Stack<'_>) -> i32 {
    let Scalar::Int(n) = stack.pop(Kind::Int) else {
        unreachable!()
    };
    n
}
fn number(stack: &mut Stack<'_>) -> f32 {
    let Scalar::Float(n) = stack.pop(Kind::Float) else {
        unreachable!()
    };
    n.get().unwrap_or(f32::NAN)
}
fn float(x: f32) -> Scalar {
    Scalar::Float(Number::new(x))
}
fn line(text: &[u32]) -> &[u32] {
    &text[1..][..text[0] as usize]
}
fn blend(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

// Locate adjacent control points. Hold endpoints exactly, including
// avoiding any round trip through the opposite endpoint for curve knots.
fn locate(n: usize, pos: impl Fn(usize) -> f32, x: f32) -> (usize, usize, f32) {
    let (mut a, mut b) = (0, n);
    while a < b {
        let m = a + (b - a) / 2;
        if pos(m) <= x { a = m + 1 } else { b = m }
    }
    if a == 0 {
        return (0, 0, 0.);
    }
    if a == n || pos(a - 1) == x {
        return (a - 1, a - 1, 0.);
    }
    (a - 1, a, (x - pos(a - 1)) / (pos(a) - pos(a - 1)))
}
// A live binding behaves like the static one-point curve [(0,value)].
// Sample it directly without packing words or allocating during playback.
trait Points: Copy {
    fn points(self) -> usize;
    fn point(self, i: usize) -> (f32, f32);
}
impl Points for Data<'_> {
    fn points(self) -> usize {
        self.points()
    }
    fn point(self, i: usize) -> (f32, f32) {
        self.point(i)
    }
}
#[derive(Clone, Copy)]
struct Flat(f32);
impl Points for Flat {
    fn points(self) -> usize {
        1
    }
    fn point(self, _: usize) -> (f32, f32) {
        (0., self.0)
    }
}
fn curve(p: impl Points, x: f32) -> f32 {
    let n = p.points();
    if n == 0 || x.is_nan() {
        return f32::NAN;
    }
    let (a, b, t) = locate(n, |i| p.point(i).0, x);
    blend(p.point(a).1, p.point(b).1, t)
}
fn integral(p: impl Points, a: f32, b: f32) -> f32 {
    let (mut x, end, sign) = if a > b { (b, a, -1.) } else { (a, b, 1.) };
    let start = x;
    let mut y = curve(p, start);
    let mut sum = 0.;
    for i in 0..p.points() {
        let u = p.point(i).0;
        if u <= start {
            continue;
        }
        if u > end {
            break;
        }
        let v = p.point(i).1;
        sum += (u - x) * (y * 0.5 + v * 0.5);
        // At a step the incoming segment ends at the first value.
        // A zero-width segment still changes the next segment's start.
        if u == end {
            return sign * sum;
        }
        x = u;
        y = v;
    }
    sign * (sum + (end - x) * (y * 0.5 + curve(p, end) * 0.5))
}
fn crossing(p: impl Points, y: f32, before: Option<f32>, offset: f32) -> f32 {
    let limit = before.map_or(1., |t| offset + t);
    if limit.is_nan() || limit < 0. || y.is_nan() {
        return f32::NAN;
    }
    let mut result = f32::NAN;
    if (before.is_some() || offset <= 0.) && curve(p, 0.) == y {
        result = 0.0 - offset;
        if before.is_none() {
            return result;
        }
    }
    for i in 1..p.points() {
        let (a, u) = p.point(i - 1);
        let (b, v) = p.point(i);
        if (u < y && y <= v) || (u > y && y >= v) {
            let x = if a == b || y == v {
                b
            } else {
                blend(a, b, (y - u) / (v - u))
            };
            if x > limit {
                break;
            }
            if before.is_none() && x < offset {
                continue;
            }
            result = x - offset;
            if before.is_none() {
                break;
            }
        }
    }
    result
}
fn curve_read(q: Query, data: Data<'_>, time: Tick, state: &[u32], stack: &mut Stack<'_>) -> f32 {
    let before = (q.operation == Read::CurveLastCrossing).then(|| number(stack));
    let x = number(stack);
    if let Source::Axis(slot) = q.source {
        return observe(
            q.operation,
            Flat(f32::from_bits(state[slot as usize])),
            0.,
            x,
            before,
        );
    }
    let (points, offset) = match data.curve() {
        CurveData::Static(points) => (points, 0.),
        CurveData::Timeline(start, duration, points) => {
            (points, time.seconds_since(start) / duration.seconds())
        }
        CurveData::Played {
            pitch_class,
            low,
            high,
        } => {
            let parameter = match q.origin {
                Origin::Timed(..) => 0.,
                Origin::Played(slot) => {
                    crate::live::voice_parameter(&state[slot as usize..], pitch_class)
                }
            };
            return observe(
                q.operation,
                Flat(blend(low, high, parameter)),
                0.,
                x,
                before,
            );
        }
    };
    observe(q.operation, points, offset, x, before)
}
fn observe(op: Read, points: impl Points, offset: f32, x: f32, before: Option<f32>) -> f32 {
    match op {
        Read::CurveAt => curve(points, offset + x),
        Read::CurveIntegral => integral(points, offset, offset + x),
        Read::CurveFirstCrossing | Read::CurveLastCrossing => crossing(points, x, before, offset),
        _ => unreachable!("curve query"),
    }
}
fn gradient(data: Data<'_>, x: f32) -> Color {
    let (mode, n) = data.stops();
    if n == 0 {
        return Color::BLACK;
    }
    if x.is_nan() {
        return Color([Number::MISSING; 3]);
    }
    let (i, j, t) = locate(n, |i| data.stop(i).0, x);
    let a = data.stop(i).1;
    let b = data.stop(j).1;
    let triple = core::array::from_fn(|k| {
        let a = a[k];
        let mut b = b[k];
        if k == 0 && mode == donder_machine::Mix::Hsv {
            if b - a > 0.5 {
                b -= 1.
            }
            if a - b > 0.5 {
                b += 1.
            }
        }
        blend(a, b, t)
    });
    match mode {
        donder_machine::Mix::LinearRgb => Color(triple.map(Number::new)),
        donder_machine::Mix::Hsv => {
            let [h, s, v] = triple.map(Number::new);
            Color::hsv(h, s, v)
        }
        donder_machine::Mix::Oklab => Color::from_lms(triple),
    }
}
fn driver(data: Data<'_>, origin: Tick, now: Tick, duration: Tick, area: bool) -> f32 {
    let age = Tick(now.0.saturating_sub(origin.0));
    use donder_machine::DriverData;
    match data.driver() {
        DriverData::Fixed(v) => v * if area { age.seconds() } else { 1. },
        DriverData::Local(p) => {
            let x = age.0 as f32 / duration.0 as f32;
            if area {
                integral(p, 0., x) * duration.seconds()
            } else {
                curve(p, x)
            }
        }
        DriverData::Timeline => {
            let mut cursor = origin;
            let mut total = 0.;
            let mut held = 0.;
            for (i, (start, len, low, high, p)) in data.windows().enumerate() {
                let end = Tick(start.0 + len.0);
                let pos =
                    |tick: Tick| tick.0.saturating_sub(start.0).min(len.0) as f32 / len.0 as f32;
                if i == 0 {
                    held = blend(low, high, curve(p, 0.))
                }
                if !area {
                    if now < start {
                        return held;
                    }
                    held = blend(low, high, curve(p, pos(now)));
                    continue;
                }
                if cursor < start {
                    let until = now.min(start);
                    total += Tick(until.0.saturating_sub(cursor.0)).seconds() * held;
                    cursor = until;
                    if cursor == now {
                        return total;
                    }
                }
                if cursor < end {
                    let until = now.min(end);
                    total += Tick(until.0.saturating_sub(cursor.0)).seconds() * low
                        + (high - low) * len.seconds() * integral(p, pos(cursor), pos(until));
                    cursor = until;
                    if cursor == now {
                        return total;
                    }
                }
                held = blend(low, high, curve(p, 1.));
            }
            if area {
                total + Tick(now.0.saturating_sub(cursor.0)).seconds() * held
            } else {
                held
            }
        }
    }
}
fn audio(data: Data<'_>, wanted: Analysis, band: i32, t: f32) -> f32 {
    let Some(a) = data.audio(wanted) else {
        return 0.;
    };
    let x = t * a.rate as f32;
    let j = band as usize;
    if j >= a.channels || !(0.0..a.frames as f32).contains(&x) {
        return 0.;
    }
    let i = x as usize;
    blend(
        a.get(i, j),
        a.get((i + 1).min(a.frames - 1), j),
        x - i as f32,
    )
}
fn bilinear(x: f32, y: f32, w: usize, h: usize, get: impl Fn(usize) -> u8) -> f32 {
    if !(-0.5..w as f32 + 0.5).contains(&x) || !(-0.5..h as f32 + 0.5).contains(&y) {
        return 0.;
    }
    let (x, y) = (x - 0.5, y - 0.5);
    let floor = |x: f32| if x < 0. { -1 } else { x as i32 };
    let (i, j) = (floor(x), floor(y));
    let pixel = |a: i32, b: i32| {
        if a as usize >= w || b as usize >= h {
            0.
        } else {
            f32::from(get(b as usize * w + a as usize)) / 255.
        }
    };
    let row = |k| pixel(i, k) * (1. - (x - i as f32)) + pixel(i + 1, k) * (x - i as f32);
    row(j) * (1. - (y - j as f32)) + row(j + 1) * (y - j as f32)
}
fn text(data: Data<'_>, s: &[u32], x: f32, y: f32, op: Read) -> Scalar {
    let h = data.font_height();
    let mut pen = 0.;
    let mut ink = 0.0f32;
    for (i, &c) in s.iter().enumerate() {
        if let Some((advance, left, width, coverage)) = data.glyph(c) {
            if op == Read::GlyphCoverage {
                ink = ink.max(bilinear(x - pen - left as f32, y, width, h, |k| {
                    coverage[k]
                }));
            }
            pen += advance;
            if op == Read::CharIndex && x < pen {
                return Scalar::Int(if x < 0. { -1 } else { i as i32 });
            }
        }
    }
    match op {
        Read::TextWidth => float(pen),
        Read::CharIndex => Scalar::Int(if x < 0. { -1 } else { s.len() as i32 }),
        _ => float(ink),
    }
}

fn marks(p: Data<'_>, op: Read, origin: Tick, stack: &mut Stack<'_>) {
    match op {
        Read::MarkCount => stack.push(Scalar::Int(p.mark_count() as i32)),
        Read::MarkLastIndex => {
            let t = number(stack);
            stack.push(Scalar::Int(p.mark_last_index(origin, t)));
        }
        Read::MarkAt => {
            let mark = p.mark_at(integer(stack) as usize);
            stack.push(float(
                mark.map_or(f32::NAN, |time| time.seconds_since(origin)),
            ));
        }
        Read::MarkDuration => {
            let mark = p.mark_details(integer(stack) as usize);
            stack.push(float(mark.map_or(f32::NAN, |(length, _)| length.seconds())));
        }
        Read::MarkText => {
            let mark = p.mark_details(integer(stack) as usize);
            stack.put_line(mark.into_iter().flat_map(|(_, label)| label));
        }
        _ => unreachable!("mark query"),
    }
}
pub(super) fn inspect(q: Query, data: Data<'_>, time: Tick, state: &[u32], stack: &mut Stack<'_>) {
    use Read::*;
    let (origin, duration) = match q.origin {
        Origin::Timed(t, d) => (t, d),
        Origin::Played(slot) => {
            let v = &state[slot as usize..];
            let age = crate::live::age(v, time).unwrap_or_default();
            (Tick(time.0 - age.0), Tick(v[1]))
        }
    };
    let op = q.operation;
    let value = match op {
        CurveAt | CurveIntegral | CurveFirstCrossing | CurveLastCrossing => {
            float(curve_read(q, data, time, state, stack))
        }
        GradientAt => Scalar::Color(gradient(data, number(stack))),
        Automation | Integral => {
            if let Source::Track(axis, slot) = q.source {
                float(crate::live::integral(state, axis, slot, origin, time))
            } else if let Source::Axis(slot) = q.source {
                let a = &state[slot as usize..];
                let v = f32::from_bits(a[0]);
                float(v)
            } else {
                float(driver(data, origin, time, duration, op == Integral))
            }
        }
        MarkCount | MarkAt | MarkLastIndex | MarkDuration | MarkText => {
            if let Source::LiveMarks(slot) = q.source {
                let sense = match op {
                    MarkCount => Sense::Count,
                    MarkAt => Sense::At,
                    MarkLastIndex => Sense::Last,
                    MarkText => {
                        integer(stack);
                        stack.put_line(core::iter::empty());
                        return;
                    }
                    _ => {
                        let n = integer(stack) as u32;
                        stack.push(if n < state[slot as usize] {
                            float(0.)
                        } else {
                            Scalar::Float(Number::MISSING)
                        });
                        return;
                    }
                };
                crate::live::read(state, slot, sense, time, origin, stack);
            } else {
                marks(data, op, origin, stack)
            }
            return;
        }
        TextAt => {
            let i = integer(stack).max(0) as usize;
            let text = stack.take_line();
            let s = line(&text);
            Scalar::Int(s.get(i).or_else(|| s.last()).copied().unwrap_or(0) as i32)
        }
        Concat => {
            let b = stack.take_line();
            let a = stack.take_line();
            stack.put_line(line(&a).iter().chain(line(&b)).copied());
            return;
        }
        NumberText => {
            let digits = integer(stack).max(0) as usize;
            let n = number(stack) as i32;
            let mut value = n.unsigned_abs();
            let mut buf = [u32::from(b'0'); TEXT_LIMIT];
            let mut pos = buf.len();
            loop {
                pos -= 1;
                buf[pos] += value % 10;
                value /= 10;
                if value == 0 {
                    break;
                }
            }
            pos = pos.min(TEXT_LIMIT.saturating_sub(digits));
            if n < 0 {
                pos = pos.saturating_sub(1);
                buf[pos] = u32::from(b'-')
            }
            stack.put_line(buf[pos..].iter().copied());
            return;
        }
        FontHeight => float(data.font_height() as f32),
        TextWidth | CharIndex | GlyphCoverage => {
            let y = if op == GlyphCoverage {
                number(stack)
            } else {
                0.
            };
            let x = if op == TextWidth { 0. } else { number(stack) };
            text(data, line(&stack.take_line()), x, y, op)
        }
        ImageWidth => float(data.image().width as f32),
        ImageHeight => float(data.image().height as f32),
        ImageFrames => Scalar::Int(data.image().frames),
        ImageRate => float(data.image().rate),
        ImageColor => {
            let y = number(stack);
            let x = number(stack);
            let frame = integer(stack);
            let image = data.image();
            if image.frames == 0 {
                Scalar::Color(Color::BLACK)
            } else {
                let offset = frame.rem_euclid(image.frames) as usize * image.width * image.height;
                Scalar::Color(Color(core::array::from_fn(|channel| {
                    Number::new(bilinear(x, y, image.width, image.height, |j| {
                        image.rgb[offset + j][channel]
                    }))
                })))
            }
        }
        AudioWave | AudioBand | AudioLevel => {
            let (key, band, t) = if op == AudioWave {
                (Analysis::Wave, 0, number(stack))
            } else {
                let decay = number(stack);
                let attack = number(stack);
                if op == AudioBand {
                    let t = number(stack);
                    let count = u8::try_from(integer(stack)).unwrap_or(0);
                    (Analysis::Bands(count, attack, decay), integer(stack), t)
                } else {
                    let high = number(stack);
                    let low = number(stack);
                    (Analysis::Level(low, high, attack, decay), 0, number(stack))
                }
            };
            float(audio(data, key, band, t + origin.seconds()))
        }
    };
    stack.push(value);
}

#[cfg(test)]
mod tests;
