//! Portable instruction descriptors, exact word layout and image admission.
#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types)]

extern crate alloc;
use alloc::{vec, vec::Vec};
use donder_values::{Kind, Scalar};
mod instruction;
mod sample;
pub use sample::{
    Analysis, AudioData, CurveData, Data, DriverData, ImageData, Mix, Origin, Pack, Query, Read,
    Source,
};
mod table;
use table::Phase;
pub use table::{Scan, Span};
mod live;
pub use live::{CONTROL_WORDS, Command, Edge, MARK_LIMIT, Sense, Setup, VOICE_WORDS};
mod parts;
mod patch;
pub use instruction::{Colors, Instruction, Kernel, Lanes, Raster, Row, Stack, Width, words};
pub use parts::{Part, Parts};
pub use patch::{Channels, Patch, Ports, Record, Wiring};

const MAGIC: u32 = u32::from_le_bytes(*b"DNDR");
pub const FORMAT: u32 = 2;
const HEADER: usize = 9;
pub const CLASSIC_REGION: u32 = 65_536;
pub const CLASSIC_RESET_MICROS: u32 = 300;
pub const CLASSIC_PORTS: u32 = 4;
pub const CLASSIC_PIXELS_PER_PORT: u32 = 200;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceLimit {
    Outputs {
        count: u32,
    },
    Port {
        index: u32,
        bytes: u32,
    },
    Rate {
        requested: u32,
        maximum: u32,
    },
    Memory {
        parts: Parts,
        image: u32,
        workspace: u32,
        available: u32,
    },
}

/// WS281x wire time including the low reset interval after the longest lane.
pub fn classic_latch_micros(pixels: u32) -> u32 {
    pixels
        .saturating_mul(30)
        .saturating_add(CLASSIC_RESET_MICROS)
}

fn outputs(ports: &[u32], rate: core::num::NonZeroU32) -> Result<(), DeviceLimit> {
    if ports.len() > CLASSIC_PORTS as usize {
        return Err(DeviceLimit::Outputs {
            count: ports.len() as u32,
        });
    }
    let mut longest = 0;
    for (index, &bytes) in ports.iter().enumerate() {
        if bytes > CLASSIC_PIXELS_PER_PORT * 3 || bytes % 3 != 0 {
            return Err(DeviceLimit::Port {
                index: index as u32,
                bytes,
            });
        }
        longest = longest.max(bytes / 3);
    }
    // WS2812B-V5 at 800 kbit/s uses 30 us per RGB pixel. Reserve
    // 300 us between frames for reset, including at the shortest lane.
    let maximum = 1_000_000 / classic_latch_micros(longest);
    if longest > 0 && rate.get() > maximum {
        return Err(DeviceLimit::Rate {
            requested: rate.get(),
            maximum,
        });
    }
    Ok(())
}
const WORD: usize = size_of::<u32>();
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Header,
    Checksum,
    RowExtent(Row),
    Extent,
    Encoding,
    DataFlow,
    Storage,
    Control,
}

fn take(bytes: &mut &[u8]) -> Result<u32, Error> {
    let (head, rest) = bytes.split_first_chunk::<WORD>().ok_or(Error::Extent)?;
    *bytes = rest;
    Ok(u32::from_le_bytes(*head))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    rate: core::num::NonZeroU32,
    physical: Result<(), DeviceLimit>,
    pixels: u32,
    image: u32,
    workspace: u32,
    instructions: u32,
    data_start: u32,
    resources_start: u32,
    patch_start: u32,
    packed: u32,
    state: u32,
    tables: u32,
    entry_start: u32,
}

pub struct Workspace<'a> {
    pub stack: Stack<'a>,
    pub raster: Raster<'a>,
    pub packed: &'a mut [u32],
    pub state: &'a mut [u32],
    pub tables: &'a mut [u32],
}
impl Layout {
    pub fn rate(self) -> core::num::NonZeroU32 {
        self.rate
    }
    pub fn check_classic(self) -> Result<(), DeviceLimit> {
        self.physical?;
        if self.required() > CLASSIC_REGION {
            return Err(DeviceLimit::Memory {
                parts: self.parts(),
                image: self.image,
                workspace: self.workspace,
                available: CLASSIC_REGION,
            });
        }
        Ok(())
    }
    pub fn image_bytes(self) -> u32 {
        self.image
    }
    pub fn workspace_bytes(self) -> u32 {
        self.workspace
    }
    pub fn required(self) -> u32 {
        self.image + self.workspace
    }
    pub fn workspace_words(self) -> usize {
        self.workspace as usize / WORD
    }
    pub fn regions(self, storage: &mut [u32]) -> Result<Workspace<'_>, Error> {
        let region = storage
            .get_mut(..self.workspace_words())
            .ok_or(Error::Storage)?;
        let (output, data) = region.split_at_mut(self.pixels as usize * 3);
        let (packed, data) = data.split_at_mut(self.packed.div_ceil(4) as usize);
        let (state, data) = data.split_at_mut(self.state as usize);
        let (tables, data) = data.split_at_mut(self.tables as usize);
        Ok(Workspace {
            tables,
            stack: Stack { data, cursor: 0 },
            raster: Raster(output),
            packed,
            state,
        })
    }
    fn header(self) -> [u32; HEADER - 1] {
        [
            MAGIC,
            FORMAT,
            self.image,
            self.workspace,
            self.pixels,
            (HEADER * WORD) as u32,
            self.instructions,
            self.rate.get(),
        ]
    }
}

/// Each operand lives from its definition to the instruction which pops it.
/// The high water mark includes all simultaneous operands, even across calls.
pub struct LayoutBuilder {
    rate: core::num::NonZeroU32,
    pixels: u32,
    bytes: u32,
    count: u32,
    live: Vec<Slot>,
    columns: Vec<Kind>,
    mapping: Option<u32>,
    directory: patch::Directory,
    resources: sample::Resources,
    schema: live::Schema,
    procedure: Option<(u32, Kind)>,
    functions: alloc::collections::BTreeMap<u32, (Kind, Kind, u32)>,
    tables: table::Tables,
    words: u32,
    peak: u32,
    painted: bool,
    block_start: u32,
    scratch: u32,
    strip: Option<Width>,
    regions: Vec<Region>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Value(Kind),
    Building(Row),
    Ready(Row),
}
impl Slot {
    fn words(self) -> u32 {
        match self {
            Self::Value(k) => words(k) as u32,
            Self::Building(r) | Self::Ready(r) => r.storage().expect("checked row"),
        }
    }
}

enum Region {
    Tabulation(usize, Row),
    Seek(usize),
    Loop(usize, usize, u32),
    Then(usize),
    Else(usize, Vec<Slot>),
}
impl LayoutBuilder {
    pub fn position(&self) -> u32 {
        self.bytes - (HEADER * WORD) as u32
    }
    pub fn state_words(&self) -> u32 {
        self.schema.words
    }
    pub fn stack_words(&self) -> u32 {
        // A retained entry always begins with an empty stack, including
        // when its first operand saves the cursor before emitting any code.
        if self.painted { 0 } else { self.words }
    }
    // A fixed stage can read geometry only after an explicit seek.
    // The parent must exist even if a malformed seek selects no lane.
    fn require_column(&mut self, index: u32, kind: Kind) -> Result<(), Error> {
        if index as usize == self.columns.len() {
            self.columns.push(kind);
        }
        if self.columns.get(index as usize) != Some(&kind) {
            return Err(Error::DataFlow);
        }
        Ok(())
    }

