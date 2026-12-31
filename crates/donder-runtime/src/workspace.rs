//! A show's playback workspace, carved from one buffer: the nodes' frame
//! buffers, the one strip workspace programs run in, scan scratch frames and a
//! console's state. [`Layout`] counts every region once; [`Layout::size`]
//! and [`carve`] walk them in the same order.
use bytemuck::{Pod, Zeroable};
use donder_language::{time::SampleTime, values::Color};

use crate::arena::{Carve, Size};
use crate::dsl::{STRIP, StripSlots, StripWorkspace};
use crate::resources::LiveTrack;
use crate::view::Show;
use core::cell::Cell;

/// The most marks a live collection keeps; older marks are dropped.
pub(crate) const LIVE_MARK_CAPACITY: usize = 1024;
/// A dormant voice starts at the end of time, so it is never active and
/// sorts after every started clip of its layer.
const DORMANT: u32 = u32::MAX;

/// A clip color kept for duplicate fixture layouts.
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
#[repr(C)]
pub(crate) struct CachedClipColor {
    pub(crate) pixel_count: u32,
    pub(crate) color: Color,
}

/// A clip's start and duration in ticks; a console's commands move them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub(crate) struct Timing {
    pub(crate) start: u32,
    pub(crate) duration: u32,
}

impl Timing {
    #[inline(always)]
    pub(crate) fn is_active(self, time: SampleTime) -> bool {
        let ticks = time.as_ticks();
        ticks >= self.start && ticks - self.start < self.duration
    }
}

/// What a console's commands change: clip timing, each layer's start order,
/// the live store and live marks. Empty for a sequence.
pub(crate) struct ConsoleState<'w> {
    pub(crate) timing: &'w mut [Timing],
    pub(crate) layer_order: &'w mut [u32],
    pub(crate) layer_ends: &'w mut [u32],
    /// The live store: each live automation's value, integral base and the
    /// seconds that base holds from, then the snapshots.
    pub(crate) live: &'w mut [f32],
    pub(crate) live_tracks: &'w mut [LiveTrack],
    pub(crate) live_ticks: &'w mut [u32],
}

pub(crate) struct Workspace<'w> {
    /// The nodes' frame buffers, one after another.
    pub(crate) buffers: &'w mut [Color],
    /// Whether each buffer holds a frame known to be black.
    pub(crate) black: &'w [Cell<bool>],
    /// One frame per scan of the program that runs the most, one after
    /// another.
    pub(crate) scans: &'w mut [Color],
    /// Which scans the running clip or operator has computed this frame.
    pub(crate) scanned: &'w [Cell<bool>],
    /// Where the running node's inputs' frames are; see `InputFrames`.
    pub(crate) input_frames: &'w mut [[u32; 2]],
    /// Colors of one frame.
    pub(crate) pixels: usize,
    pub(crate) outputs: &'w mut [u8],
    pub(crate) strip: StripWorkspace<'w>,
    pub(crate) gather: &'w mut [[u32; 2]],
    pub(crate) clip_colors: &'w mut [CachedClipColor],
    pub(crate) console: ConsoleState<'w>,
    /// Last evaluated tick and a validity flag cleared on input changes.
    pub(crate) frame: &'w mut [u32; 2],
}

/// A show's playback buffer: every region's count, derived from the show
/// once.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    pub(crate) pixels: usize,
    pub(crate) output_bytes: usize,
    pub(crate) buffers: usize,
    pub(crate) scans: usize,
    /// The most inputs a node reads.
    pub(crate) inputs: usize,
    pub(crate) slots: StripSlots,
    pub(crate) sample_count: usize,
    pub(crate) console: bool,
    pub(crate) clips: usize,
    pub(crate) layer_order: usize,
    pub(crate) live_words: usize,
    pub(crate) collections: usize,
}

impl Layout {
    pub(crate) fn of(show: Show<'_>) -> Self {
        let s = &show.s;
        let meta = show.meta();
        let console = show.is_console();
        Self {
            pixels: show.pixel_count(),
            output_bytes: s.outputs.iter().map(|output| output.width as usize).sum(),
            buffers: meta.buffers as usize,
            scans: 0,
            inputs: s
                .nodes
                .iter()
                .map(|node| node.inputs.len as usize)
                .max()
                .unwrap_or(0),
            slots: StripSlots::default(),
            sample_count: s
                .clips
                .iter()
                .map(|clip| s.targets[clip.target as usize].sample_count as usize)
                .max()
                .unwrap_or(0),
            console,
            clips: if console { s.clips.len() } else { 0 },
            layer_order: if console { s.layer_order.len() } else { 0 },
            live_words: meta.live_words as usize,
            collections: meta.collections as usize,
        }
        .including(s.programs)
    }

    pub(crate) fn including(mut self, programs: &[crate::format::Program]) -> Self {
        for program in programs {
            self.slots.include_record(program);
            self.scans = self.scans.max(program.scans as usize);
        }
        self
    }

