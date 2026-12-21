//! Prepared immutable observations. Curve ordinates are in the bound
//! parameter's units. Media rows start at the lower left.
use crate::{Control, ResourceKind};
use donder_values::{Color, Number, TEXT_LIMIT, Tick};
#[derive(Clone, Debug)]
pub enum Resource {
    LiveMarks,
    Marks(Vec<Mark>),
    Curve(Vec<(Number, Number)>),
    DrivenCurve(DrivenCurve),
    Gradient(Space, Vec<(Number, Color)>),
    Font(Font),
    Image(Image),
    Audio(Audio),
    Automation(Driver),
}
#[derive(Clone, Debug)]
pub struct Mark {
    pub time: Tick,
    pub duration: Tick,
    pub text: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Space {
    LinearRgb,
    Hsv,
    Oklab,
}
/// External bindings replace the supplied curve. Timeline queries are
/// relative to the current position within the complete binding span.
/// Live values describe a constant curve in the current voice.
#[derive(Clone, Debug)]
pub enum DrivenCurve {
    Timeline {
        start: Tick,
        duration: Tick,
        points: Vec<(Number, Number)>,
    },
    Axis(Control),
    Played {
        pitch_class: bool,
        low: Number,
        high: Number,
    },
}
#[derive(Clone, Debug)]
pub enum Driver {
    Fixed(Number),
    Axis(Control),
    Local(Vec<(Number, Number)>),
    Timeline(Vec<Window>),
}
#[derive(Clone, Debug)]
pub struct Window {
    pub start: Tick,
    pub duration: Tick,
    pub low: Number,
    pub high: Number,
    pub points: Vec<(Number, Number)>,
}
#[derive(Clone, Debug)]
pub struct Image {
    pub width: u16,
    pub height: u16,
    pub rate: Number,
    pub frames: Vec<Vec<[u8; 3]>>,
}
#[derive(Clone, Debug, Default)]
pub struct Font {
    pub height: u16,
    pub glyphs: std::collections::BTreeMap<char, Glyph>,
}
#[derive(Clone, Debug)]
pub struct Glyph {
    pub advance: Number,
    pub left: i32,
    pub width: u16,
    pub coverage: Vec<u8>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Analysis {
    Wave,
    Level {
        low: Number,
        high: Number,
        attack: Number,
        decay: Number,
    },
    Bands {
        count: u8,
        attack: Number,
        decay: Number,
    },
}
#[derive(Clone, Debug)]
pub struct Audio {
    pub analysis: Analysis,
    pub rate: core::num::NonZeroU32,
    pub samples: Vec<Number>,
}

impl Resource {
    pub fn kind(&self) -> ResourceKind {
        match self {
            Self::LiveMarks | Self::Marks(_) => ResourceKind::Marks,
            Self::Curve(_) | Self::DrivenCurve(_) => ResourceKind::Curve,
            Self::Gradient(..) => ResourceKind::Gradient,
            Self::Font(_) => ResourceKind::Font,
            Self::Image(_) => ResourceKind::Image,
            Self::Audio(_) => ResourceKind::Audio,
            Self::Automation(_) => ResourceKind::Automation,
        }
    }
    pub(crate) fn empty(kind: ResourceKind) -> Self {
        match kind {
            ResourceKind::Marks => Self::LiveMarks,
            ResourceKind::Curve => Self::Curve(vec![]),
            ResourceKind::Gradient => Self::Gradient(Space::LinearRgb, vec![]),
            ResourceKind::Font => Self::Font(Font::default()),
            ResourceKind::Image => Self::Image(Image {
                width: 0,
                height: 0,
                rate: Number::ZERO,
                frames: vec![],
            }),
            ResourceKind::Automation => Self::Automation(Driver::Fixed(Number::ZERO)),
            ResourceKind::Audio => Self::Audio(Audio {
                analysis: Analysis::Wave,
                rate: 2000.try_into().unwrap(),
                samples: vec![],
            }),
        }
    }
    pub(crate) fn valid(&self) -> bool {
        fn unit(n: Number) -> bool {
            n.get().is_some_and(|v| (0.0..=1.0).contains(&v))
        }
        fn ordered<A>(points: &[(Number, A)]) -> bool {
            points.iter().all(|p| unit(p.0))
                && points.windows(2).all(|p| p[0].0.get() <= p[1].0.get())
        }
        let curve = |p: &[(Number, Number)]| ordered(p) && p.iter().all(|(_, v)| v.get().is_some());
        match self {
            Self::LiveMarks => true,
            Self::Marks(m) => {
                m.windows(2).all(|p| p[0].time <= p[1].time)
                    && m.iter().all(|m| {
                        m.time.checked_add(m.duration).is_some()
                            && m.text.chars().count() <= TEXT_LIMIT
                            && !m.text.contains(['\r', '\n'])
                    })
            }
            Self::Curve(p) => curve(p),
            Self::DrivenCurve(driver) => match driver {
                DrivenCurve::Timeline {
                    start,
                    duration,
                    points,
                } => {
                    duration.0 != 0
                        && start.checked_add(*duration).is_some()
                        && !points.is_empty()
                        && curve(points)
                }
                DrivenCurve::Axis(_) => true,
                DrivenCurve::Played { low, high, .. } => {
                    low.get().is_some() && high.get().is_some()
                }
            },
            Self::Gradient(_, p) => ordered(p) && p.iter().all(|(_, c)| c.0.into_iter().all(unit)),
            Self::Font(f) => {
                f.height <= 256
                    && (f.height != 0 || f.glyphs.is_empty())
                    && f.glyphs.values().all(|g| {
                        g.advance.get().is_some_and(|x| x >= 0.)
                            && g.coverage.len() == usize::from(f.height) * usize::from(g.width)
                    })
            }
            Self::Image(i) => {
                if i.frames.is_empty() {
                    i.width == 0 && i.height == 0 && i.rate == Number::ZERO
                } else {
                    (1..=256).contains(&i.width)
                        && (1..=256).contains(&i.height)
                        && i.frames
                            .iter()
                            .all(|f| f.len() == usize::from(i.height) * usize::from(i.width))
                        && i.rate.get().is_some_and(|r| {
                            (0.0..=50.0).contains(&r) && (i.frames.len() == 1) == (r == 0.)
                        })
                }
            }
            Self::Audio(a) => {
                let nonnegative = |v: Number| v.get().is_some_and(|x| x >= 0.);
                match a.analysis {
                    Analysis::Wave => {
                        a.rate.get() == 2000
                            && a.samples
                                .iter()
                                .all(|v| v.get().is_some_and(|x| x.abs() <= 1.))
                    }
                    Analysis::Level {
                        low,
                        high,
                        attack,
                        decay,
                    } => {
                        low.get().is_some()
                            && high.get() > low.get()
                            && nonnegative(attack)
                            && nonnegative(decay)
                            && a.samples.iter().copied().all(unit)
                    }
                    Analysis::Bands {
                        count,
                        attack,
                        decay,
                    } => {
                        (1..=128).contains(&count)
                            && a.samples.len().is_multiple_of(usize::from(count))
                            && nonnegative(attack)
                            && nonnegative(decay)
                            && a.samples.iter().copied().all(unit)
                    }
                }
            }
            Self::Automation(d) => match d {
                Driver::Fixed(n) => n.get().is_some(),
                Driver::Axis(_) => true,
                Driver::Local(p) => !p.is_empty() && curve(p),
                Driver::Timeline(w) => {
                    !w.is_empty()
                        && w.iter().all(|v| {
                            v.duration.0 > 0
                                && v.start.checked_add(v.duration).is_some()
                                && v.low.get().is_some()
                                && v.high.get().is_some()
                                && !v.points.is_empty()
                                && ordered(&v.points)
                                && v.points.iter().all(|p| unit(p.1))
                        })
                        && w.windows(2)
                            .all(|p| p[0].start.checked_add(p[0].duration).unwrap() <= p[1].start)
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DrivenCurve, Number, Resource, Tick};
    use crate::{Builder, Error, ResourceKind};

    #[test]
    fn driven_curves_validate_before_becoming_queryable() {
        let mut builder = Builder::new(vec![]).unwrap();
        let t = |start, length, points| {
            Resource::DrivenCurve(DrivenCurve::Timeline {
                start: Tick(start),
                duration: Tick(length),
                points,
            })
        };
        let level = |x| (Number::new(x), Number::new(-2.));
        for invalid in [
            t(0, 0, vec![level(0.)]),
            t(u32::MAX, 1, vec![level(0.)]),
            t(0, 1, vec![]),
            t(0, 1, vec![level(1.), level(0.)]),
            t(0, 1, vec![level(-0.1)]),
            t(0, 1, vec![(Number::ZERO, Number::MISSING)]),
            Resource::DrivenCurve(DrivenCurve::Played {
                pitch_class: false,
                low: Number::MISSING,
                high: Number::ZERO,
            }),
        ] {
            assert_eq!(builder.asset(invalid), Err(Error::InvalidResource));
        }
        let valid = t(
            1,
            2,
            vec![level(0.), level(0.5), (Number::new(0.5), Number::new(2.))],
        );
        assert_eq!(valid.kind(), ResourceKind::Curve);
        builder.asset(valid).unwrap();
    }
}
