//! A parameter tuple contributes its own two section lengths and the
//! transitive union of its resource identities. Numerals have no identity.
use super::{Interner, Item, format};
use alloc::{collections::BTreeSet, vec::Vec};

type Counts = format::Counts;

pub(in crate::host::builder) struct Set {
    words: usize,
    resources: usize,
    names: Vec<Item>,
}

impl Set {
    pub(in crate::host::builder) fn of(words: &[Item], resources: &[Item]) -> Self {
        Self {
            words: words.len(),
            resources: resources.len(),
            names: words
                .iter()
                .chain(resources)
                .copied()
                .filter(|item| !matches!(item, Item::Bits(_)))
                .collect(),
        }
    }
    pub(in crate::host::builder) fn charge(&self, counts: &mut Counts, used: &mut Used<'_>) {
        counts.param_sets += 1;
        counts.words += self.words;
        counts.resources += self.resources;
        for &name in &self.names {
            used.charge(name, counts);
        }
    }
}

/// Separate identities for backing data shared by marks and audio tracks.
pub(in crate::host::builder) struct Used<'a> {
    pool: &'a Interner,
    names: BTreeSet<Item>,
    ticks: BTreeSet<u32>,
    samples: BTreeSet<u32>,
}

impl Interner {
    pub(in crate::host::builder) fn usage(&self) -> Used<'_> {
        Used {
            pool: self,
            names: BTreeSet::new(),
            ticks: BTreeSet::new(),
            samples: BTreeSet::new(),
        }
    }
}

impl Used<'_> {
    pub(in crate::host::builder) fn charge(&mut self, name: Item, c: &mut Counts) {
        if matches!(name, Item::Bits(_)) || !self.names.insert(name) {
            return;
        }
        let pool = self.pool;
        match name {
            Item::Bits(_) => unreachable!("literal"),
            Item::Color(_) => c.colors += 1,
            Item::Curve(i) => {
                let n = donder_language::sampling::flattened_curve_len(&pool.curves[i as usize].0)
                    .max(1);
                c.curves += 1;
                c.curve_points += n;
                c.curve_areas += n;
                c.curve_slopes += n;
                c.crossings += (n - 1).max(1);
            }
            Item::Gradient(i) => {
                c.gradients += 1;
                c.gradient_stops += pool.gradients[i as usize].0.stops.len().max(1);
            }
            Item::Array(i) => {
                let items = &pool.arrays[i as usize];
                c.arrays += 1;
                c.values += items.len();
                for &item in items {
                    self.charge(item, c);
                }
            }
            Item::Marks(i) => {
                c.marks += 1;
                for range in pool.marks[i as usize].1 {
                    if range.len > 0 && self.ticks.insert(range.start) {
                        c.mark_ticks += range.len as usize;
                    }
                }
            }
            Item::Audio(i) => {
                c.audio_tracks += 1;
                let range = pool.audio_tracks[i as usize].1;
                if range.len > 0 && self.samples.insert(range.start) {
                    c.audio_samples += range.len as usize;
                }
            }
            Item::Font(i) => {
                let font = &pool.fonts[i as usize].0;
                c.fonts += 1;
                c.glyphs += font.glyphs.len();
                c.glyph_coverage += font.coverage.len();
            }
            Item::Image(i) => {
                c.images += 1;
                c.image_pixels += pool.images[i as usize].0.pixels.len();
            }
        }
    }
}
