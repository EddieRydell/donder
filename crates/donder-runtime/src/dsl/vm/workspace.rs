//! Strip workspaces: the slots, selections and buffers a strip interpreter
//! runs in, carved from the playback buffer for every program they run.
//! Carving runs once, so it stays out of instruction RAM.
use super::strip::{Levels, Pixels, Range, STRIP, StructureRows};
use crate::arena::{Carve, Size};
use crate::format;
#[cfg(any(feature = "host", test))]
use crate::view::ProgramView;
use core::cell::RefCell;
use donder_language::values::Color;

/// The fixture index of a position beyond the target, which no pixel's
/// neighbor has.
pub(crate) const OUTSIDE: i32 = i32::MIN;
/// A stencil's neighborhood: up to a strip of pixels and a strip of offsets.
pub(super) const NEIGHBORHOOD: usize = 2 * STRIP;

/// A run of positions whose fixture index less their position is `key`:
/// consecutive pixels of one fixture.
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub(super) struct Segment {
    pub(super) start: i16,
    pub(super) end: i16,
    pub(super) key: i32,
}

/// The input colors, fixture indices and neighbor weights of a stencil's
/// neighborhood.
pub(super) struct Neighborhood<'w> {
    pub(super) colors: &'w mut [Color],
    pub(super) locals: &'w mut [i32],
    pub(super) weights: &'w mut [f32],
    /// The neighborhood's segments, and the selected pixels', keyed alike: a
    /// pixel's neighbor is in its fixture where their keys agree.
    pub(super) segments: &'w mut [Segment],
    pub(super) runs: &'w mut [Segment],
}

/// The slots of every program a workspace runs.
pub(crate) struct StripWorkspace<'w> {
    pub(super) arena: &'w mut [u32],
    pub(super) shared: Shared<'w>,
}

pub(super) struct Shared<'w> {
    pub(super) pixels: Pixels<'w>,
    pub(super) levels: Levels<'w>,
    /// Signal samples land here before they are written to the selection.
    pub(super) samples: RefCell<&'w mut [Color; STRIP]>,
    /// Held by workspaces whose programs have stencils.
    pub(super) neighborhood: Option<RefCell<Neighborhood<'w>>>,
}

/// Programs execute sequentially and reuse the largest required arena.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StripSlots {
    words: usize,
    depth: u16,
    stencils: bool,
    structure: bool,
}

impl StripSlots {
    #[cfg(any(feature = "host", test))]
    pub(crate) fn include(&mut self, program: ProgramView<'_>) {
        self.include_record(program.record)
    }

    pub(crate) fn include_record(&mut self, program: &format::Program) {
        let (scalars, rows, depth) = (program.scalars, program.rows, program.depth as u16);
        self.include_demand(
            scalars.arena_words(rows),
            depth,
            program.flags & format::PROGRAM_HAS_STENCIL != 0,
            program.flags & format::PROGRAM_USES_STRUCTURE != 0,
        );
    }

    pub(crate) fn include_demand(
        &mut self,
        words: usize,
        depth: u16,
        stencils: bool,
        structure: bool,
    ) {
        self.words = self.words.max(words);
        self.depth = self.depth.max(depth);
        self.stencils |= stencils;
        self.structure |= structure;
    }

    /// Adds the regions [`Self::carve`] takes.
    pub(crate) fn size(&self, size: &mut Size) {
        size.row::<i32>();
        size.row::<f32>();
        size.row::<f32>();
        if self.structure {
            size.row::<f32>();
            size.row::<i32>();
            size.row::<i32>();
            size.row::<i32>();
        }
        size.values::<u32>(self.words);
        let depth = usize::from(self.depth);
        size.values::<Range>(2 * STRIP * depth);
        size.flags(STRIP * depth);
        size.row::<Color>();
        if self.stencils {
            size.values::<Color>(NEIGHBORHOOD);
            size.values::<i32>(NEIGHBORHOOD);
            size.values::<f32>(NEIGHBORHOOD);
            size.values::<Segment>(NEIGHBORHOOD);
            size.values::<Segment>(STRIP);
        }
    }

    pub(crate) fn carve<'w>(&self, arena: &mut Carve<'w>) -> StripWorkspace<'w> {
        let pixels = Pixels {
            index: arena.row(0),
            x: arena.row(0.0),
            y: arena.row(0.0),
            structure: if self.structure {
                Some(StructureRows {
                    z: arena.row(0.0),
                    member: arena.row(0),
                    strand: arena.row(0),
                    along: arena.row(0),
                })
            } else {
                None
            },
        };
        let scratch = arena.values(self.words, 0_u32);
        let depth = usize::from(self.depth);
        let levels = Levels::new(
            arena.cells(2 * STRIP * depth, Range::EMPTY),
            arena.flags(STRIP * depth),
        );
        let samples = arena.array(Color::BLACK);
        let neighborhood = if self.stencils {
            Some(RefCell::new(Neighborhood {
                colors: arena.values(NEIGHBORHOOD, Color::BLACK),
                locals: arena.values(NEIGHBORHOOD, OUTSIDE),
                weights: arena.values(NEIGHBORHOOD, 0.0),
                segments: arena.values(NEIGHBORHOOD, Segment::default()),
                runs: arena.values(STRIP, Segment::default()),
            }))
        } else {
            None
        };
        StripWorkspace {
            arena: scratch,
            shared: Shared {
                pixels,
                levels,
                samples: RefCell::new(samples),
                neighborhood,
            },
        }
    }
}
