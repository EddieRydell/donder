//! A show's bytes borrowed for playback: the records preparation wrote, read in
//! place. Admission validates the envelope once. Internal references are trusted.
use crate::format::{self, NONE, Sections};
use crate::workspace::Timing;
use donder_language::vm::Scratch;
use donder_language::{time::SampleDuration, time::SampleTime, vm::InstructionWord};

/// Current show format accepted by this runtime.
pub const FORMAT_VERSION: u32 = 101;

/// Show format accepted by [`crate::GpuShowData`]: identical section layout
/// without CPU VM bytecode, so CPU playback and firmware reject GPU images.
#[cfg(feature = "host")]
pub const GPU_FORMAT_VERSION: u32 = 0x8000_0000 | FORMAT_VERSION;

/// Why a show is not played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// Incompatible format, malformed layout or damaged payload.
    Version,
    /// The show and its playback buffer need `needed` bytes of a region of
    /// `capacity`.
    Capacity { needed: usize, capacity: usize },
}

impl core::fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Version => formatter.write_str("the show is damaged or uses another format"),
            Self::Capacity { needed, capacity } => write!(
                formatter,
                "the show needs {needed} bytes of memory and {capacity} are available"
            ),
        }
    }
}

/// A show's playback bytes, borrowed in place.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Show<'a> {
    pub(crate) s: Sections<'a>,
}

impl<'a> Show<'a> {
    /// Borrow a show of this format whose bytes are exactly its header,
    /// section table and payload. `bytes` must be 4-byte aligned.
    pub(crate) fn open(bytes: &'a [u8]) -> Result<Self, LoadError> {
        let s = format::admit(bytes, FORMAT_VERSION).ok_or(LoadError::Version)?;
        Ok(Self { s })
    }

    /// Borrow a bytecode-free GPU show whose bytes are its header, section
    /// table and payload. `bytes` must be 4-byte aligned.
    #[cfg(feature = "host")]
    pub(crate) fn open_gpu(bytes: &'a [u8]) -> Result<Self, LoadError> {
        let s = format::admit(bytes, GPU_FORMAT_VERSION).ok_or(LoadError::Version)?;
        Ok(Self { s })
    }

    /// A show this build wrote, or one [`Self::open`] admitted before.
    pub(crate) fn trusted(bytes: &'a [u8]) -> Self {
        Self {
            s: format::sections(bytes),
        }
    }

    pub(crate) fn meta(&self) -> &'a format::Meta {
        &self.s.meta[0]
    }

    pub(crate) fn frame_rate(&self) -> u32 {
        self.meta().frame_rate
    }

    pub(crate) fn frame_count(&self) -> u32 {
        self.meta().frame_count
    }

    pub(crate) fn duration(&self) -> SampleDuration {
        SampleDuration::from_ticks(self.meta().duration)
    }

    /// The start of frame `frame`, one of the show's frames.
    pub(crate) fn frame_time(&self, frame: u32) -> SampleTime {
        let Some((ticks, _)) = donder_language::time::mul_div(
            frame,
            donder_language::time::MICROS_PER_SECOND,
            self.frame_rate(),
        ) else {
            unreachable!("a show's frames start within its clock at a nonzero frame rate")
        };
        SampleTime::from_ticks(ticks)
    }

    pub(crate) fn pixel_count(&self) -> usize {
        self.meta().pixel_count as usize
    }

    pub(crate) fn fixtures(&self) -> &'a [format::Fixture] {
        self.s.fixtures
    }

    pub(crate) fn outputs(&self) -> &'a [format::Output] {
        self.s.outputs
    }

    pub(crate) fn clip_count(&self) -> usize {
        self.s.clips.len()
    }

    /// Clips of the show's timeline active at `time`, for diagnostics.
    pub(crate) fn active_clip_count(&self, time: SampleTime) -> usize {
        self.s
            .clips
            .iter()
            .filter(|clip| {
                Timing {
                    start: clip.start,
                    duration: clip.duration,
                }
                .is_active(time)
            })
            .count()
    }

    pub(crate) fn program(&self, index: u32) -> ProgramView<'a> {
        let record = &self.s.programs[index as usize];
        ProgramView {
            record,
            code: record.code.get(self.s.code),
            resources: record.resources.get(self.s.program_resources),
        }
    }

    /// The node's input nodes.
    pub(crate) fn inputs(&self, node: &format::Node) -> &'a [u32] {
        node.inputs.get(self.s.node_inputs)
    }

    /// Per-port black bypass actions, parallel to [`Self::inputs`].
    pub(crate) fn black_ports(&self, node: &format::Node) -> &'a [u32] {
        node.inputs.get(self.s.node_black_ports)
    }

    /// Whether the show is a console's: it has voices commands start.
    pub(crate) fn is_console(&self) -> bool {
        !self.s.voices.is_empty() || !self.s.live_automations.is_empty()
    }

    /// The root node, or `None` for a black show.
    pub(crate) fn root(&self) -> Option<&'a format::Node> {
        let root = self.meta().root;
        (root != NONE).then(|| &self.s.nodes[root as usize])
    }
}

/// A program of a show.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ProgramView<'a> {
    pub(crate) record: &'a format::Program,
    pub(crate) code: &'a [InstructionWord],
    /// Constant resources, by index into their kinds' sections.
    pub(crate) resources: &'a [u32],
}

impl ProgramView<'_> {
    pub(crate) fn flag(&self, flag: u32) -> bool {
        self.record.flags & flag != 0
    }

    #[inline(always)]
    pub(crate) fn read_radius(self) -> Option<usize> {
        let radius = (self.record.flags >> format::PROGRAM_READ_RADIUS_SHIFT)
            & format::PROGRAM_READ_RADIUS_MASK;
        (radius != format::PROGRAM_READ_RADIUS_UNBOUNDED).then_some(radius as usize)
    }

    pub(crate) fn slots(&self) -> (Scratch, Scratch, u16) {
        (
            self.record.scalars,
            self.record.rows,
            self.record.depth as u16,
        )
    }
}
