//! Targets as a show stores them: runs of contiguous cells, or one record
//! per pixel for irregular selections, with each pixel's original logical
//! place.
use crate::dsl::Extent;
use crate::format::{self, PixelRun};
use core::cell::Cell;

use crate::view::Show;

/// The image builder, its size estimate and strip pricing must all use
/// indexed pixels on ties.
#[cfg(feature = "builder")]
pub(crate) fn store_runs(runs: usize, pixels: usize) -> bool {
    runs * size_of::<PixelRun>() < pixels * size_of::<format::Pixel>()
}

/// Reuse two identical halves only after comparing every coordinate bit.
#[inline(always)]
pub(crate) fn axis_period(mut len: usize, bits: impl Fn(usize) -> u32) -> usize {
    while len > 1 && len.is_multiple_of(2) {
        let half = len / 2;
        if !(0..half).all(|i| bits(i) == bits(half + i)) {
            break;
        }
        len = half;
    }
    len
}

/// A single run can always use the contiguous traversal. For several
/// runs use it when the average run covers at least half a strip.
#[inline(always)]
pub(crate) fn dense_runs(runs: usize, pixels: usize) -> bool {
    runs != 0 && (runs == 1 || runs <= pixels / (crate::dsl::STRIP / 2))
}

/// A target pixel: its storage fixture and cell, and its index among the
/// `pixel_count` pixels of its sampling scope.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PreparedPixel {
    pub fixture_index: usize,
    pub fixture_pixel_index: u32,
    pub pixel_index: usize,
    pub pixel_count: usize,
}

#[inline(always)]
fn run_pixel(run: &PixelRun, offset: usize) -> PreparedPixel {
    PreparedPixel {
        fixture_index: run.fixture as usize,
        fixture_pixel_index: run.first_cell + offset as u32,
        pixel_index: run.first_index as usize + offset,
        pixel_count: run.count as usize,
    }
}

#[inline(always)]
fn indexed_pixel(pixel: &format::Pixel) -> PreparedPixel {
    PreparedPixel {
        fixture_index: pixel.fixture as usize,
        fixture_pixel_index: pixel.cell,
        pixel_index: pixel.index as usize,
        pixel_count: pixel.count as usize,
    }
}

/// One target of a show.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TargetView<'a> {
    record: &'a format::Target,
    runs: &'a [PixelRun],
    pixels: &'a [format::Pixel],
    spatial: &'a [format::SpatialRun],
    structure: &'a [format::PixelStructure],
}

/// Consecutive target pixels that share a fixture, count and contiguous
/// physical cells. Indexed targets have one pixel per segment.
pub(crate) struct Segment {
    /// Target index of the first pixel.
    pub start: usize,
    pub fixture: usize,
    pub first_cell: u32,
    pub first_index: usize,
    pub count: usize,
    pub len: usize,
}

impl<'a> TargetView<'a> {
    // Once per clip evaluation, so it stays in flash.
    #[inline(never)]
    pub(crate) fn of(show: Show<'a>, record: &'a format::Target) -> Self {
        let s = &show.s;
        let (runs, pixels) = if record.kind == format::PIXELS_RUNS {
            (record.pixels.get(s.pixel_runs), &[][..])
        } else {
            (&[][..], record.pixels.get(s.pixels))
        };
        Self {
            record,
            runs,
            pixels,
            spatial: record.spatial.get(s.spatial_runs),
            structure: record.structure.get(s.pixel_structure),
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        if self.record.kind == format::PIXELS_RUNS {
            self.runs.last().map_or(0, |run| run.end as usize)
        } else {
            self.pixels.len()
        }
    }

    pub(crate) fn sample_count(&self) -> usize {
        self.record.sample_count as usize
    }

    fn run_start(&self, run: usize) -> usize {
        if run == 0 {
            0
        } else {
            self.runs[run - 1].end as usize
        }
    }

    #[inline]
    pub(crate) fn pixel(&self, index: usize) -> PreparedPixel {
        if self.record.kind != format::PIXELS_RUNS {
            return indexed_pixel(&self.pixels[index]);
        }
        if let [run] = self.runs {
            return run_pixel(run, index);
        }
        let run = self.runs.partition_point(|run| run.end as usize <= index);
        run_pixel(&self.runs[run], index - self.run_start(run))
    }

    #[inline]
    fn segment_count(&self) -> usize {
        if self.record.kind == format::PIXELS_RUNS {
            self.runs.len()
        } else {
            self.pixels.len()
        }
    }

    #[inline]
    fn segment(&self, index: usize) -> Segment {
        if self.record.kind != format::PIXELS_RUNS {
            let pixel = &self.pixels[index];
            return Segment {
                start: index,
                fixture: pixel.fixture as usize,
                first_cell: pixel.cell,
                first_index: pixel.index as usize,
                count: pixel.count as usize,
                len: 1,
            };
        }
        let run = &self.runs[index];
        let start = self.run_start(index);
        Segment {
            start,
            fixture: run.fixture as usize,
            first_cell: run.first_cell,
            first_index: run.first_index as usize,
            count: run.count as usize,
            len: run.end as usize - start,
        }
    }

    pub(crate) fn segments(&self) -> impl Iterator<Item = Segment> + '_ {
        (0..self.segment_count()).map(|index| self.segment(index))
    }