    fn has_pixel(&self) -> bool {
        self.strip.is_some()
            || matches!(
                self.tables.pending,
                Some((
                    Scan {
                        span: Span::Fixtures { .. } | Span::Pixels { .. },
                        ..
                    },
                    _
                ))
            )
            || (self.pixels > 0
                && self.tables.pending.is_some()
                && self.regions.iter().any(|r| matches!(r, Region::Seek(_))))
    }
    fn floor(&self) -> usize {
        match self.regions.last() {
            Some(
                Region::Tabulation(n, _)
                | Region::Seek(n)
                | Region::Loop(n, _, _)
                | Region::Then(n)
                | Region::Else(n, _),
            ) => *n,
            None if self.procedure.is_some() => 1,
            None => {
                if matches!(self.tables.pending, Some((_, Phase::Step))) {
                    1 + self.tables.signature.len()
                } else {
                    0
                }
            }
        }
    }
    fn suffix(&self, mut words: u32) -> Result<usize, Error> {
        let mut i = self.live.len();
        while words != 0 {
            if i == self.floor() {
                return Err(Error::DataFlow);
            }
            i -= 1;
            words = words
                .checked_sub(self.live[i].words())
                .ok_or(Error::DataFlow)?;
        }
        Ok(i)
    }
    fn slot(&self, offset: u32) -> Option<Slot> {
        let mut cursor = 0;
        self.live.iter().copied().find(|s| {
            let found = cursor == offset;
            cursor += s.words();
            found
        })
    }
    fn consume(&mut self, kinds: &[Kind]) -> Result<(), Error> {
        if !self.live[self.floor()..]
            .iter()
            .rev()
            .take(kinds.len())
            .copied()
            .eq(kinds.iter().rev().copied().map(Slot::Value))
        {
            return Err(Error::DataFlow);
        }
        self.live.truncate(self.live.len() - kinds.len());
        for &kind in kinds {
            self.words -= instruction::words(kind) as u32;
        }
        Ok(())
    }

