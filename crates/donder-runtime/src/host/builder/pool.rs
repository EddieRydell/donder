//! One identity relation for shared show resources. Values stay in source
//! form until write, so counting never copies assets or generates tables.
use super::{enum_index, push};
use crate::format::{self, NONE, Range, SectionsWriter};
use alloc::{collections::BTreeMap, vec::Vec};
use donder_language::vm::{ParamStorage, ParameterKind};
use donder_language::{
    Shared, values::Curve, values::Gradient, values::Identifier, values::Marks, values::Track,
    values::Type, values::Value,
};

/// Typed identities are invariant under renumbering of each pool. A color
/// does not become an integer just because both have ordinal zero. Strip
/// the tags only when writing the selected image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Item {
    Bits(u32),
    Color(u32),
    Marks(u32),
    Curve(u32),
    Gradient(u32),
    Audio(u32),
    Font(u32),
    Image(u32),
    Array(u32),
}

impl Item {
    pub(super) fn word(self) -> u32 {
        match self {
            Self::Bits(i)
            | Self::Color(i)
            | Self::Marks(i)
            | Self::Curve(i)
            | Self::Gradient(i)
            | Self::Audio(i)
            | Self::Font(i)
            | Self::Image(i)
            | Self::Array(i) => i,
        }
    }
}

/// Resources written so far, so that equal values share one record.
#[derive(Default)]
pub(super) struct Interner {
    bindings: BTreeMap<(Vec<Item>, Vec<Item>), u32>,
    curves: Vec<(Shared<Curve>, u32)>,
    gradients: Vec<(Shared<Gradient>, u32)>,
    tracks: Vec<(Shared<[u32]>, Range)>,
    audio_samples: Vec<(Shared<[u8]>, Range)>,
    audio_tracks: Vec<(Shared<Track>, Range)>,
    fonts: Vec<(Shared<donder_language::values::Font>, u32)>,
    images: Vec<(Shared<donder_language::values::Image>, u32)>,
    marks: Vec<(Shared<Marks>, [Range; 4])>,
    arrays: Vec<Vec<Item>>,
    colors: Vec<donder_language::values::Color>,
    mark_words: u32,
    sample_bytes: u32,
}

pub(super) mod resources;

impl Interner {
    /// A color's index in the colors section, shared by equal colors.
    pub(super) fn color(&mut self, color: donder_language::values::Color) -> u32 {
        let bits = |c: donder_language::values::Color| [c.red, c.green, c.blue].map(f32::to_bits);
        match self
            .colors
            .iter()
            .position(|known| bits(*known) == bits(color))
        {
            Some(index) => index as u32,
            None => {
                self.colors.push(color);
                (self.colors.len() - 1) as u32
            }
        }
    }

    fn curve(&mut self, curve: &Shared<Curve>) -> u32 {
        if let Some((_, index)) = self
            .curves
            .iter()
            .find(|(existing, _)| Shared::ptr_eq(existing, curve) || existing.same(curve))
        {
            return *index;
        }
        let index = self.curves.len() as u32;
        self.curves.push((Shared::clone(curve), index));
        index
    }

    fn gradient(&mut self, gradient: &Shared<Gradient>) -> u32 {
        if let Some((_, index)) = self
            .gradients
            .iter()
            .find(|(existing, _)| Shared::ptr_eq(existing, gradient) || existing.same(gradient))
        {
            return *index;
        }
        let index = self.gradients.len() as u32;
        self.gradients.push((Shared::clone(gradient), index));
        index
    }

    /// `track`'s words in the shared track pool, written once per distinct
    /// track.
    fn track(&mut self, track: &Shared<[u32]>) -> Range {
        match self
            .tracks
            .iter()
            .find(|(existing, _)| Shared::ptr_eq(existing, track) || **existing == **track)
        {
            Some((_, range)) => *range,
            None => {
                let range = Range {
                    start: self.mark_words,
                    len: track.len() as u32,
                };
                self.mark_words += range.len;
                self.tracks.push((Shared::clone(track), range));
                range
            }
        }
    }

