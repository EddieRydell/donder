//! A sequence-local source. Only the resulting ordinary curve reaches playback.
use crate::{CurveValue, Derivation, Derived, DonderProject, Number, ParamValue, SequenceAudio};
use donder_language::{
    sampling::sample_curve, time::MICROS_PER_SECOND, time::SampleDuration, time::SampleTime,
    values::Curve, values::CurvePoint,
};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum AutomationCurve {
    Manual(Curve),
    Audio(Box<AudioCurve>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Normalization {
    Song,
    Clip,
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioCurve {
    pub low: f32,
    pub high: f32,
    pub attack: Duration,
    pub release: Duration,
    pub normalization: Normalization,
    pub gain: f32,
    pub floor: f32,
    pub invert: bool,
    /// Positive seconds delay the response.
    pub offset: f32,
    pub response: Curve,
}

#[derive(Debug, PartialEq)]
pub struct BandLevels {
    pub rate: u32,
    pub values: Vec<f64>,
}

impl ParamValue {
    pub(crate) fn audio_curves(&self, visit: &mut impl FnMut(&AudioCurve)) {
        match self {
            Self::Curve(CurveValue::Audio(settings)) => visit(settings),
            Self::Array(items) => items.iter().for_each(|item| item.audio_curves(visit)),
            Self::Enum { fields, .. } => fields.values().for_each(|item| item.audio_curves(visit)),
            _ => {}
        }
    }
}
impl AudioCurve {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(self.low >= 0. && self.high > self.low && self.high <= 24000.) {
            return Err("The frequency range must increase between 0 and 24000 Hz.");
        }
        if !(0.0..1.0).contains(&self.floor)
            || !self.gain.is_finite()
            || self.gain < 0.
            || !self.offset.is_finite()
        {
            return Err("Check gain, floor and offset. Floor must be below 100%.");
        }
        if self.response.points.is_empty()
            || self.response.validate().is_err()
            || !crate::sequence::curve_is_normalized(&self.response)
        {
            return Err("The response needs a valid curve within 0 to 1.");
        }
        Ok(())
    }
    pub fn derivation(&self, audio: &SequenceAudio) -> Option<Derivation> {
        let SequenceAudio::Asset(file) = audio else {
            return None;
        };
        Some(Derivation::Band {
            file: file.clone(),
            low: Number(self.low),
            high: Number(self.high),
        })
    }
    pub fn resolve(
        &self,
        project: &DonderProject,
        audio: &SequenceAudio,
        start: SampleTime,
        duration: SampleDuration,
    ) -> Option<Curve> {
        let Derived::Band(levels) = project.derived(&self.derivation(audio)?)? else {
            return None;
        };
        Some(self.envelope(levels, start, duration))
    }
    pub(crate) fn playback(
        &self,
        project: &DonderProject,
        audio: &SequenceAudio,
        start: SampleTime,
        duration: SampleDuration,
    ) -> Curve {
        self.resolve(project, audio, start, duration)
            .unwrap_or_else(|| Curve {
                points: vec![CurvePoint {
                    position: 0.,
                    value: 0.,
                }],
            })
    }
    /// Smooth in song time, then cut an exact window, interpolating both edges.
    pub fn envelope(
        &self,
        band: &BandLevels,
        start: SampleTime,
        duration: SampleDuration,
    ) -> Curve {
        // Preview, bake and playback all use the same microsecond clock.
        let start = f64::from(start.as_ticks()) / f64::from(MICROS_PER_SECOND);
        let duration = f64::from(duration.as_ticks()) / f64::from(MICROS_PER_SECOND);
        let rate = f64::from(band.rate);
        let coeff = |t: Duration| {
            if t.is_zero() {
                0.
            } else {
                (-1. / (rate * t.as_secs_f64())).exp()
            }
        };
        let (up, down) = (coeff(self.attack), coeff(self.release));
        let mut held = 0.;
        let samples: Vec<_> = band
            .values
            .iter()
            .map(|&v| {
                held = v + (held - v) * if v > held { up } else { down };
                held
            })
            .collect();
        let from = (start - f64::from(self.offset)) * rate;
        let to = from + duration * rate;
        let at = |t: f64| {
            if t < 0. || t >= samples.len() as f64 {
                return 0.;
            }
            let i = t as usize;
            let a = samples[i];
            a + (samples.get(i + 1).copied().unwrap_or(0.) - a) * t.fract()
        };
        let mut points = vec![(0., at(from))];
        if to > from {
            for j in ((from.floor() + 1.).max(0.) as usize)
                ..(to.ceil().min(samples.len() as f64 + 1.) as usize)
            {
                points.push((((j as f64 - from) / (to - from)) as f32, at(j as f64)));
            }
        }
        points.push((1., at(to)));
        let peak = match self.normalization {
            Normalization::None => 1.,
            Normalization::Song => samples.into_iter().fold(0., f64::max),
            Normalization::Clip => points.iter().map(|p| p.1).fold(0., f64::max),
        };
        let mut points: Vec<_> = points
            .into_iter()
            .map(|(position, level)| {
                let x = if peak > 0. { (level / peak) as f32 } else { 0. };
                let x = ((x - self.floor).max(0.) / (1. - self.floor) * self.gain).min(1.);
                let y = sample_curve(&self.response, x);
                CurvePoint {
                    position,
                    value: if self.invert { 1. - y } else { y },
                }
            })
            .collect();
        // Linear interpolation error is maximal at an original sample. Split at
        // that sample until no segment deviates by more than one output level.
        let mut keep = vec![false; points.len()];
        let last = points.len() - 1;
        keep[0] = true;
        keep[last] = true;
        let mut work = vec![(0, last)];
        while let Some((l, r)) = work.pop() {
            let (a, b) = (&points[l], &points[r]);
            let mut err = 1. / 255.;
            let mut split = None;
            for (i, p) in points.iter().enumerate().take(r).skip(l + 1) {
                let t = (p.position - a.position) / (b.position - a.position);
                let delta = (p.value - (a.value + (b.value - a.value) * t)).abs();
                if delta > err {
                    err = delta;
                    split = Some(i);
                }
            }
            if let Some(i) = split {
                keep[i] = true;
                work.extend([(l, i), (i, r)]);
            }
        }
        let mut flags = keep.into_iter();
        points.retain(|_| flags.next() == Some(true));
        Curve { points }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source() -> AudioCurve {
        AudioCurve {
            low: 30.,
            high: 120.,
            attack: Duration::ZERO,
            release: Duration::ZERO,
            normalization: Normalization::Song,
            gain: 1.,
            floor: 0.,
            invert: false,
            offset: 0.,
            response: Curve {
                points: vec![
                    CurvePoint {
                        position: 0.,
                        value: 0.,
                    },
                    CurvePoint {
                        position: 1.,
                        value: 1.,
                    },
                ],
            },
        }
    }
    #[test]
    fn cuts_preserve_song_levels_and_renormalize_local_peaks() {
        let band = BandLevels {
            rate: 50,
            values: vec![0., 1., 0., 0.25, 0., 0.],
        };
        let mut settings = source();
        let whole = settings.envelope(
            &band,
            SampleTime::from_ticks(0),
            SampleDuration::from_ticks(80000),
        );
        let right = settings.envelope(
            &band,
            SampleTime::from_ticks(40000),
            SampleDuration::from_ticks(40000),
        );
        assert_eq!(sample_curve(&whole, 0.75), sample_curve(&right, 0.5));
        assert_eq!(sample_curve(&right, 0.5), 0.25);
        settings.normalization = Normalization::Clip;
        assert_eq!(
            sample_curve(
                &settings.envelope(
                    &band,
                    SampleTime::from_ticks(40000),
                    SampleDuration::from_ticks(40000)
                ),
                0.5
            ),
            1.
        );
        assert_eq!(
            sample_curve(
                &settings.envelope(
                    &band,
                    SampleTime::from_ticks(100000),
                    SampleDuration::from_ticks(100000)
                ),
                0.5
            ),
            0.
        );
    }
    #[test]
    fn filter_history_precedes_window_and_mapping() {
        let band = BandLevels {
            rate: 50,
            values: vec![0., 1., 0., 0.],
        };
        let mut settings = source();
        settings.normalization = Normalization::None;
        settings.attack = Duration::from_millis(20);
        settings.release = settings.attack;
        let peak = sample_curve(
            &settings.envelope(
                &band,
                SampleTime::from_ticks(20000),
                SampleDuration::from_ticks(20000),
            ),
            0.,
        );
        assert!((peak - 0.63212).abs() < 0.0001);
        assert!(
            (sample_curve(
                &settings.envelope(
                    &band,
                    SampleTime::from_ticks(40000),
                    SampleDuration::from_ticks(20000)
                ),
                0.
            ) - 0.23254)
                .abs()
                < 0.0001
        );
        settings.invert = true;
        settings.offset = 0.02;
        settings.floor = 0.5;
        settings.gain = 2.;
        let mapped = sample_curve(
            &settings.envelope(
                &band,
                SampleTime::from_ticks(40000),
                SampleDuration::from_ticks(20000),
            ),
            0.,
        );
        assert!((mapped - (1. - (peak - 0.5) * 4.)).abs() < 0.0001);
        settings.floor = 1.;
        assert!(settings.validate().is_err());
    }
}