    pub fn new(pixels: u32, rate: core::num::NonZeroU32) -> Self {
        Self {
            rate,
            pixels,
            bytes: (HEADER * WORD) as u32,
            count: 0,
            live: vec![],
            columns: vec![],
            mapping: None,
            directory: patch::Directory::default(),
            resources: sample::Resources::default(),
            schema: live::Schema::default(),
            procedure: None,
            functions: alloc::collections::BTreeMap::new(),
            tables: table::Tables::default(),
            words: 0,
            peak: 0,
            painted: false,
            block_start: 0,
            scratch: 0,
            strip: None,
            regions: vec![],
        }
    }
    pub fn push(&mut self, inst: Instruction) -> Result<(), Error> {
        if self.painted {
            if self.directory.bytes != 0 {
                return Err(Error::Control);
            }
            self.words = 0;
            self.live.clear();
            self.strip = None;
            self.painted = false;
            self.functions.clear();
            self.tables.finished.clear();
            self.tables.size = 0;
            self.block_start = self.count;
            self.peak = 0;
        }
        // Between clip bodies the layer only admits timed gates and its
        // terminator. No value or open control region crosses a gate.
        if matches!(self.tables.pending, Some((_, Phase::Layer)))
            && !matches!(inst, Instruction::BeginClip(..) | Instruction::FinishLayer)
        {
            return Err(Error::Control);
        }
        // Static leaf calls cannot re-enter a procedure or access an
        // enclosing block. Only completed earlier declarations are callable.
        if self.procedure.is_some()
            && !matches!(
                inst,
                Instruction::Return(_)
                    | Instruction::Local(..)
                    | Instruction::Load(_)
                    | Instruction::Apply(_)
                    | Instruction::Repeat(_)
                    | Instruction::Pick { .. }
                    | Instruction::Branch
                    | Instruction::Otherwise
                    | Instruction::Join
                    | Instruction::Fold(_)
                    | Instruction::Next(_)
            )
        {
            return Err(Error::Control);
        }
        let result = match inst {
            Instruction::Function(input) => {
                if self.count != self.block_start || self.tables.pending.is_some() {
                    return Err(Error::Control);
                }
                self.procedure = Some((self.position(), input));
                Some(input)
            }
            Instruction::Return(output) => {
                let Some((pc, input)) = self.procedure.take() else {
                    return Err(Error::Control);
                };
                if !self.regions.is_empty()
                    || self.live != [Slot::Value(input), Slot::Value(output)]
                {
                    return Err(Error::DataFlow);
                }
                self.functions.insert(pc, (input, output, self.peak));
                self.live.clear();
                self.words = 0;
                self.peak = 0;
                self.block_start = self.count + 1;
                None
            }
            Instruction::Call(kind, pc) => {
                let &(input, output, peak) = self.functions.get(&pc).ok_or(Error::Control)?;
                if kind != input {
                    return Err(Error::DataFlow);
                }
                self.consume(&[input])?;
                self.peak = self
                    .peak
                    .max(self.words.checked_add(peak).ok_or(Error::Extent)?);
                Some(output)
            }
            Instruction::Setup(setup) => {
                if self.count != self.block_start
                    || self.scratch != 0
                    || !self.tables.finished.is_empty()
                    || !self.functions.is_empty()
                {
                    return Err(Error::Control);
                }
                self.schema.apply(setup)?;
                self.block_start += 1;
                None
            }
            Instruction::Inspect(q) => self.inspect(q)?,
            Instruction::Sense(slot, field) => {
                match field {
                    Sense::At => self.consume(&[Kind::Int])?,
                    Sense::Last => self.consume(&[Kind::Float])?,
                    _ => {}
                }
                Some(self.schema.sense(slot, field)?)
            }
            Instruction::Load(value) => Some(value.kind()),
            Instruction::Frame(..) => Some(Kind::Int),
            Instruction::Time(_) => Some(Kind::Float),
            Instruction::Active(start, d) | Instruction::Progress(start, d) => {
                if d.0 == 0 || start.checked_add(d).is_none() {
                    return Err(Error::Extent);
                }
                Some(if matches!(inst, Instruction::Active(..)) {
                    Kind::Bool
                } else {
                    Kind::Float
                })
            }
            Instruction::Strip(width) => {
                if self.count != self.block_start {
                    return Err(Error::Control);
                }
                self.strip = Some(width);
                None
            }
            Instruction::Pixel
            | Instruction::Index
            | Instruction::Count
            | Instruction::Fraction => {
                if !self.has_pixel() {
                    return Err(Error::Control);
                }
                Some(if matches!(inst, Instruction::Fraction) {
                    Kind::Float
                } else {
                    Kind::Int
                })
            }
            Instruction::Repeat(k) => {
                let inputs = k.inputs();
                if inputs.len() < 2 || !inputs.iter().all(|&kind| kind == inputs[0]) {
                    return Err(Error::DataFlow);
                }
                self.consume(&inputs[..1])?;
                Some(k.result())
            }
            Instruction::Apply(k) => {
                self.consume(k.inputs())?;
                Some(k.result())
            }
            Instruction::Stage(s) => {
                self.stage(s, Phase::Seed)?;
                None
            }
            Instruction::ClearLayer(scan) => {
                if scan.span != (Span::Pixels { lo: 0, hi: 0 })
                    || scan.width != words(Kind::Color) as u32
                {
                    return Err(Error::DataFlow);
                }
                self.stage(scan, Phase::Layer)?;
                None
            }
            Instruction::BeginClip(start, duration, mask) => {
                let Some((scan, Phase::Layer)) = self.tables.pending else {
                    return Err(Error::Control);
                };
                if duration.0 == 0 || start.checked_add(duration).is_none() {
                    return Err(Error::Extent);
                }
                if let Some(index) = mask {
                    self.require_column(index, Kind::Bool)?;
                }
                self.tables.pending = Some((scan, Phase::Clip));
                None
            }
            Instruction::EndClip => {
                let Some((scan, Phase::Clip)) = self.tables.pending else {
                    return Err(Error::Control);
                };
                if !self.regions.is_empty() {
                    return Err(Error::Control);
                }
                if self.live != [Slot::Value(Kind::Color)] {
                    return Err(Error::DataFlow);
                }
                self.live.clear();
                self.words = 0;
                self.tables.pending = Some((scan, Phase::Layer));
                None
            }
            Instruction::FinishLayer => {
                let Some((scan, Phase::Layer)) = self.tables.pending else {
                    return Err(Error::Control);
                };
                self.finish_stage(scan, vec![Slot::Value(Kind::Color)]);
                None
            }
            Instruction::Seed => {
                let Some((scan, Phase::Seed)) = self.tables.pending else {
                    return Err(Error::Control);
                };
                if !self.regions.is_empty() || self.words != scan.width {
                    return Err(Error::DataFlow);
                }
                self.tables.signature.clone_from(&self.live);
                self.live.insert(0, Slot::Value(Kind::Int));
                self.words = self.words.checked_add(1).ok_or(Error::Extent)?;
                self.peak = self.peak.max(self.words);
                self.tables.pending = Some((scan, Phase::Step));
                None
            }
            Instruction::Yield => {
                let Some((scan, Phase::Step)) = self.tables.pending else {
                    return Err(Error::Control);
                };
                let signature = core::mem::take(&mut self.tables.signature);
                if !self.regions.is_empty() || self.live[1 + signature.len()..] != signature {
                    return Err(Error::DataFlow);
                }
                self.finish_stage(scan, signature);
                None
            }
            Instruction::Fetch(s) => {
                if matches!(s.span, Span::Fixtures { .. } | Span::Pixels { .. })
                    && !self.has_pixel()
                {
                    return Err(Error::Control);
                }
                self.consume(&[Kind::Int])?;
                let (_, signature) = self
                    .tables
                    .finished
                    .iter()
                    .find(|(scan, _)| *scan == s)
                    .ok_or(Error::DataFlow)?;
                self.live.extend_from_slice(signature);
                self.words = self.words.checked_add(s.width).ok_or(Error::Extent)?;
                self.peak = self.peak.max(self.words);
                None
            }
            Instruction::FixturePixel(column) => {
                if !self.has_pixel() {
                    return Err(Error::Control);
                }
                self.mapping(column)?;
                self.consume(&[Kind::Int])?;
                Some(Kind::Int)
            }
            Instruction::Absolute | Instruction::Seek(_) => {
                if !self.has_pixel()
                    && !(inst == Instruction::Absolute
                        && self.tables.pending.is_some()
                        && self.pixels > 0)
                {
                    return Err(Error::Control);
                }
                if let Instruction::Seek(column) = inst {
                    self.mapping(column)?;
                }
                self.consume(&[Kind::Int])?;
                self.live.push(Slot::Value(Kind::Int));
                self.words += 1;
                self.regions.push(Region::Seek(self.live.len()));
                Some(Kind::Bool)
            }
            Instruction::Restore(width) => {
                let Some(&Region::Seek(base)) = self.regions.last() else {
                    return Err(Error::Control);
                };
                // Leave exactly the validated result suffix in place. No instruction
                // within the region may consume the saved coordinate below its floor.
                if self.suffix(width)? != base {
                    return Err(Error::DataFlow);
                }
                self.regions.pop();
                self.live.remove(base - 1);
                self.words -= 1;
                None
            }
            Instruction::Gather(index) | Instruction::Column(_, index) => {
                let kind = if let Instruction::Column(kind, _) = inst {
                    kind
                } else {
                    self.consume(&[Kind::Int])?;
                    Kind::Int
                };
                if (!self.has_pixel()
                    && !(matches!(inst, Instruction::Gather(_)) && self.tables.pending.is_some()))
                    || kind == Kind::Color
                {
                    return Err(Error::DataFlow);
                }
                self.require_column(index, kind)?;
                Some(kind)
            }
            Instruction::Local(k, offset) => {
                if self.slot(offset) != Some(Slot::Value(k)) {
                    return Err(Error::DataFlow);
                }
                Some(k)
            }
            Instruction::Tabulate(row) => {
                if row.hi > row.lo
                    && row
                        .storage()
                        .ok()
                        .and_then(|n| n.checked_mul(WORD as u32))
                        .is_none()
                {
                    return Err(Error::RowExtent(row));
                }
                self.words = self
                    .words
                    .checked_add(row.storage()?)
                    .and_then(|n| n.checked_add(1))
                    .ok_or(Error::Extent)?;
                self.peak = self.peak.max(self.words);
                self.live
                    .extend([Slot::Building(row), Slot::Value(Kind::Int)]);
                self.regions.push(Region::Tabulation(self.live.len(), row));
                None
            }
            Instruction::Append(row) => {
                let Some(Region::Tabulation(base, expected)) = self.regions.pop() else {
                    return Err(Error::Control);
                };
                if row != expected || self.live[base..] != [Slot::Value(row.kind)] {
                    return Err(Error::DataFlow);
                }
                self.live.truncate(base - 2);
                self.live.push(Slot::Ready(row));
                self.words -= 1 + words(row.kind) as u32;
                None
            }
            Instruction::CopyRow(row, offset) => {
                if self.slot(offset) != Some(Slot::Ready(row)) {
                    return Err(Error::DataFlow);
                }
                self.live.push(Slot::Ready(row));
                self.words = self
                    .words
                    .checked_add(row.storage()?)
                    .ok_or(Error::Extent)?;
                self.peak = self.peak.max(self.words);
                None
            }
            Instruction::Element(row, offset) => {
                self.consume(&[Kind::Int])?;
                if self.slot(offset) != Some(Slot::Ready(row)) {
                    return Err(Error::DataFlow);
                }
                Some(row.kind)
            }
            Instruction::Pick {
                total,
                offset,
                width,
            } => {
                let start = self.suffix(total)?;
                let a = self.suffix(total.checked_sub(offset).ok_or(Error::DataFlow)?)?;
                let b = self.suffix(
                    total
                        .checked_sub(offset)
                        .and_then(|v| v.checked_sub(width))
                        .ok_or(Error::DataFlow)?,
                )?;
                self.live.copy_within(a..b, start);
                self.live.truncate(start + (b - a));
                self.words -= total - width;
                None
            }
            Instruction::Fold(n) => {
                if n > u32::MAX >> 8 {
                    return Err(Error::Extent);
                }
                let start = self.suffix(n)?;
                if !self.live[self.floor()..start]
                    .ends_with(&[Slot::Value(Kind::Int), Slot::Value(Kind::Int)])
                {
                    return Err(Error::DataFlow);
                }
                self.regions.push(Region::Loop(self.live.len(), start, n));
                None
            }
            Instruction::Next(n) => {
                let Some(Region::Loop(base, start, width)) = self.regions.pop() else {
                    return Err(Error::Control);
                };
                if n != width || self.live[start..base] != self.live[base..] {
                    return Err(Error::DataFlow);
                }
                self.live.truncate(base);
                self.live.drain(start - 2..start);
                self.words -= 2 + n;
                None
            }
            Instruction::Branch => {
                self.consume(&[Kind::Bool])?;
                self.regions.push(Region::Then(self.live.len()));
                None
            }
            Instruction::Otherwise => {
                let Some(Region::Then(base)) = self.regions.pop() else {
                    return Err(Error::Control);
                };
                let kind = self.live[base..].to_vec();
                self.live.truncate(base);
                self.words -= kind.iter().map(|v| v.words()).sum::<u32>();
                self.regions.push(Region::Else(base, kind));
                None
            }
            Instruction::Join => {
                let Some(Region::Else(base, k)) = self.regions.pop() else {
                    return Err(Error::Control);
                };
                if self.live[base..] != k {
                    return Err(Error::DataFlow);
                }
                None
            }
            Instruction::Paint(_) | Instruction::Store => {
                if self.tables.pending.is_some() {
                    return Err(Error::Control);
                }
                if self.strip.is_some() != matches!(inst, Instruction::Store) {
                    return Err(Error::Control);
                }
                if !self.regions.is_empty() {
                    return Err(Error::Control);
                }
                if self.live != [Slot::Value(Kind::Color)] {
                    return Err(Error::DataFlow);
                }
                let scratch = if let Some(width) = self.strip {
                    self.peak
                        .checked_add(instruction::CONTROL_WORDS)
                        .and_then(|n| n.checked_mul(width.lanes()))
                        .ok_or(Error::Extent)?
                } else {
                    self.peak
                };
                self.scratch = self.scratch.max(scratch);
                self.painted = true;
                None
            }
        };
        if let Some(kind) = result {
            self.words = self
                .words
                .checked_add(instruction::words(kind) as u32)
                .ok_or(Error::Extent)?;
            self.peak = self.peak.max(self.words);
            self.live.push(Slot::Value(kind));
        }
        let mut size = 0;
        inst.words(|_| size += WORD as u32);
        self.bytes = self.bytes.checked_add(size).ok_or(Error::Extent)?;
        if matches!(inst, Instruction::Setup(_)) {
            self.schema.end = self.bytes - (HEADER * WORD) as u32;
        }
        self.count += 1;
        Ok(())
    }
    // Prefixes can only increase this bound. While an entry is open,
    // its scalar high-water mark is already a lower bound on strip storage.
    fn workspace_bytes(&self) -> Result<u32, Error> {
        // A function declaration needs no workspace until a call takes
        // its frame into account along with the caller's live operands.
        let peak = if self.procedure.is_some() {
            self.scratch
        } else {
            self.scratch.max(self.peak)
        };
        self.pixels
            .checked_mul(3)
            .and_then(|n| n.checked_add(peak))
            .and_then(|n| n.checked_add(self.schema.words))
            .and_then(|n| n.checked_add(self.tables.peak))
            .and_then(|n| n.checked_add(self.directory.packed.div_ceil(4)))
            .and_then(|n| n.checked_mul(WORD as u32))
            .ok_or(Error::Extent)
    }
    pub fn finish(self) -> Result<Layout, Error> {
        if !self.painted {
            return Err(Error::DataFlow);
        }
        let workspace = self.workspace_bytes()?;
        let resources_start = (self.columns.len() as u32)
            .checked_mul(self.pixels)
            .and_then(|n| n.checked_mul(WORD as u32))
            .and_then(|n| self.bytes.checked_add(n))
            .ok_or(Error::Extent)?;
        let patch_start = resources_start
            .checked_add(
                self.resources
                    .words
                    .checked_mul(WORD as u32)
                    .ok_or(Error::Extent)?,
            )
            .ok_or(Error::Extent)?;
        let image = patch_start
            .checked_add(self.directory.bytes)
            .ok_or(Error::Extent)?;
        image.checked_add(workspace).ok_or(Error::Extent)?;
        Ok(Layout {
            rate: self.rate,
            physical: outputs(&self.directory.ports, self.rate),
            pixels: self.pixels,
            image,
            data_start: self.bytes,
            resources_start,
            patch_start,
            packed: self.directory.packed,
            state: self.schema.words,
            tables: self.tables.peak,
            entry_start: self.schema.end,
            workspace,
            instructions: self.count,
        })
    }
}