    /// Frames playback holds at once: one per buffer and per scan.
    pub(crate) fn frames(&self) -> usize {
        self.buffers + self.scans
    }

    /// Bytes of the frames playback holds.
    pub(crate) fn frame_bytes(&self) -> usize {
        let mut size = Size::default();
        self.frames_size(&mut size);
        size.bytes
    }

    fn frames_size(&self, size: &mut Size) {
        size.values_product::<Color>(self.buffers, self.pixels);
        size.values_product::<Color>(self.scans, self.pixels);
    }

    /// Bytes of the strip interpreter's slots.
    pub(crate) fn slot_bytes(&self) -> usize {
        let mut size = Size::default();
        self.slots.size(&mut size);
        size.bytes
    }

    /// 32-bit words of the buffer a playback of the show needs, or `None` on overflow.
    pub(crate) fn checked_words(&self) -> Option<usize> {
        self.checked_size()?
            .checked_next_multiple_of(4)
            .map(|b| b / 4)
    }

    /// 32-bit words of the buffer a playback of the show needs.
    pub(crate) fn words(&self) -> usize {
        self.size().div_ceil(4)
    }

    /// Bytes of the buffer [`carve`] needs.
    fn size(&self) -> usize {
        self.measure().bytes
    }

    fn checked_size(&self) -> Option<usize> {
        self.measure().checked()
    }

    fn measure(&self) -> Size {
        let mut size = Size::default();
        self.frames_size(&mut size);
        size.flags(self.buffers);
        size.flags(self.scans);
        size.values::<[u32; 2]>(self.inputs);
        size.values::<u8>(self.output_bytes);
        self.slots.size(&mut size);
        size.values::<[u32; 2]>(STRIP);
        size.values::<CachedClipColor>(self.sample_count);
        size.values::<Timing>(self.clips);
        size.values::<u32>(self.layer_order);
        size.values::<u32>(self.layer_order);
        size.values::<f32>(self.live_words);
        size.values::<LiveTrack>(self.collections);
        size.values_product::<u32>(self.collections, LIVE_MARK_CAPACITY);
        size.values::<u32>(2);
        size
    }
}

/// The workspace of `show` in `buffer`, which holds [`Layout::size`] bytes:
/// filled when `fresh`, or re-borrowed as an earlier carve of the same show
/// left it.
pub(crate) fn carve<'w>(
    show: Show<'_>,
    layout: &Layout,
    buffer: &'w mut [u8],
    fresh: bool,
) -> Workspace<'w> {
    let s = &show.s;
    let pixels = layout.pixels;
    let mut arena = if fresh {
        Carve::new(buffer)
    } else {
        Carve::again(buffer)
    };
    let buffers = arena.values(layout.buffers * pixels, Color::BLACK);
    let scans = arena.values(layout.scans * pixels, Color::BLACK);
    let black = arena.flags(layout.buffers);
    let scanned = arena.flags(layout.scans);
    let input_frames = arena.values(layout.inputs, [0, 0]);
    let outputs = arena.values(layout.output_bytes, 0);
    let strip = layout.slots.carve(&mut arena);
    let gather = arena.values(STRIP, [0, 0]);
    let clip_colors = arena.values(layout.sample_count, CachedClipColor::default());
    let timing = arena.values(layout.clips, Timing::default());
    let layer_order = arena.values(layout.layer_order, 0);
    let layer_ends = arena.values(layout.layer_order, 0);
    let live = arena.values(layout.live_words, 0.0);
    let live_tracks = arena.values(layout.collections, LiveTrack::default());
    let live_ticks = arena.values(layout.collections * LIVE_MARK_CAPACITY, 0);
    let frame = arena.array(0);
    if fresh {
        if layout.console {
            for (timing, clip) in timing.iter_mut().zip(s.clips) {
                *timing = Timing {
                    start: clip.start,
                    duration: clip.duration,
                };
            }
            for &clip in s.voices {
                timing[clip as usize].start = DORMANT;
            }
            layer_order.copy_from_slice(s.layer_order);
            for layer in s.layers {
                crate::evaluation::index_layer(layer, timing, layer_order, layer_ends);
            }
            for automation in s.live_automations {
                live[automation.word as usize] = automation.rest;
            }
            for snapshot in s.snapshots {
                let start = timing[snapshot.clip as usize].start;
                live[snapshot.word as usize] =
                    crate::playback::live_integral(show, live, snapshot.automation, start);
            }
        }
        for (index, track) in live_tracks.iter_mut().enumerate() {
            *track = LiveTrack {
                start: (index * LIVE_MARK_CAPACITY) as u32,
                len: 0,
            };
        }
    }
    Workspace {
        buffers,
        black,
        scans,
        scanned,
        input_frames,
        pixels,
        outputs,
        strip,
        gather,
        clip_colors,
        console: ConsoleState {
            timing,
            layer_order,
            layer_ends,
            live,
            live_tracks,
            live_ticks,
        },
        frame,
    }
}