    fn marks(&mut self, marks: &Shared<Marks>) -> u32 {
        let track = self.track(marks.track());
        // A collection of instantaneous marks stores no durations.
        let durations = if marks.durations().iter().all(|&duration| duration == 0) {
            Range::EMPTY
        } else {
            self.track(marks.durations())
        };
        // A collection without labels stores none.
        let (label_codes, label_spans) = if marks.label_spans().is_empty() {
            (Range::EMPTY, Range::EMPTY)
        } else {
            (
                self.track(marks.label_codes()),
                self.track(marks.label_spans()),
            )
        };
        let ranges = [track, durations, label_codes, label_spans];
        if let Some(index) = self.marks.iter().position(|(known, backing)| {
            *backing == ranges
                && known.bounds() == marks.bounds()
                && known.live_collection() == marks.live_collection()
        }) {
            return index as u32;
        }
        self.marks.push((marks.clone(), ranges));
        (self.marks.len() - 1) as u32
    }

    fn audio(&mut self, track: &Shared<Track>) -> u32 {
        let samples = track.samples();
        let range = match self
            .audio_samples
            .iter()
            .find(|(existing, _)| Shared::ptr_eq(existing, samples) || **existing == **samples)
        {
            Some((_, range)) => *range,
            None => {
                let range = Range {
                    start: self.sample_bytes,
                    len: samples.len() as u32,
                };
                self.sample_bytes += range.len;
                self.audio_samples.push((Shared::clone(samples), range));
                range
            }
        };
        if let Some(index) = self
            .audio_tracks
            .iter()
            .position(|(known, _)| known == track)
        {
            return index as u32;
        }
        self.audio_tracks.push((track.clone(), range));
        (self.audio_tracks.len() - 1) as u32
    }

    fn font(&mut self, font: &Shared<donder_language::values::Font>) -> u32 {
        if let Some((_, index)) = self
            .fonts
            .iter()
            .find(|(existing, _)| Shared::ptr_eq(existing, font) || **existing == **font)
        {
            return *index;
        }
        let index = self.fonts.len() as u32;
        self.fonts.push((Shared::clone(font), index));
        index
    }

    fn image(&mut self, image: &Shared<donder_language::values::Image>) -> u32 {
        if let Some((_, index)) = self
            .images
            .iter()
            .find(|(existing, _)| Shared::ptr_eq(existing, image) || **existing == **image)
        {
            return *index;
        }
        let index = self.images.len() as u32;
        self.images.push((Shared::clone(image), index));
        index
    }

    fn array(&mut self, items: &[Value], enums: &[Identifier]) -> u32 {
        let values: Vec<_> = items.iter().map(|item| self.value(item, enums)).collect();
        if let Some(i) = self.arrays.iter().position(|a| *a == values) {
            return i as u32;
        }
        self.arrays.push(values);
        (self.arrays.len() - 1) as u32
    }

    pub(super) fn value(&mut self, value: &Value, enums: &[Identifier]) -> Item {
        match value {
            Value::Void => Item::Bits(0),
            Value::Int(value) => Item::Bits(*value as u32),
            Value::Float(value) => Item::Bits(value.to_bits()),
            Value::Bool(value) => Item::Bits(u32::from(*value)),
            Value::Color(color) => Item::Color(self.color(*color)),
            Value::Enum(name) => Item::Bits(enum_index(enums, name)),
            Value::Marks(marks) => Item::Marks(self.marks(marks)),
            Value::Curve(curve) => Item::Curve(self.curve(curve)),
            Value::Gradient(gradient) => Item::Gradient(self.gradient(gradient)),
            Value::Track(track) => Item::Audio(self.audio(track)),
            Value::Font(font) => Item::Font(self.font(font)),
            Value::Image(image) => Item::Image(self.image(image)),
            Value::Array(items) => Item::Array(self.array(items, enums)),
        }
    }