/// Only the selected plan constructs an encoder.
pub struct Encoder {
    bytes: Vec<u8>,
    expected: Layout,
    links: Vec<usize>,
}

impl Encoder {
    pub fn new(layout: Layout) -> Self {
        let mut bytes = Vec::with_capacity(layout.image as usize);
        for word in layout.header() {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.extend_from_slice(&[0; WORD]);
        Self {
            bytes,
            expected: layout,
            links: vec![],
        }
    }
    pub fn push(&mut self, inst: Instruction) {
        inst.words(|word| self.bytes.extend_from_slice(&word.to_le_bytes()));
        let end = self.bytes.len();
        // The final word of each structured opener is a relative byte span.
        // Backpatch only during the winning emission. Admission reconstructs
        // boundaries from nesting without trusting these spans.
        if matches!(
            inst,
            Instruction::Append(_)
                | Instruction::Next(_)
                | Instruction::Otherwise
                | Instruction::Join
                | Instruction::EndClip
        ) && let Some(start) = self.links.pop()
        {
            let span = ((end - start) as u32).to_le_bytes();
            self.bytes[start - WORD..start].copy_from_slice(&span);
            if matches!(inst, Instruction::Next(_) | Instruction::Append(_)) {
                self.bytes[end - WORD..end].copy_from_slice(&span);
            }
        }
        if matches!(
            inst,
            Instruction::Tabulate(_)
                | Instruction::Fold(_)
                | Instruction::Branch
                | Instruction::Otherwise
                | Instruction::BeginClip(..)
        ) {
            self.links.push(end);
        }
    }
    /// Append one typed column after the complete instruction block.
    pub fn column(
        &mut self,
        kind: Kind,
        values: impl ExactSizeIterator<Item = Scalar>,
    ) -> Result<(), Error> {
        if values.len() != self.expected.pixels as usize || kind == Kind::Color {
            return Err(Error::Extent);
        }
        for value in values {
            if value.kind() != kind {
                return Err(Error::DataFlow);
            }
            instruction::write(value, |word| {
                self.bytes.extend_from_slice(&word.to_le_bytes())
            });
        }
        Ok(())
    }
    pub fn finish(mut self) -> Result<Executable<Vec<u8>>, Error> {
        if self.bytes.len() != self.expected.image as usize {
            return Err(Error::Extent);
        }
        let sum = checksum(&self.bytes);
        self.bytes[(HEADER - 1) * WORD..HEADER * WORD].copy_from_slice(&sum.to_le_bytes());
        let layout = admit(&self.bytes)?;
        if layout != self.expected {
            return Err(Error::Extent);
        }
        Ok(Executable {
            bytes: self.bytes,
            layout,
        })
    }
}

fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = crc32fast::Hasher::new();
    crc.update(&bytes[..(HEADER - 1) * WORD]);
    crc.update(&bytes[HEADER * WORD..]);
    crc.finalize()
}

