//! Mirror clip traversal at build time using retained pixels, before an
//! image exists. The cache becomes visible only after a full gather flush.
use super::{ShowBuilder, Target, TargetHandle};
use crate::format;
use alloc::{vec, vec::Vec};
use donder_runtime_types::bytecode::{Input, STRIP};

/// One clip dispatch. Geometry is filled before repeated coordinates are
/// eliminated. Compositions include cached samples and uniform broadcasts.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
pub struct ClipStrip {
    pub lanes: usize,
    pub first: Option<i32>,
    pub count: Option<i32>,
    pub new_target: bool,
    pub geometry: usize,
    pub composed: usize,
}

impl Target {
    pub(super) fn runs(&self) -> Vec<format::PixelRun> {
        let pixels = &self.pixels;
        let mut runs = Vec::new();
        let mut start = 0;
        for index in 1..=pixels.len() {
            if index < pixels.len() {
                let (before, next) = (&pixels[index - 1], &pixels[index]);
                if before.fixture_index == next.fixture_index
                    && before.fixture_pixel_index.checked_add(1) == Some(next.fixture_pixel_index)
                    && before.pixel_index.checked_add(1) == Some(next.pixel_index)
                    && before.pixel_count == next.pixel_count
                {
                    continue;
                }
            }
            let first = &pixels[start];
            runs.push(format::PixelRun {
                end: index as u32,
                fixture: first.fixture_index as u32,
                first_cell: first.fixture_pixel_index,
                first_index: first.pixel_index as u32,
                count: first.pixel_count as u32,
            });
            start = index;
        }
        runs
    }
}

impl<'id> ShowBuilder<'id> {
    /// Duration used to weight the work of signal producers.
    pub fn duration_ticks(&self) -> u32 {
        self.timing.duration().as_ticks()
    }

    pub fn pixels(&self) -> usize {
        self.pixel_count
    }

    /// Analytical traversal for a timed clip, in playback order. No
    /// parameter, color, or bytecode evaluation is needed.
    pub fn clip_strips(
        &self,
        target: TargetHandle<'id>,
        per_pixel: bool,
        spatial: bool,
        split: bool,
        projection: Option<Input>,
    ) -> Vec<ClipStrip> {
        let t = &self.targets[target.index];
        let pixels = &t.pixels;
        if pixels.is_empty() {
            return Vec::new();
        }
        let axis = match projection {
            Some(Input::PixelX) => Some(0),
            Some(Input::PixelY) => Some(1),
            _ => None,
        };
        let shape = |i: usize| {
            let s = &t.spatial[i];
            let p = &t.structure[i];
            (
                pixels[i].pixel_count,
                spatial.then(|| {
                    (
                        s.min.map(f32::to_bits),
                        s.max.map(f32::to_bits),
                        p.members,
                        p.strands,
                        p.strand_length,
                    )
                }),
            )
        };
        let mut previous = None;
        let mut strips = Vec::new();
        let mut emit = |mut ids: &[usize], dense: bool| {
            while let Some(&first) = ids.first() {
                let key = shape(first);
                let len = if split {
                    ids.iter().take_while(|&&i| shape(i) == key).count()
                } else {
                    ids.len()
                };
                let (group, rest) = ids.split_at(len);
                ids = rest;
                let mut lanes = len;
                if dense && let Some(axis) = axis {
                    let at = |i: usize| t.spatial[group[i]].position[axis].to_bits();
                    while lanes.is_multiple_of(2)
                        && (0..lanes / 2).all(|i| at(i) == at(i + lanes / 2))
                    {
                        lanes /= 2
                    }
                }
                let begin = pixels[first].pixel_index;
                let linear = group[..lanes]
                    .iter()
                    .enumerate()
                    .all(|(j, &i)| pixels[i].pixel_index == begin + j);
                strips.push(ClipStrip {
                    lanes,
                    first: linear.then_some(begin as i32),
                    count: Some(key.0 as i32),
                    geometry: len,
                    composed: len,
                    new_target: previous != Some(key),
                });
                previous = Some(key)
            }
        };
        if !per_pixel {
            emit(&[0], false);
            strips[0].composed = pixels.len();
            return strips;
        }
        let runs = t.runs();
        let max_count = pixels.iter().map(|p| p.pixel_count).max().unwrap_or(0);
        let cache = !spatial && pixels.len() > max_count;
        let dense = !cache
            && runs.len() * size_of::<format::PixelRun>()
                < pixels.len() * size_of::<format::Pixel>()
            && crate::targets::dense_runs(runs.len(), pixels.len());
        let mut ids = [0; STRIP];
        if dense {
            let mut at = 0;
            for run in runs {
                while at < run.end as usize {
                    let key = shape(at);
                    let mut len = 0;
                    while len < STRIP && at < run.end as usize && (!split || shape(at) == key) {
                        ids[len] = at;
                        len += 1;
                        at += 1;
                    }
                    emit(&ids[..len], true)
                }
            }
        } else {
            let mut samples = if cache {
                vec![0; max_count]
            } else {
                Vec::new()
            };
            let mut len = 0;
            let mut hits = 0;
            for (i, pixel) in pixels.iter().enumerate() {
                if cache && samples[pixel.pixel_index] == pixel.pixel_count {
                    hits += 1;
                    continue;
                }
                ids[len] = i;
                len += 1;
                if len == STRIP {
                    emit(&ids, false);
                    if cache {
                        for i in ids {
                            let p = &pixels[i];
                            samples[p.pixel_index] = p.pixel_count;
                        }
                    }
                    len = 0;
                }
            }
            emit(&ids[..len], false);
            strips[0].composed += hits
        }
        strips
    }
}