    /// Short, fragmented runs benefit from sharing one dispatch across
    /// fixtures. A lone run has no other fixture to pack it with.
    #[inline]
    pub(crate) fn dense(&self) -> bool {
        dense_runs(self.runs.len(), self.len())
    }

    /// Pixel lookups that remember the last pixel's run, for callers that
    /// visit target indices in ascending order.
    pub(crate) fn cursor(&self) -> TargetCursor<'a> {
        TargetCursor {
            target: *self,
            run: Cell::new(0),
            start: Cell::new(0),
        }
    }

    /// The pixels from target index `index` on.
    pub(crate) fn iter_from(&self, index: usize) -> impl Iterator<Item = PreparedPixel> + 'a {
        let cursor = self.cursor();
        (index..self.len()).map(move |index| cursor.pixel(index))
    }

    /// Target pixel `index`'s position, and its scope's bounds and
    /// structure counts.
    pub(crate) fn spatial_context(
        &self,
        index: usize,
        pixel: &PreparedPixel,
        show: Show<'a>,
    ) -> ([f32; 3], Extent) {
        let fixture = &show.s.fixtures[pixel.fixture_index];
        let position = &fixture.positions.get(show.s.positions)[pixel.fixture_pixel_index as usize];
        ([position.x, position.y, position.z], self.extent(index).0)
    }

    /// One extent may end within a contiguous run of physical cells.
    #[inline]
    pub(crate) fn extent(&self, index: usize) -> (Extent, usize) {
        let run = &self.spatial[self
            .spatial
            .partition_point(|run| run.end as usize <= index)];
        (
            Extent {
                min: run.min,
                max: run.max,
                members: run.members as i32,
                strands: run.strands as i32,
                strand_length: run.strand_length as i32,
            },
            run.end as usize,
        )
    }

    /// Target pixel `index`'s member, strand and place along it.
    pub(crate) fn structure(&self, index: usize) -> format::PixelStructure {
        self.structure[index]
    }
}

pub(crate) struct TargetCursor<'a> {
    target: TargetView<'a>,
    run: Cell<usize>,
    start: Cell<usize>,
}

impl TargetCursor<'_> {
    #[inline]
    pub(crate) fn pixel(&self, index: usize) -> PreparedPixel {
        let target = &self.target;
        if target.record.kind != format::PIXELS_RUNS {
            return indexed_pixel(&target.pixels[index]);
        }
        let runs = target.runs;
        let (mut run, mut start) = (self.run.get(), self.start.get());
        if index < start || index >= runs[run].end as usize {
            if index == runs[run].end as usize {
                (run, start) = (run + 1, index);
            } else {
                run = runs.partition_point(|run| run.end as usize <= index);
                start = target.run_start(run);
            }
            self.run.set(run);
            self.start.set(start);
        }
        run_pixel(&runs[run], index - start)
    }
}