fn admit(bytes: &[u8]) -> Result<Layout, Error> {
    let mut input = bytes;
    let mut header = [0; HEADER - 1];
    for field in &mut header {
        *field = take(&mut input)?;
    }
    let sum = take(&mut input)?;
    if header[0] != MAGIC
        || header[1] != FORMAT
        || header[2] as usize != bytes.len()
        || header[5] as usize != HEADER * WORD
    {
        return Err(Error::Header);
    }
    if checksum(bytes) != sum {
        return Err(Error::Checksum);
    }
    header[2].checked_add(header[3]).ok_or(Error::Extent)?;
    let mut builder = LayoutBuilder::new(
        header[4],
        core::num::NonZeroU32::new(header[7]).ok_or(Error::Header)?,
    );
    let mut links = Vec::new();
    for _ in 0..header[6] {
        let (inst, span) = Instruction::decode(&mut input)?;
        builder.push(inst)?;
        // Layout derives the unique size from the decoded instruction.
        // Reject redundant extension words before admitting a forged PC.
        if builder.bytes as usize != bytes.len() - input.len() {
            return Err(Error::Encoding);
        }
        // A short Fetch can expand into many simultaneous operands. Stop
        // before a forged sequence grows verifier state past the image claim.
        if builder.workspace_bytes()? > header[3] {
            return Err(Error::Extent);
        }
        if matches!(
            inst,
            Instruction::Append(_)
                | Instruction::Next(_)
                | Instruction::Otherwise
                | Instruction::Join
                | Instruction::EndClip
        ) {
            let (start, declared): (usize, u32) = links.pop().ok_or(Error::Control)?;
            if start - input.len() != declared as usize
                || (matches!(inst, Instruction::Next(_) | Instruction::Append(_))
                    && declared != span)
            {
                return Err(Error::Control);
            }
        }
        if matches!(
            inst,
            Instruction::Tabulate(_)
                | Instruction::Fold(_)
                | Instruction::Branch
                | Instruction::Otherwise
                | Instruction::BeginClip(..)
        ) {
            links.push((input.len(), span));
        }
    }
    let resources = input;
    for &kind in &builder.columns {
        for _ in 0..header[4] {
            instruction::read(kind, || take(&mut input))?;
        }
    }
    if let Some(column) = builder.mapping {
        let n = header[4] as usize;
        let table = &resources[column as usize * n * WORD..][..4 * n * WORD];
        table::validate(table, n, builder.tables.groups)?;
    }
    builder.resources.admit(&mut input)?;
    patch::admit(&mut builder, input)?;
    let layout = builder.finish()?;
    if header != layout.header() {
        return Err(Error::Extent);
    }
    Ok(layout)
}

/// Admission retains stable bytes for the lifetime of every borrowed player.
/// An arbitrary byte provider could change its answer after validation.
///
/// ```compile_fail
/// use donder_machine::Executable;
/// use core::cell::Cell;
/// struct Changing(Vec<u8>, Cell<bool>);
/// impl AsRef<[u8]> for Changing {
///     fn as_ref(&self) -> &[u8] {
///         if self.1.replace(true) { &[] } else { &self.0 }
///     }
/// }
/// let _ = Executable::from_bytes(Changing(Vec::new(), Cell::new(false)));
/// ```
#[derive(Debug)]
pub struct Executable<B> {
    bytes: B,
    layout: Layout,
}

impl<'a> Executable<&'a [u8]> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, Error> {
        Self::from_bytes(bytes)
    }
}

impl Executable<Vec<u8>> {
    pub fn owned(bytes: Vec<u8>) -> Result<Self, Error> {
        Self::from_bytes(bytes)
    }
}

#[cfg(target_has_atomic = "ptr")]
impl Executable<alloc::sync::Arc<[u8]>> {
    pub fn shared(bytes: alloc::sync::Arc<[u8]>) -> Result<Self, Error> {
        Self::from_bytes(bytes)
    }
}

impl<B: AsRef<[u8]>> Executable<B> {
    fn from_bytes(bytes: B) -> Result<Self, Error> {
        let layout = admit(bytes.as_ref())?;
        Ok(Self { bytes, layout })
    }

    /// Share an immutable admitted image between independent players.
    pub fn borrowed(&self) -> Executable<&[u8]> {
        Executable {
            bytes: self.bytes(),
            layout: self.layout,
        }
    }
    /// The image checksum, verified by admission. Pair it with the length
    /// when identifying an image across a device connection.
    pub fn identity(&self) -> u32 {
        let end = HEADER * WORD;
        u32::from_le_bytes(self.bytes()[end - WORD..end].try_into().unwrap())
    }
    pub fn bytes(&self) -> &[u8] {
        self.bytes.as_ref()
    }
    pub fn layout(&self) -> Layout {
        self.layout
    }
    /// Entries have disjoint control flow and reuse the same peak storage.
    /// Entry zero is the show, then the individually retained observations.
    pub fn entry(&self, index: usize) -> Option<Instructions<'_>> {
        let mut code = self.instructions();
        code.pc = self.layout.entry_start as usize;
        for _ in 0..index {
            code.find(|i| matches!(i, Instruction::Store | Instruction::Paint(_)))?;
        }
        (code.pc < code.code.len()).then_some(code)
    }
    pub fn instructions(&self) -> Instructions<'_> {
        Instructions {
            code: &self.bytes()[HEADER * WORD..self.layout.data_start as usize],
            columns: &self.bytes()
                [self.layout.data_start as usize..self.layout.resources_start as usize],
            resources: &self.bytes()
                [self.layout.resources_start as usize..self.layout.patch_start as usize],
            pixels: self.layout.pixels as usize,
            pc: 0,
            span: 0,
        }
    }
}