    /// The equality rule for a binding is shared by counting and writing.
    pub(super) fn param_set<'a>(
        &mut self,
        enums: &[Identifier],
        params: impl Iterator<Item = (&'a Type, &'a Value)>,
        first: impl FnOnce(&[Item], &[Item]),
    ) -> u32 {
        let mut words = Vec::new();
        let mut resources = Vec::new();
        for (ty, value) in params {
            match ParameterKind::for_type(ty).storage() {
                None => {}
                Some(ParamStorage::Word) => words.push(match (ty, value) {
                    (Type::Float, Value::Int(value)) => Item::Bits((*value as f32).to_bits()),
                    _ => self.value(value, enums),
                }),
                Some(ParamStorage::Resource) => resources.push(self.value(value, enums)),
            }
        }
        let next = self.bindings.len() as u32;
        *self
            .bindings
            .entry((words, resources))
            .or_insert_with_key(|(w, r)| {
                first(w, r);
                next
            })
    }

    pub(super) fn write(self, w: &mut SectionsWriter, write_curve_areas: bool) {
        w.colors = self.colors;
        w.marks.extend(self.marks.into_iter().map(
            |(marks, [track, durations, label_codes, label_spans])| {
                let (first, end, origin) = marks.bounds();
                format::Marks {
                    track,
                    durations,
                    label_codes,
                    label_spans,
                    first,
                    end,
                    origin,
                    live: marks.live_collection().map_or(NONE, u32::from),
                }
            },
        ));
        w.audio_tracks
            .extend(
                self.audio_tracks
                    .into_iter()
                    .map(|(track, samples)| format::AudioTrack {
                        samples,
                        channels: u32::from(track.channels()),
                        signed: u32::from(track.signed()),
                        rate: track.rate(),
                        origin: track.origin(),
                    }),
            );
        for (samples, _) in self.audio_samples {
            w.audio_samples.extend_from_slice(&samples);
        }
        for (track, _) in self.tracks {
            w.mark_ticks.extend_from_slice(&track);
        }
        for values in self.arrays {
            w.arrays.push(format::Array {
                items: push(&mut w.values, values.into_iter().map(Item::word)),
            });
        }
        for (curve, _) in self.curves {
            let tables = donder_language::sampling::CurveTables::new(&curve);
            w.curves.push(format::Curve {
                points: push(&mut w.curve_points, tables.points),
                areas: if write_curve_areas {
                    push(&mut w.curve_areas, tables.areas)
                } else {
                    Range::EMPTY
                },
                segments: push(&mut w.curve_segments, tables.segments),
                flags: tables.flags,
            });
        }
        for (gradient, _) in self.gradients {
            // An empty gradient is black: one black stop, so playback never
            // meets an empty one.
            let black = [format::GradientStop {
                position: 0.0,
                color: donder_language::values::Color::BLACK,
                inverse: 0.0,
            }];
            let encoded =
                donder_language::sampling::encode_gradient_stops(gradient.space, &gradient.stops);
            let stops: Vec<_> = encoded
                .iter()
                .enumerate()
                .map(|(index, stop)| format::GradientStop {
                    position: stop.position,
                    color: stop.color,
                    inverse: encoded.get(index + 1).map_or(0.0, |next| {
                        donder_language::sampling::Stop::inverse(stop, next)
                    }),
                })
                .collect();
            let stops = push(
                &mut w.gradient_stops,
                if stops.is_empty() {
                    &black[..]
                } else {
                    &stops[..]
                }
                .iter()
                .copied(),
            );
            w.gradients.push(format::Gradient {
                stops,
                space: format::Gradient::encode_space(gradient.space),
            });
        }
        for (font, _) in self.fonts {
            let record = format::Font {
                height: font.height,
                glyphs: push(&mut w.glyphs, font.glyphs.iter().copied()),
                coverage: push(&mut w.glyph_coverage, font.coverage.iter().copied()),
            };
            w.fonts.push(record);
        }
        for (image, _) in self.images {
            let record = format::Image {
                width: image.width,
                height: image.height,
                frames: image.frames,
                rate: image.rate,
                pixels: push(&mut w.image_pixels, image.pixels.iter().copied()),
            };
            w.images.push(record);
        }
        // Assign indices in encounter order, then drain each distinct binding
        // into the image once. Clip and operator references are already final.
        w.param_sets
            .resize(self.bindings.len(), format::ParamSet::default());
        for ((words, resources), index) in self.bindings {
            w.param_sets[index as usize] = format::ParamSet {
                words: push(&mut w.words, words.into_iter().map(Item::word)),
                resources: push(&mut w.resources, resources.into_iter().map(Item::word)),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use donder_language::values::Color;

    #[test]
    fn parameter_identity_is_independent_of_pool_numbering() {
        let mut pool = Interner::default();
        let mut key = |ty: Type, value: Value| {
            pool.param_set(&[], core::iter::once((&ty, &value)), |_, _| {})
        };
        let zero = key(Type::Int, Value::Int(0));
        let black = key(Type::Color, Value::Color(Color::BLACK));
        assert_ne!(zero, black);
        assert_eq!(black, key(Type::Color, Value::Color(Color::BLACK)));
    }
}
