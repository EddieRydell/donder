use super::{Error, FEATURE_RATE, File, Song};
use donder_model::data::{Duration, InlineCurve, Normalization};

type Point = (f32, f32);

fn lerp(a: Point, b: Point, x: f32) -> f32 {
    a.1 + (b.1 - a.1) * ((x - a.0) / (b.0 - a.0))
}
fn response(points: &[Point], x: f32) -> f32 {
    match points.partition_point(|&(p, _)| p <= x) {
        0 => points[0].1,
        i if i == points.len() => points[i - 1].1,
        i => lerp(points[i - 1], points[i], x),
    }
}

/// Bound vertical interpolation error at every original sample. Use an
/// explicit worklist so a long transient sequence never recurses on the stack.
fn simplify(points: Vec<Point>) -> Vec<Point> {
    let end = points.len() - 1;
    let mut ranges = vec![(0, end)];
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[end] = true;
    while let Some((a, b)) = ranges.pop() {
        let mut tolerance = 1. / 255.;
        let mut split = None;
        for i in a + 1..b {
            let (x, y) = points[i];
            let error = (lerp(points[a], points[b], x) - y).abs();
            if error > tolerance {
                split = Some(i);
                tolerance = error
            }
        }
        if let Some(i) = split {
            keep[i] = true;
            ranges.extend([(a, i), (i, b)]);
        }
    }
    points
        .into_iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(p))
        .collect()
}

pub(super) fn compute(
    recording: Option<(&mut File, &Song)>,
    curve: &InlineCurve,
    start: Duration,
    duration: Duration,
) -> Result<Vec<Point>, Error> {
    let InlineCurve::AudioCurve {
        low,
        high,
        attack,
        release,
        normalization,
        gain,
        floor,
        invert,
        offset,
        response: curve,
    } = curve
    else {
        return Err(Error::Settings("expected an audio curve"));
    };
    let unit = 0.0..=1.;
    if duration.0 == 0
        || *low < 0.
        || *high > 24_000.
        || !gain.is_finite()
        || *gain < 0.
        || !(0.0..1.).contains(floor)
        || !offset.is_finite()
        || curve.points.is_empty()
        || !curve
            .points
            .iter()
            .all(|(x, y)| unit.contains(x) && unit.contains(y))
        || !curve.points.windows(2).all(|w| w[0].0 <= w[1].0)
    {
        return Err(Error::Settings("audio curve"));
    }
    let seconds = |t: Duration| t.0 as f64 * 1e-9;
    let data = if let Some((file, song)) = recording {
        file.envelope(
            song,
            [
                *low,
                *high,
                seconds(*attack) as f32,
                seconds(*release) as f32,
            ],
        )?
    } else {
        std::sync::Arc::from([])
    };
    let first = (seconds(start) - *offset as f64) * FEATURE_RATE as f64;
    let span = seconds(duration) * FEATURE_RATE as f64;
    let last = first + span;
    let at = |pos: f64| {
        if pos < 0. || pos >= data.len() as f64 {
            return 0.;
        }
        let i = pos as usize;
        let a = data[i];
        let b = data.get(i + 1).copied().unwrap_or(a);
        a + (b - a) * pos.fract() as f32
    };
    let mut points = vec![(0., at(first))];
    // Retain exact boundary samples and every in-song sample. Only one
    // extra point on either side of the recording is needed for silence.
    let from = (first.floor() as isize).max(-1);
    let to = (last.ceil() as isize).min(data.len() as isize);
    for i in from..=to {
        let x = ((i as f64 - first) / span) as f32;
        if x > points.last().unwrap().0 && x < 1. {
            points.push((x, at(i as f64)));
        }
    }
    points.push((1., at(last)));
    let peak = match normalization {
        Normalization::Song => data.iter().copied().fold(0., f32::max),
        Normalization::Clip => points.iter().map(|p| p.1).fold(0., f32::max),
        Normalization::None => 1.,
    };
    for (_, v) in &mut points {
        let level = if peak > 0. { *v / peak } else { 0. };
        let x = ((level - floor) / (1. - floor) * gain).clamp(0., 1.);
        *v = response(&curve.points, x);
        if *invert {
            *v = 1. - *v
        }
    }
    Ok(simplify(points))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_response_positions_apply_the_last_setting() {
        let p = [(0., 0.), (0.5, 0.), (0.5, 1.), (1., 1.)];
        assert_eq!(response(&p, 0.25), 0.);
        assert_eq!(response(&p, 0.5), 1.);
        assert_eq!(response(&p, 0.75), 1.);
    }
    #[test]
    fn vertical_error_stays_below_one_step() {
        let input = (0..=1000)
            .map(|i| {
                let x = i as f32 / 1000.;
                (x, 0.5 * (1. + (x * 25.).sin()))
            })
            .collect::<Vec<_>>();
        let reduced = simplify(input.clone());
        assert!(reduced.len() < 200);
        for (x, y) in input {
            assert!((response(&reduced, x) - y).abs() <= 1. / 255.)
        }
    }
}