/// A cursor over admitted instructions. Relative transfers can only land
/// at the matching region boundary established by the loader.
#[derive(Clone)]
pub struct Instructions<'a> {
    code: &'a [u8],
    columns: &'a [u8],
    resources: &'a [u8],
    pixels: usize,
    pc: usize,
    span: isize,
}
impl Iterator for Instructions<'_> {
    type Item = Instruction;
    fn next(&mut self) -> Option<Self::Item> {
        let mut rest = &self.code[self.pc..];
        if rest.is_empty() {
            return None;
        }
        let (inst, span) = Instruction::decode(&mut rest).expect("admitted instruction");
        self.pc = self.code.len() - rest.len();
        self.span = if matches!(inst, Instruction::Next(_) | Instruction::Append(_)) {
            -(span as isize)
        } else {
            span as isize
        };
        Some(inst)
    }
}
impl Instructions<'_> {
    /// Iterate a clip's admitted membership column in logical pixel order.
    /// Boolean words are canonical little-endian zero or one.
    pub fn members(&self, mask: Option<u32>) -> Option<impl Iterator<Item = usize> + '_> {
        let flags = if let Some(index) = mask {
            let bytes = self.pixels.checked_mul(WORD)?;
            let offset = (index as usize).checked_mul(bytes)?;
            Some(self.columns.get(offset..)?.get(..bytes)?)
        } else {
            None
        };
        Some((0..self.pixels).filter(move |&i| flags.is_none_or(|bytes| bytes[i * WORD] == 1)))
    }
    pub fn column(&self, kind: Kind, index: u32, pixel: usize) -> Option<Scalar> {
        if pixel >= self.pixels || kind == Kind::Color {
            return None;
        }
        let start = (index as usize)
            .checked_mul(self.pixels)?
            .checked_add(pixel)?
            .checked_mul(WORD)?;
        let mut data = self.columns.get(start..)?;
        instruction::read(kind, || take(&mut data)).ok()
    }
    pub fn locate(&self, column: u32, pixel: usize, index: i32) -> Option<usize> {
        let get = |c, p| match self.column(Kind::Int, c, p)? {
            Scalar::Int(v) => usize::try_from(v).ok(),
            _ => None,
        };
        let i = usize::try_from(index).ok()?;
        if i >= get(column.checked_add(1)?, pixel)? {
            return None;
        }
        get(column.checked_add(2)?, get(column, pixel)?.checked_add(i)?)
    }
    pub fn position(&self) -> u32 {
        self.pc as u32
    }
    pub fn resume(&self, pc: u32) -> Option<Self> {
        if pc as usize >= self.code.len() {
            return None;
        }
        Some(Self {
            code: self.code,
            columns: self.columns,
            resources: self.resources,
            pixels: self.pixels,
            pc: pc as usize,
            span: 0,
        })
    }
    pub fn transfer(&mut self) {
        self.pc = self
            .pc
            .checked_add_signed(self.span)
            .expect("admitted region");
        self.span = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::{Encoder, Error, HEADER, Instruction, LayoutBuilder, WORD, Width, admit, checksum};
    use donder_values::{Color, Scalar};

    #[test]
    fn admitted_bytes_are_stable_for_each_owner() {
        use super::Executable;
        let ops = [
            Instruction::Load(Scalar::Color(Color::BLACK)),
            Instruction::Paint(Width::One),
        ];
        let mut layout = LayoutBuilder::new(1, 40.try_into().unwrap());
        for op in ops {
            layout.push(op).unwrap();
        }
        let mut encoder = Encoder::new(layout.finish().unwrap());
        for op in ops {
            encoder.push(op);
        }
        let image = encoder.finish().unwrap();
        let bytes = image.bytes().to_vec();
        let owned = Executable::owned(bytes).unwrap();
        let borrowed = Executable::open(owned.bytes()).unwrap();
        assert_eq!(borrowed.identity(), image.identity());
        assert_eq!(borrowed.bytes().as_ptr(), owned.bytes().as_ptr());
        #[cfg(target_has_atomic = "ptr")]
        {
            let bytes = alloc::sync::Arc::<[u8]>::from(owned.bytes());
            let shared = Executable::shared(bytes.clone()).unwrap();
            assert_eq!(shared.bytes().as_ptr(), bytes.as_ptr());
            assert_eq!(shared.borrowed().identity(), image.identity());
        }
    }

    #[test]
    fn recomputed_crc_does_not_authorize_malformed_code() {
        use donder_values::Number;
        let ops = [
            Instruction::Load(Scalar::Color(Color([
                Number::ZERO,
                Number::new(1.),
                Number::ZERO,
            ]))),
            Instruction::Paint(Width::One),
        ];
        let mut layout = LayoutBuilder::new(3, 100.try_into().unwrap());
        for op in ops {
            layout.push(op).unwrap();
        }
        let mut encoder = Encoder::new(layout.finish().unwrap());
        for op in ops {
            encoder.push(op);
        }
        let image = encoder.finish().unwrap();
        for (i, word, reason) in [
            (3, 4, Error::Extent),
            (4, u32::MAX, Error::Extent),
            (6, 3, Error::Extent),
            (HEADER, 258, Error::DataFlow),
            (HEADER + 1, f32::INFINITY.to_bits(), Error::Encoding),
            (HEADER + 4, 0, Error::Encoding),
        ] {
            let mut bytes = image.bytes().to_vec();
            bytes[i * WORD..(i + 1) * WORD].copy_from_slice(&word.to_le_bytes());
            let sum = checksum(&bytes);
            bytes[(HEADER - 1) * WORD..HEADER * WORD].copy_from_slice(&sum.to_le_bytes());
            assert_eq!(admit(&bytes), Err(reason));
        }
    }

    #[test]
    fn reject_partial_rows_wrong_domains_and_forged_back_edges() {
        use super::Row;
        use donder_values::Kind;
        let row = Row {
            lo: -1,
            hi: 3,
            kind: Kind::Color,
        };
        let mut b = LayoutBuilder::new(1, 100.try_into().unwrap());
        b.push(Instruction::Tabulate(row)).unwrap();
        b.push(Instruction::Load(Scalar::Int(0))).unwrap();
        assert_eq!(b.push(Instruction::Element(row, 0)), Err(Error::DataFlow));
        let code = [
            Instruction::Tabulate(row),
            Instruction::Load(Scalar::Color(Color::BLACK)),
            Instruction::Append(row),
            Instruction::Load(Scalar::Int(i32::MIN)),
            Instruction::Element(row, 0),
            Instruction::Pick {
                total: 15,
                offset: 12,
                width: 3,
            },
            Instruction::Paint(Width::One),
        ];
        let mut b = LayoutBuilder::new(1, 100.try_into().unwrap());
        for op in code {
            b.push(op).unwrap();
        }
        let mut encoder = Encoder::new(b.finish().unwrap());
        for op in code {
            encoder.push(op);
        }
        let image = encoder.finish().unwrap();
        // Both link spans, update domain, element domain and source slot.
        for offset in [3, 8, 7, 13, 14] {
            let mut bytes = image.bytes().to_vec();
            bytes[(HEADER + offset) * WORD] ^= 1;
            let sum = checksum(&bytes);
            bytes[(HEADER - 1) * WORD..HEADER * WORD].copy_from_slice(&sum.to_le_bytes());
            assert!(admit(&bytes).is_err(), "accepted forged word {offset}");
        }
    }

    #[test]
    fn checks_both_loop_links_and_pins_live_outer_operands() {
        use Instruction::{Fold, Load, Local, Next, Paint};
        use donder_values::Kind;
        let ops = [
            Load(Scalar::Int(-1)),
            Load(Scalar::Int(1)),
            Load(Scalar::Color(Color::BLACK)),
            Fold(3),
            Local(Kind::Color, 2),
            Next(3),
            Paint(Width::One),
        ];
        let mut builder = LayoutBuilder::new(1, 100.try_into().unwrap());
        for inst in ops {
            builder.push(inst).unwrap();
        }
        let mut encoder = Encoder::new(builder.finish().unwrap());
        for inst in ops {
            encoder.push(inst);
        }
        let image = encoder.finish().unwrap();
        for offset in [4, 5, 7] {
            let mut bytes = image.bytes().to_vec();
            if offset == 5 {
                bytes[(HEADER + offset) * WORD + 1] ^= 16; // Local operand offset
            } else {
                bytes[(HEADER + offset) * WORD] ^= 4;
            }
            let sum = checksum(&bytes);
            bytes[(HEADER - 1) * WORD..HEADER * WORD].copy_from_slice(&sum.to_le_bytes());
            assert_eq!(
                admit(&bytes),
                Err(if offset == 5 {
                    Error::DataFlow
                } else {
                    Error::Control
                })
            );
        }
        let mut builder = LayoutBuilder::new(1, 100.try_into().unwrap());
        for inst in &ops[..4] {
            builder.push(*inst).unwrap();
        }
        let invert = super::Kernel::new(donder_values::Primitive::Invert, &[Kind::Color]).unwrap();
        assert_eq!(
            builder.push(Instruction::Apply(invert)),
            Err(Error::DataFlow)
        );
    }

    #[test]
    fn malformed_geometry_routes_and_tables() {
        use super::{Channels, Patch};
        use donder_values::Kind;
        let ops = [
            Instruction::Strip(Width::One),
            Instruction::Column(Kind::Bool, 0),
            Instruction::Branch,
            Instruction::Load(Scalar::Color(Color::BLACK)),
            Instruction::Otherwise,
            Instruction::Load(Scalar::Color(Color::BLACK)),
            Instruction::Join,
            Instruction::Store,
        ];
        let p = Patch {
            output: 0,
            offset: 0,
            count: 1,
            channels: Channels::Rgb([0, 1, 2]),
            dither: None,
            corrected: true,
        };
        let mut b = LayoutBuilder::new(1, 100.try_into().unwrap());
        for op in ops {
            b.push(op).unwrap();
        }
        b.port(3).unwrap();
        b.patch(p).unwrap();
        let l = b.finish().unwrap();
        let mut e = Encoder::new(l);
        for op in ops {
            e.push(op);
        }
        e.column(Kind::Bool, [Scalar::Bool(true)].into_iter())
            .unwrap();
        e.port(3);
        assert!(matches!(
            Encoder::new(l).patch(p, Some(&[0; 256]), [(1 << 29, 0)].into_iter()),
            Err(Error::Extent)
        ));
        e.patch(p, Some(&[0; 256]), [(0, 0)].into_iter()).unwrap();
        let image = e.finish().unwrap();
        let patch = l.patch_start as usize + 8;
        for (at, value) in [
            (l.data_start as usize, 2),
            (patch + 4, 1),
            (patch + 8, 1),
            (patch + 28, 0),
            (patch + 32, 1),
            (patch + 32 + 512, 1),
            (image.bytes().len() - WORD, 1 << 29), // Phase on an undithered route.
        ] {
            let mut bad = image.bytes().to_vec();
            bad[at..at + 4].copy_from_slice(&u32::to_le_bytes(value));
            let sum = checksum(&bad);
            bad[(HEADER - 1) * WORD..HEADER * WORD].copy_from_slice(&sum.to_le_bytes());
            assert!(admit(&bad).is_err(), "offset {at}");
        }
    }

    #[test]
    fn calls_require_a_complete_typed_body_and_preserve_live_operands() {
        use Instruction::{Call, Function, Load, Local, Paint, Return};
        use donder_values::Kind;
        let color = Kind::Color;
        let mut b = LayoutBuilder::new(1, 100.try_into().unwrap());
        assert_eq!(b.push(Call(color, 0)), Err(Error::Control));
        b.push(Function(color)).unwrap();
        assert_eq!(b.push(Call(color, 0)), Err(Error::Control));
        b.push(Local(color, 0)).unwrap();
        b.push(Return(color)).unwrap();
        b.push(Load(Scalar::Color(Color::BLACK))).unwrap();
        assert_eq!(b.push(Call(Kind::Int, 0)), Err(Error::DataFlow));
        assert_eq!(b.push(Call(color, 4)), Err(Error::Control));
        b.push(Call(color, 0)).unwrap();
        b.push(Paint(Width::One)).unwrap();
        assert_eq!(b.finish().unwrap().workspace_words(), 9);
        let unused = [
            Function(color),
            Local(color, 0),
            Return(color),
            Load(Scalar::Color(Color::BLACK)),
            Paint(Width::One),
        ];
        let mut b = LayoutBuilder::new(1, 100.try_into().unwrap());
        for inst in unused {
            b.push(inst).unwrap();
        }
        let layout = b.finish().unwrap();
        assert_eq!(layout.workspace_words(), 6);
        let mut encoder = Encoder::new(layout);
        for inst in unused {
            encoder.push(inst);
        }
        encoder.finish().unwrap();
    }

    #[test]
    fn opening_rechecks_voice_modes_allocation_and_event_targets() {
        use super::{CONTROL_WORDS, Command, Edge, Setup, VOICE_WORDS};
        use donder_values::Tick;
        let first = CONTROL_WORDS;
        let second = first + VOICE_WORDS;
        let third = second + VOICE_WORDS;
        let trigger = |target, command| {
            Instruction::Setup(Setup::On {
                source: 0,
                edge: Edge::Press,
                target,
                command,
            })
        };
        let pool = |slot| Instruction::Setup(Setup::Pool { slot, copies: 1 });
        let always = |slot| {
            Instruction::Setup(Setup::Always {
                slot,
                length: Tick(40),
            })
        };
        let play = |target, copies, axis| {
            trigger(
                target,
                Command::Play {
                    copies,
                    short: Tick(20),
                    long: Tick(50),
                    axis,
                },
            )
        };
        let valid = [
            Instruction::Setup(Setup::Control { slot: 0, id: 42 }),
            pool(first),
            pool(second),
            pool(third),
            always(first),
            always(second),
            play(third, 1, Some(0)),
            trigger(second, Command::Start(Tick(1))),
            trigger(third, Command::Stop),
            Instruction::Load(Scalar::Color(Color::BLACK)),
            Instruction::Paint(Width::One),
        ];
        let mut builder = LayoutBuilder::new(1, 100.try_into().unwrap());
        for op in valid {
            builder.push(op).unwrap();
        }
        let layout = builder.finish().unwrap();
        // Finish checks freshly checksummed input against independent admission.
        let open = |ops: [Instruction; 11]| {
            let mut e = Encoder::new(layout);
            for op in ops {
                e.push(op);
            }
            e.finish()
        };
        open(valid).unwrap();
        for (index, replacement) in [
            (2, pool(first + 1)),
            (5, always(first)),
            (5, always(third)),
            (6, play(first, 1, None)),
            (6, play(third, 2, None)),
            (6, play(third, 1, Some(first))),
            (7, trigger(third, Command::Toggle(Tick(1)))),
            (8, trigger(0, Command::Stop)),
        ] {
            let mut invalid = valid;
            invalid[index] = replacement;
            assert_eq!(
                open(invalid).unwrap_err(),
                Error::DataFlow,
                "{replacement:?}"
            );
        }
    }

    #[test]
    fn reject_aliased_scan_storage_wrong_payload_and_bad_restore_width() {
        use super::{Scan, Span};
        use donder_values::Kind;
        let scan = Scan {
            offset: 0,
            width: 1,
            span: Span::Pixels { lo: -2, hi: 1 },
        };
        let valid = [
            Instruction::Stage(scan),
            Instruction::Load(Scalar::Int(0)),
            Instruction::Seed,
            Instruction::Local(Kind::Int, 1),
            Instruction::Yield,
            Instruction::Strip(Width::Sixteen),
            Instruction::Load(Scalar::Int(2)),
            Instruction::Fetch(scan),
            Instruction::Absolute,
            Instruction::Branch,
            Instruction::Load(Scalar::Color(Color::BLACK)),
            Instruction::Otherwise,
            Instruction::Load(Scalar::Color(Color::BLACK)),
            Instruction::Join,
            Instruction::Restore(3),
            Instruction::Store,
        ];
        let mut builder = LayoutBuilder::new(17, 100.try_into().unwrap());
        for op in valid {
            builder.push(op).unwrap();
        }
        let layout = builder.finish().unwrap();
        let open = |ops: [Instruction; 16]| {
            let mut e = Encoder::new(layout);
            for op in ops {
                e.push(op);
            }
            e.finish()
        };
        open(valid).unwrap();
        for (index, replacement, expected) in [
            (
                0,
                Instruction::Stage(Scan { offset: 1, ..scan }),
                Error::Control,
            ),
            (
                0,
                Instruction::Stage(Scan { width: 2, ..scan }),
                Error::DataFlow,
            ),
            (
                0,
                Instruction::Stage(Scan {
                    span: Span::Pixels {
                        lo: i32::MIN,
                        hi: i32::MAX,
                    },
                    ..scan
                }),
                Error::Extent,
            ),
            (3, Instruction::Load(Scalar::Bool(false)), Error::DataFlow),
            (
                7,
                Instruction::Fetch(Scan { offset: 1, ..scan }),
                Error::DataFlow,
            ),
            (
                7,
                Instruction::Fetch(Scan {
                    span: Span::Fixed { lo: -2, hi: 1 },
                    ..scan
                }),
                Error::DataFlow,
            ),
            (14, Instruction::Restore(1), Error::DataFlow),
            (14, Instruction::Restore(4), Error::DataFlow),
        ] {
            let mut invalid = valid;
            invalid[index] = replacement;
            assert_eq!(open(invalid).unwrap_err(), expected, "{replacement:?}");
        }

        // An untrusted width claim must be rejected before decoding a
        // malformed body which could keep expanding the operand stack.
        let mut invalid = valid;
        invalid[0] = Instruction::Stage(Scan {
            width: 1000,
            ..scan
        });
        invalid[1] = Instruction::Local(Kind::Int, 0);
        assert_eq!(open(invalid).unwrap_err(), Error::Extent);
    }

    #[test]
    fn layers_admit_only_balanced_timed_color_bodies_and_exact_forward_links() {
        use super::{Scan, Span};
        use Instruction::{BeginClip, ClearLayer, EndClip, FinishLayer, Load};
        use donder_values::{Kind, Tick};
        let layer = Scan {
            offset: 0,
            width: 3,
            span: Span::Pixels { lo: 0, hi: 0 },
        };
        let clear = ClearLayer(layer);
        let begin = BeginClip(Tick(10), Tick(20), None);
        let color = Load(Scalar::Color(Color::BLACK));
        let build = |code: &[Instruction]| {
            let mut b = LayoutBuilder::new(2, 100.try_into().unwrap());
            for &op in code {
                b.push(op)?;
            }
            Ok::<_, Error>(b)
        };
        for bad in [
            Scan { offset: 1, ..layer },
            Scan { width: 1, ..layer },
            Scan {
                span: Span::Fixed { lo: 0, hi: 0 },
                ..layer
            },
            Scan {
                span: Span::Pixels { lo: 0, hi: 1 },
                ..layer
            },
        ] {
            assert!(build(&[ClearLayer(bad)]).is_err());
        }
        for bad in [
            &[begin][..],
            &[clear, EndClip],
            &[clear, color],
            &[clear, BeginClip(Tick(0), Tick(0), None)],
            &[clear, BeginClip(Tick(0), Tick(1), Some(1))],
            &[
                clear,
                BeginClip(Tick(0), Tick(1), Some(0)),
                Instruction::Column(Kind::Int, 0),
            ],
            &[clear, BeginClip(Tick(u32::MAX), Tick(1), None)],
            &[clear, begin, begin],
            &[clear, begin, color, FinishLayer],
            &[clear, begin, color, Instruction::Seed],
            &[
                clear,
                begin,
                Load(Scalar::Int(0)),
                Instruction::Fetch(layer),
            ],
            &[clear, begin, Instruction::Local(Kind::Color, 0)],
            &[clear, begin, Load(Scalar::Int(0)), EndClip],
            &[clear, begin, color, color, EndClip],
            &[
                clear,
                begin,
                Load(Scalar::Bool(true)),
                Instruction::Branch,
                color,
                EndClip,
            ],
            &[clear, begin, color, Instruction::Paint(Width::One)],
        ] {
            assert!(build(bad).is_err(), "accepted {bad:?}");
        }
        let mut b = build(&[clear, begin]).unwrap();
        let link = HEADER * WORD + b.position() as usize - WORD;
        let tail = [
            color,
            EndClip,
            FinishLayer,
            Instruction::Strip(Width::One),
            Load(Scalar::Int(0)),
            Instruction::Fetch(layer),
            Instruction::Store,
        ];
        for op in tail {
            b.push(op).unwrap();
        }
        let mut e = Encoder::new(b.finish().unwrap());
        for op in [clear, begin].into_iter().chain(tail) {
            e.push(op);
        }
        let image = e.finish().unwrap();
        for wrong in [0u32, WORD as u32, 3 * WORD as u32, u32::MAX] {
            let mut bytes = image.bytes().to_vec();
            bytes[link..link + WORD].copy_from_slice(&wrong.to_le_bytes());
            let sum = checksum(&bytes);
            bytes[(HEADER - 1) * WORD..HEADER * WORD].copy_from_slice(&sum.to_le_bytes());
            assert_eq!(admit(&bytes), Err(Error::Control));
        }
    }

    #[test]
    fn malformed_resource_payloads_rejected_independently_of_checksum() {
        use super::{Mix, Origin, Pack, Query, Read, Source};
        use donder_values::{Number, Tick};
        let access = Query {
            operation: Read::GradientAt,
            source: Source::Data {
                offset: 0,
                words: 10,
            },
            origin: Origin::Timed(Tick(0), Tick(1)),
        };
        let ops = [
            Instruction::Load(Scalar::Float(Number::ZERO)),
            Instruction::Inspect(access),
            Instruction::Paint(Width::One),
        ];
        let mut b = LayoutBuilder::new(1, 100.try_into().unwrap());
        for op in ops {
            b.push(op).unwrap()
        }
        let layout = b.finish().unwrap();
        let mut encoder = Encoder::new(layout);
        for op in ops {
            encoder.push(op)
        }
        Pack::encoding(&mut encoder)
            .gradient(
                Mix::LinearRgb,
                2,
                [(0.25, [0.; 3]), (1., [1.; 3])].into_iter(),
            )
            .unwrap();
        let image = encoder.finish().unwrap();
        for (index, value) in [
            (0, 3),
            (1, 3),
            (2, (-1f32).to_bits()),
            (3, f32::INFINITY.to_bits()),
            (6, 0), // Descending relative to the first stop.
        ] {
            let mut bytes = image.bytes().to_vec();
            let start = layout.resources_start as usize + index * WORD;
            bytes[start..start + WORD].copy_from_slice(&value.to_le_bytes());
            let sum = checksum(&bytes);
            bytes[(HEADER - 1) * WORD..HEADER * WORD].copy_from_slice(&sum.to_le_bytes());
            assert!(admit(&bytes).is_err());
        }
        let mut b = LayoutBuilder::new(1, 100.try_into().unwrap());
        b.push(ops[0]).unwrap();
        b.push(ops[1]).unwrap();
        b.push(ops[0]).unwrap();
        for source in [
            Source::Data {
                offset: 1,
                words: 10,
            },
            Source::Data {
                offset: 0,
                words: 8,
            },
            Source::Data {
                offset: 0,
                words: 0,
            },
        ] {
            assert_eq!(
                b.push(Instruction::Inspect(Query { source, ..access })),
                Err(Error::DataFlow)
            );
        }
    }
}
