//! Selected immutable resources are assigned disjoint offsets at first use.
//! A sizing pass only counts descriptors. Only the winning plan writes data.
use donder_ir::{Definitions, DrivenCurve, Driver, Observation, Resource, ResourceId, Space};
use donder_machine::{Encoder, Error, Mix, Pack, Read, Source};
use donder_values::{Color, Number};
use std::collections::BTreeMap;

pub(super) fn read(o: Observation) -> Option<Read> {
    Some(match o {
        Observation::CurveAt => Read::CurveAt,
        Observation::CurveIntegral => Read::CurveIntegral,
        Observation::CurveFirstCrossing => Read::CurveFirstCrossing,
        Observation::CurveLastCrossing => Read::CurveLastCrossing,
        Observation::GradientAt => Read::GradientAt,
        Observation::MarkCount => Read::MarkCount,
        Observation::MarkAt => Read::MarkAt,
        Observation::MarkDuration => Read::MarkDuration,
        Observation::MarkText => Read::MarkText,
        Observation::MarkLastIndex => Read::MarkLastIndex,
        Observation::Automation => Read::Automation,
        Observation::Integral => Read::Integral,
        Observation::TextAt => Read::TextAt,
        Observation::NumberText => Read::NumberText,
        Observation::Concat => Read::Concat,
        Observation::GlyphCoverage => Read::GlyphCoverage,
        Observation::CharIndex => Read::CharIndex,
        Observation::TextWidth => Read::TextWidth,
        Observation::FontHeight => Read::FontHeight,
        Observation::ImageColor => Read::ImageColor,
        Observation::ImageRate => Read::ImageRate,
        Observation::ImageWidth => Read::ImageWidth,
        Observation::ImageHeight => Read::ImageHeight,
        Observation::ImageFrames => Read::ImageFrames,
        Observation::AudioWave => Read::AudioWave,
        Observation::AudioLevel => Read::AudioLevel,
        Observation::AudioBand => Read::AudioBand,
        _ => return None,
    })
}

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
pub(super) enum Key {
    Resource(ResourceId),
    Audio,
}
#[derive(Default)]
pub(super) struct Assets {
    keys: Vec<Key>,
    sites: BTreeMap<Key, Source>,
    words: u32,
}
impl Assets {
    pub(super) fn locate(&mut self, defs: &Definitions, key: Key) -> Result<Source, Error> {
        if let Some(&source) = self.sites.get(&key) {
            return Ok(source);
        }
        let mut pack = Pack::default();
        key.write(defs, &mut pack)?;
        let words = pack.words();
        let source = Source::Data {
            offset: self.words,
            words,
        };
        self.words = self.words.checked_add(words).ok_or(Error::Extent)?;
        self.keys.push(key);
        self.sites.insert(key, source);
        Ok(source)
    }
    pub(super) fn encode(self, defs: &Definitions, encoder: &mut Encoder) -> Result<(), Error> {
        let mut pack = Pack::encoding(encoder);
        for key in self.keys {
            key.write(defs, &mut pack)?;
        }
        if pack.words() != self.words {
            return Err(Error::Extent);
        }
        Ok(())
    }
}
fn raw(v: Number) -> f32 {
    v.get().expect("validated resource")
}
fn stop(p: &[(Number, Color)], i: usize, space: Space) -> (f32, [f32; 3]) {
    let (x, c) = p[i];
    let value = match space {
        Space::LinearRgb => c.0.map(raw),
        Space::Oklab => c.to_lms(),
        Space::Hsv => {
            let [h, s, v] = c.components().map(raw);
            if s != 0. {
                [h, s, v]
            } else {
                let nearest = p
                    .iter()
                    .filter_map(|(u, color)| {
                        let [h, s, _] = color.components().map(raw);
                        (s > 0.).then(|| ((raw(*u) - raw(x)).abs(), h, s))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                nearest.map_or([h, s, v], |(_, h, s)| [h, if v == 0. { s } else { 0. }, v])
            }
        }
    };
    (raw(x), value)
}
impl Key {
    fn write(self, defs: &Definitions, pack: &mut Pack<'_>) -> Result<(), Error> {
        let Self::Resource(id) = self else {
            use donder_ir::Analysis as I;
            use donder_machine::Analysis as M;
            pack.count(defs.audio().count())?;
            for a in defs.audio() {
                let spec = match a.analysis {
                    I::Wave => M::Wave,
                    I::Level {
                        low,
                        high,
                        attack,
                        decay,
                    } => M::Level(raw(low), raw(high), raw(attack), raw(decay)),
                    I::Bands {
                        count,
                        attack,
                        decay,
                    } => M::Bands(count, raw(attack), raw(decay)),
                };
                pack.audio(spec, a.rate.get(), &a.samples)?;
            }
            return Ok(());
        };
        match defs.asset(id).unwrap() {
            Resource::Audio(_)
            | Resource::LiveMarks
            | Resource::DrivenCurve(DrivenCurve::Axis(_))
            | Resource::Automation(Driver::Axis(_)) => Err(Error::DataFlow),
            Resource::Image(i) => pack.image(i.width, i.height, raw(i.rate), &i.frames),
            Resource::Font(f) => {
                pack.count(f.height.into())?;
                pack.count(f.glyphs.len())?;
                for (&c, g) in &f.glyphs {
                    pack.glyph(c, raw(g.advance), g.left, g.width, &g.coverage)?
                }
                Ok(())
            }
            Resource::Curve(p) => pack.curve(p),
            Resource::DrivenCurve(DrivenCurve::Timeline {
                start,
                duration,
                points,
            }) => pack.timeline_curve(*start, *duration, points),
            Resource::DrivenCurve(DrivenCurve::Played {
                pitch_class,
                low,
                high,
            }) => pack.played_curve(*pitch_class, raw(*low), raw(*high)),
            Resource::Gradient(space, p) => pack.gradient(
                match space {
                    Space::LinearRgb => Mix::LinearRgb,
                    Space::Hsv => Mix::Hsv,
                    Space::Oklab => Mix::Oklab,
                },
                p.len(),
                (0..p.len()).map(|i| stop(p, i, *space)),
            ),
            Resource::Marks(m) => pack.marks(
                m.iter()
                    .map(|mark| (mark.time, mark.duration, mark.text.as_str())),
            ),
            Resource::Automation(Driver::Local(p)) => pack.local(p),
            Resource::Automation(Driver::Fixed(v)) => pack.fixed(raw(*v)),
            Resource::Automation(Driver::Timeline(w)) => {
                pack.timeline(w.len())?;
                for window in w {
                    pack.window(
                        window.start,
                        window.duration,
                        raw(window.low),
                        raw(window.high),
                    )?;
                    pack.curve(&window.points)?;
                }
                Ok(())
            }
        }
    }
}
