//! Stack operands are in source order. Kernels consume all inputs before
//! overwriting their slots. Only the machine assigns their word widths.
use crate::{Error, take};
use donder_values::Tick;
use donder_values::{Color, Kind, Number, Primitive, Scalar};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Width {
    One,
    Sixteen,
}
impl Width {
    pub const fn lanes(self) -> u32 {
        match self {
            Self::One => 1,
            Self::Sixteen => 16,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Kernel(usize);

impl Kernel {
    pub fn new(p: Primitive, args: &[Kind]) -> Result<Self, Error> {
        Primitive::SIGNATURES
            .iter()
            .position(|item| *item == (p, args))
            .map(Self)
            .ok_or(Error::Encoding)
    }
    pub fn inputs(self) -> &'static [Kind] {
        Primitive::SIGNATURES[self.0].1
    }
    pub fn primitive(self) -> Primitive {
        Primitive::SIGNATURES[self.0].0
    }
    pub fn result(self) -> Kind {
        self.primitive()
            .result(self.inputs())
            .expect("declared overload")
    }
}

/// A nonempty signed range of homogeneous values. Its entire extent is
/// one indivisible typed operand, independent of the number of cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct Row {
    pub lo: i32,
    pub hi: i32,
    pub kind: Kind,
}
impl Row {
    pub fn storage(self) -> Result<u32, Error> {
        if self.lo >= self.hi {
            return Err(Error::Extent);
        }
        self.hi
            .abs_diff(self.lo)
            .checked_mul(words(self.kind) as u32)
            .ok_or(Error::Extent)
    }
    fn cell(self, index: i32) -> usize {
        index.clamp(self.lo, self.hi - 1).abs_diff(self.lo) as usize * words(self.kind)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Instruction {
    Setup(crate::Setup),
    Inspect(crate::Query),
    Sense(u32, crate::Sense),
    Function(Kind),
    Return(Kind),
    Call(Kind, u32),
    Load(Scalar),
    Time(Tick),
    Frame(Tick, core::num::NonZeroU32),
    Active(Tick, Tick),
    Progress(Tick, Tick),
    Strip(Width),
    Index,
    Fraction,
    Count,
    Store,
    Apply(Kernel),
    Repeat(Kernel),
    Paint(Width),
    Local(Kind, u32),
    Column(Kind, u32),
    Seek(u32),
    Absolute,
    Pixel,
    Gather(u32),
    FixturePixel(u32),
    Stage(crate::Scan),
    ClearLayer(crate::Scan),
    /// Optional Boolean column restricts the pass to its original target.
    BeginClip(Tick, Tick, Option<u32>),
    EndClip,
    FinishLayer,
    Seed,
    Yield,
    Fetch(crate::Scan),
    Restore(u32),
    Tabulate(Row),
    Append(Row),
    Element(Row, u32),
    CopyRow(Row, u32),
    Fold(u32),
    Pick {
        total: u32,
        offset: u32,
        width: u32,
    },
    Next(u32),
    Branch,
    Otherwise,
    Join,
}

const COLOR: u32 = 1;
const PAINT: u32 = 2;
const FLOAT: u32 = 3;
const INT: u32 = 4;
const BOOL: u32 = 5;
const TIME: u32 = 6;
const APPLY: u32 = 7;
const LOCAL: u32 = 8;
const FOLD: u32 = 9;
const NEXT: u32 = 10;
const BRANCH: u32 = 11;
const OTHERWISE: u32 = 12;
const JOIN: u32 = 13;
const STRIP: u32 = 14;
const INDEX: u32 = 15;
const FRACTION: u32 = 16;
const COUNT: u32 = 17;
const STORE: u32 = 18;
const REPEAT: u32 = 19;
const ACTIVE: u32 = 20;
const PROGRESS: u32 = 21;
const COLUMN: u32 = 22;
const FRAME: u32 = 23;
const SETUP: u32 = 24;
const SENSE: u32 = 25;
const SEEK: u32 = 26;
const RESTORE: u32 = 27;
const PICK: u32 = 28;
const STAGE: u32 = 29;
const SEED: u32 = 30;
const YIELD: u32 = 31;
const FETCH: u32 = 32;
const FUNCTION: u32 = 33;
const RETURN: u32 = 34;
const CALL: u32 = 35;
const ABSOLUTE: u32 = 36;
const PIXEL: u32 = 37;
const GATHER: u32 = 38;
const FIXTURE_PIXEL: u32 = 39;
const TABULATE: u32 = 40;
const APPEND: u32 = 41;
const ELEMENT: u32 = 42;
const COPY_ROW: u32 = 43;
const INSPECT: u32 = 44;
const SHORT_INT: u32 = 45;
const SHORT_FLOAT: u32 = 46;
const SHORT_GRAY: u32 = 47;
const SHORT_PICK: u32 = 48;
const CLEAR_LAYER: u32 = 49;
const BEGIN_CLIP: u32 = 50;
const END_CLIP: u32 = 51;
const FINISH_LAYER: u32 = 52;
const TARGET_CLIP: u32 = 53;
const TYPES: [Kind; 4] = [Kind::Int, Kind::Float, Kind::Bool, Kind::Color];
fn typed(tag: u32, k: Kind) -> u32 {
    tag | ((TYPES
        .iter()
        .position(|kind| *kind == k)
        .expect("scalar kind") as u32)
        << 8)
}

// All ones in the remaining high bits escapes to a full-width operand.
// The caller owns the low bits (opcode, optional scalar kind or query fields).
pub(super) fn operand(prefix: u32, shift: u32, value: u32, mut word: impl FnMut(u32)) {
    let escape = u32::MAX >> shift;
    word(prefix | (value.min(escape) << shift));
    if value >= escape {
        word(value);
    }
}

pub(super) fn extended(
    header: u32,
    shift: u32,
    next: impl FnOnce() -> Result<u32, Error>,
) -> Result<u32, Error> {
    let value = header >> shift;
    if value == u32::MAX >> shift {
        next()
    } else {
        Ok(value)
    }
}

pub fn words(kind: Kind) -> usize {
    match kind {
        Kind::Color => 3,
        Kind::Bool | Kind::Float | Kind::Int => 1,
    }
}

fn bits(n: Number) -> u32 {
    n.get().unwrap_or(f32::NAN).to_bits()
}

pub(super) fn write(value: Scalar, mut word: impl FnMut(u32)) {
    match value {
        Scalar::Int(i) => word(i as u32),
        Scalar::Float(n) => word(bits(n)),
        Scalar::Bool(b) => word(u32::from(b)),
        Scalar::Color(c) => {
            for n in c.0 {
                word(bits(n))
            }
        }
    }
}

pub(super) fn read(
    kind: Kind,
    mut word: impl FnMut() -> Result<u32, Error>,
) -> Result<Scalar, Error> {
    fn number(b: u32) -> Result<Number, Error> {
        let n = Number::new(f32::from_bits(b));
        if bits(n) != b {
            return Err(Error::Encoding);
        }
        Ok(n)
    }
    Ok(match kind {
        Kind::Color => Scalar::Color(Color([
            number(word()?)?,
            number(word()?)?,
            number(word()?)?,
        ])),
        Kind::Float => Scalar::Float(number(word()?)?),
        Kind::Int => Scalar::Int(word()? as i32),
        Kind::Bool => Scalar::Bool(match word()? {
            0 => false,
            1 => true,
            _ => return Err(Error::Encoding),
        }),
    })
}

impl Instruction {
    pub(super) fn words(self, mut word: impl FnMut(u32)) {
        match self {
            Self::Inspect(q) => q.words(INSPECT, word),
            Self::Setup(s) => {
                word(SETUP);
                s.words(word)
            }
            Self::Sense(slot, field) => {
                word(SENSE);
                word(slot);
                field.words(word)
            }
            Self::Function(k) => word(typed(FUNCTION, k)),
            Self::Return(k) => word(typed(RETURN, k)),
            Self::Call(k, pc) => operand(typed(CALL, k), 10, pc, word),
            Self::Load(Scalar::Bool(b)) => word(BOOL | (u32::from(b) << 8)),
            Self::Load(Scalar::Int(i)) if (-8_388_608..8_388_608).contains(&i) => {
                word(SHORT_INT | ((i as u32) << 8))
            }
            // The low byte must be exactly zero. This preserves signed zeros
            // and missing values and never rounds a literal to fit.
            Self::Load(Scalar::Float(n)) if bits(n) & 255 == 0 => word(SHORT_FLOAT | bits(n)),
            Self::Load(Scalar::Color(Color([r, g, b])))
                if r == g && g == b && bits(r) & 255 == 0 =>
            {
                word(SHORT_GRAY | bits(r))
            }
            Self::Load(value) => {
                word(match value.kind() {
                    Kind::Color => COLOR,
                    Kind::Float => FLOAT,
                    Kind::Int => INT,
                    Kind::Bool => BOOL,
                });
                write(value, word);
            }
            Self::Frame(start, rate) => {
                word(FRAME);
                word(start.0);
                word(rate.get());
            }
            Self::Time(start) => operand(TIME, 8, start.0, word),
            Self::Active(start, d) | Self::Progress(start, d) => {
                word(if matches!(self, Self::Active(..)) {
                    ACTIVE
                } else {
                    PROGRESS
                });
                word(start.0);
                word(d.0);
            }
            Self::Strip(width) => word(STRIP | (width.lanes() << 8)),
            Self::Index => word(INDEX),
            Self::Fraction => word(FRACTION),
            Self::Count => word(COUNT),
            Self::Store => word(STORE),
            Self::Stage(s) | Self::Fetch(s) => {
                word(if matches!(self, Self::Stage(_)) {
                    STAGE
                } else {
                    FETCH
                });
                s.encode(word);
            }
            Self::ClearLayer(scan) => {
                word(CLEAR_LAYER);
                scan.encode(word);
            }
            Self::BeginClip(start, duration, mask) => {
                match mask {
                    None => word(BEGIN_CLIP),
                    Some(column) => operand(TARGET_CLIP, 8, column, &mut word),
                }
                word(start.0);
                word(duration.0);
                word(0);
            }
            Self::EndClip => word(END_CLIP),
            Self::FinishLayer => word(FINISH_LAYER),
            Self::Seed => word(SEED),
            Self::Yield => word(YIELD),
            Self::Absolute => word(ABSOLUTE),
            Self::Pixel => word(PIXEL),
            Self::FixturePixel(column) => operand(FIXTURE_PIXEL, 8, column, word),
            Self::Gather(column) => operand(GATHER, 8, column, word),
            Self::Seek(index) => operand(SEEK, 8, index, word),
            Self::Restore(width) => operand(RESTORE, 8, width, word),
            Self::Column(kind, id) => operand(typed(COLUMN, kind), 10, id, word),
            Self::Local(k, offset) => operand(typed(LOCAL, k), 10, offset, word),
            Self::Tabulate(r) | Self::Append(r) | Self::Element(r, _) | Self::CopyRow(r, _) => {
                let (tag, operand) = match self {
                    Self::Tabulate(_) => (TABULATE, 0),
                    Self::Append(_) => (APPEND, 0),
                    Self::CopyRow(_, slot) => (COPY_ROW, slot),
                    Self::Element(_, slot) => (ELEMENT, slot),
                    _ => unreachable!(),
                };
                word(typed(tag, r.kind));
                word(r.lo as u32);
                word(r.hi as u32);
                word(operand);
            }
            Self::Fold(k) => {
                word(FOLD | (k << 8));
                word(0);
            }
            Self::Next(k) => {
                word(NEXT | (k << 8));
                word(0);
            }
            Self::Pick {
                total,
                offset,
                width,
            } => {
                if (total | offset | width) <= 255 {
                    word(SHORT_PICK | (total << 8) | (offset << 16) | (width << 24));
                } else {
                    word(PICK);
                    word(total);
                    word(offset);
                    word(width);
                }
            }
            Self::Branch => {
                word(BRANCH);
                word(0);
            }
            Self::Otherwise => {
                word(OTHERWISE);
                word(0);
            }
            Self::Join => word(JOIN),
            Self::Repeat(k) => word(REPEAT | ((k.0 as u32) << 8)),
            Self::Apply(k) => word(APPLY | ((k.0 as u32) << 8)),
            Self::Paint(width) => word(PAINT | (width.lanes() << 8)),
        }
    }

    pub(super) fn decode(input: &mut &[u8]) -> Result<(Self, u32), Error> {
        let tag = take(input)?;
        let mut next = || take(input);
        let kind = || {
            TYPES
                .get((tag >> 8) as usize)
                .copied()
                .ok_or(Error::Encoding)
        };
        let mut span = 0;
        let inst = match tag {
            x if matches!(x & 255, TABULATE | APPEND | ELEMENT | COPY_ROW) => {
                let r = Row {
                    kind: kind()?,
                    lo: next()? as i32,
                    hi: next()? as i32,
                };
                let arg = next()?;
                match x & 255 {
                    COPY_ROW => Self::CopyRow(r, arg),
                    ELEMENT => Self::Element(r, arg),
                    code => {
                        span = arg;
                        if code == TABULATE {
                            Self::Tabulate(r)
                        } else {
                            Self::Append(r)
                        }
                    }
                }
            }
            STAGE => Self::Stage(crate::Scan::decode(next)?),
            FETCH => Self::Fetch(crate::Scan::decode(next)?),
            CLEAR_LAYER => Self::ClearLayer(crate::Scan::decode(next)?),
            x if x == BEGIN_CLIP || x & 255 == TARGET_CLIP => {
                let mask = if x == BEGIN_CLIP {
                    None
                } else {
                    Some(extended(tag, 8, &mut next)?)
                };
                let inst = Self::BeginClip(Tick(next()?), Tick(next()?), mask);
                span = next()?;
                inst
            }
            END_CLIP => Self::EndClip,
            FINISH_LAYER => Self::FinishLayer,
            SEED => Self::Seed,
            YIELD => Self::Yield,
            ABSOLUTE => Self::Absolute,
            PIXEL => Self::Pixel,
            x if x & 255 == FIXTURE_PIXEL => Self::FixturePixel(extended(tag, 8, next)?),
            x if x & 255 == GATHER => Self::Gather(extended(tag, 8, next)?),
            x if x & 255 == SEEK => Self::Seek(extended(tag, 8, next)?),
            x if x & 255 == RESTORE => Self::Restore(extended(tag, 8, next)?),
            x if x & 255 == INSPECT => Self::Inspect(crate::Query::decode(tag, next)?),
            SETUP => Self::Setup(crate::Setup::decode(next)?),
            SENSE => Self::Sense(next()?, crate::Sense::decode(next)?),
            x if x & 255 == FUNCTION => Self::Function(kind()?),
            x if x & 255 == RETURN => Self::Return(kind()?),
            x if matches!(x & 255, CALL | LOCAL | COLUMN) => {
                let kind = TYPES[((tag >> 8) & 3) as usize];
                let address = extended(tag, 10, next)?;
                match x & 255 {
                    CALL => Self::Call(kind, address),
                    LOCAL => Self::Local(kind, address),
                    _ => Self::Column(kind, address),
                }
            }
            COLOR => Self::Load(read(Kind::Color, &mut next)?),
            INT => Self::Load(read(Kind::Int, &mut next)?),
            FLOAT => Self::Load(read(Kind::Float, &mut next)?),
            x if x & 255 == BOOL => Self::Load(read(Kind::Bool, || Ok(tag >> 8))?),
            x if x & 255 == SHORT_INT => Self::Load(Scalar::Int((tag as i32) >> 8)),
            x if x & 255 == SHORT_FLOAT => Self::Load(read(Kind::Float, || Ok(tag & !255))?),
            x if x & 255 == SHORT_GRAY => Self::Load(read(Kind::Color, || Ok(tag & !255))?),
            x if x & 255 == TIME => Self::Time(Tick(extended(tag, 8, next)?)),
            FRAME => Self::Frame(
                Tick(next()?),
                core::num::NonZeroU32::new(next()?).ok_or(Error::Encoding)?,
            ),
            ACTIVE => Self::Active(Tick(next()?), Tick(next()?)),
            PROGRESS => Self::Progress(Tick(next()?), Tick(next()?)),
            INDEX => Self::Index,
            FRACTION => Self::Fraction,
            COUNT => Self::Count,
            STORE => Self::Store,
            x if x == STRIP | (Width::One.lanes() << 8) => Self::Strip(Width::One),
            x if x == STRIP | (Width::Sixteen.lanes() << 8) => Self::Strip(Width::Sixteen),
            x if x & 255 == FOLD => {
                span = next()?;
                Self::Fold(tag >> 8)
            }
            x if x & 255 == NEXT => {
                span = next()?;
                Self::Next(tag >> 8)
            }
            x if x & 255 == SHORT_PICK => Self::Pick {
                total: (tag >> 8) & 255,
                offset: (tag >> 16) & 255,
                width: tag >> 24,
            },
            PICK => Self::Pick {
                total: next()?,
                offset: next()?,
                width: next()?,
            },
            BRANCH => {
                span = next()?;
                Self::Branch
            }
            OTHERWISE => {
                span = next()?;
                Self::Otherwise
            }
            JOIN => Self::Join,
            x if x & 255 == REPEAT && (x >> 8) < Primitive::SIGNATURES.len() as u32 => {
                Self::Repeat(Kernel((x >> 8) as usize))
            }
            x if x & 255 == APPLY && (x >> 8) < Primitive::SIGNATURES.len() as u32 => {
                Self::Apply(Kernel((x >> 8) as usize))
            }
            x if x == PAINT | (Width::One.lanes() << 8) => Self::Paint(Width::One),
            x if x == PAINT | (Width::Sixteen.lanes() << 8) => Self::Paint(Width::Sixteen),
            _ => return Err(Error::Encoding),
        };
        Ok((inst, span))
    }
}

/// Borrowed scratch region with a cursor in words.
pub struct Stack<'a> {
    pub(super) data: &'a mut [u32],
    pub(super) cursor: usize,
}

// Each lane retains its instruction offset and operand cursor across a split.
pub(super) const CONTROL_WORDS: u32 = 3;
pub struct Lanes<'a> {
    data: &'a mut [u32],
    stride: usize,
}

impl Lanes<'_> {
    pub fn first_pc(&self) -> Option<u32> {
        self.data
            .chunks_exact(self.stride)
            .map(|lane| lane[0])
            .min()
            .filter(|&pc| pc != u32::MAX)
    }

    /// Dispatch once to the mask at the selected instruction. Inactive
    /// lanes and lanes outside a short final strip never touch operands.
    pub fn dispatch(&mut self, pc: u32, mut f: impl FnMut(&mut usize, &mut Stack<'_>) -> u32) {
        for lane in self.data.chunks_exact_mut(self.stride) {
            if lane[0] != pc {
                continue;
            }
            let (control, data) = lane.split_at_mut(CONTROL_WORDS as usize);
            let mut stack = Stack {
                data,
                cursor: control[1] as usize,
            };
            let mut pixel = control[2] as usize;
            control[0] = f(&mut pixel, &mut stack);
            control[2] = pixel as u32;
            control[1] = stack.cursor as u32;
        }
    }
}

impl Stack<'_> {
    pub fn lanes(&mut self, width: Width, active: usize, pc: u32, start: usize) -> Lanes<'_> {
        let stride = self.data.len() / width.lanes() as usize;
        let data = &mut self.data[..stride * active];
        for (i, lane) in data.chunks_exact_mut(stride).enumerate() {
            lane[2] = (start + i) as u32;
            lane[0] = pc;
            lane[1] = 0;
        }
        Lanes { data, stride }
    }
    pub fn push(&mut self, value: Scalar) {
        write(value, |word| {
            self.data[self.cursor] = word;
            self.cursor += 1;
        });
    }

    /// Rebase locals at the sole argument. A return replaces this
    /// argument, leaving the caller's other live words untouched.
    pub fn activation(&mut self, argument: Kind) -> Stack<'_> {
        let n = words(argument);
        self.cursor -= n;
        Stack {
            data: &mut self.data[self.cursor..],
            cursor: n,
        }
    }
    pub fn restore(&mut self, width: u32) -> usize {
        let parent = self.data[self.cursor - width as usize - 1];
        self.project(1 + width, 1, width);
        parent as usize
    }
    pub fn project(&mut self, total: u32, offset: u32, width: u32) {
        let base = self.cursor - total as usize;
        let start = base + offset as usize;
        self.data.copy_within(start..start + width as usize, base);
        self.cursor = base + width as usize;
    }

    pub fn tabulate(&mut self, row: Row) {
        self.cursor += row.storage().expect("admitted row") as usize;
        self.push(Scalar::Int(row.lo));
    }
    pub fn append(&mut self, row: Row) -> bool {
        let width = words(row.kind);
        let item = self.cursor - width;
        let index = self.data[item - 1] as i32;
        let start = item - 1 - row.storage().expect("admitted row") as usize;
        self.data
            .copy_within(item..self.cursor, start + row.cell(index));
        self.cursor = item - 1;
        if index + 1 < row.hi {
            self.push(Scalar::Int(index + 1));
            true
        } else {
            false
        }
    }
    pub fn copy_row(&mut self, row: Row, slot: u32) {
        let n = row.storage().expect("admitted row") as usize;
        self.data
            .copy_within(slot as usize..slot as usize + n, self.cursor);
        self.cursor += n;
    }
    pub fn element(&mut self, row: Row, slot: u32) {
        let Scalar::Int(index) = self.pop(Kind::Int) else {
            unreachable!()
        };
        self.push(self.local(row.kind, slot + row.cell(index) as u32));
    }

    /// The loop fence pins both signed bounds and all state components.
    /// Commit a step simultaneously before advancing the signed index.
    pub fn recurrence(&mut self, width: u32, advance: bool) -> bool {
        let n = width as usize;
        if advance {
            let base = self.cursor - 2 * n;
            self.data.copy_within(base + n..self.cursor, base);
            self.cursor -= n;
        }
        let start = self.cursor - n - 2;
        let index = self.data[start] as i32 + i32::from(advance);
        let end = self.data[start + 1] as i32;
        if index < end {
            self.data[start] = index as u32;
            true
        } else {
            self.data.copy_within(start + 2..self.cursor, start);
            self.cursor -= 2;
            false
        }
    }
    pub fn local(&self, kind: Kind, offset: u32) -> Scalar {
        let mut i = offset as usize;
        read(kind, || {
            i += 1;
            Ok(self.data[i - 1])
        })
        .expect("live operand")
    }
    pub fn pop(&mut self, kind: Kind) -> Scalar {
        self.cursor -= words(kind);
        let mut i = self.cursor;
        read(kind, || {
            i += 1;
            Ok(self.data[i - 1])
        })
        .expect("machine value")
    }
}

pub struct Raster<'a>(pub(super) &'a mut [u32]);

impl Raster<'_> {
    pub fn pixels(&self) -> usize {
        self.0.len() / 3
    }
    pub fn store(&mut self, pixel: usize, color: Color) {
        self.0.as_chunks_mut::<3>().0[pixel] = color.0.map(bits);
    }
    pub fn paint(&mut self, width: Width, color: Color) {
        let rgb = color.0.map(bits);
        for strip in self.0.chunks_mut(width.lanes() as usize * 3) {
            for pixel in strip.as_chunks_mut::<3>().0 {
                pixel.copy_from_slice(&rgb);
            }
        }
    }
}

impl<'a> Raster<'a> {
    pub fn view(self) -> Colors<'a> {
        Colors(self.0)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Colors<'a>(&'a [u32]);
impl<'a> Colors<'a> {
    fn color(pixel: &[u32; 3]) -> Color {
        Color(pixel.map(|word| Number::new(f32::from_bits(word))))
    }
    pub fn get(self, pixel: usize) -> Option<Color> {
        // Routes visit arbitrary pixels. Index before converting channels,
        // so packing a reversed fixture still takes one read per pixel.
        self.0.as_chunks::<3>().0.get(pixel).map(Self::color)
    }
    pub fn iter(self) -> impl ExactSizeIterator<Item = Color> + 'a {
        self.0.as_chunks::<3>().0.iter().map(Self::color)
    }
}

#[cfg(test)]
mod tests {
    use super::{Color, Error, Instruction, Kind, Number, Scalar, Tick, Width};
    use crate::{
        Encoder, Executable, HEADER, LayoutBuilder, Origin, Query, Read, Source, WORD, checksum,
    };
    use alloc::vec::Vec;

    fn round_trip(ins: Instruction, words: usize) {
        let mut bytes = Vec::new();
        ins.words(|word| bytes.extend_from_slice(&word.to_le_bytes()));
        assert_eq!(bytes.len(), words * WORD, "{ins:?}");
        let mut input = bytes.as_slice();
        assert_eq!(Instruction::decode(&mut input), Ok((ins, 0)));
        assert!(input.is_empty());
        assert_eq!(
            Instruction::decode(&mut &bytes[..bytes.len() - 1]),
            Err(Error::Extent)
        );
    }

    #[test]
    fn compressed_operands_round_trip_at_escape_boundaries() {
        use Instruction::{Column, Load, Local, Pick, Time};
        for value in [-8_388_608, -1, 0, 8_388_607] {
            round_trip(Load(Scalar::Int(value)), 1);
        }
        for value in [i32::MIN, -8_388_609, 8_388_608, i32::MAX] {
            round_trip(Load(Scalar::Int(value)), 2);
        }
        for value in [
            Number::ZERO,
            Number::new(-0.),
            Number::new(1.),
            Number::MISSING,
        ] {
            round_trip(Load(Scalar::Float(value)), 1);
            round_trip(Load(Scalar::Color(Color([value; 3]))), 1);
        }
        round_trip(Load(Scalar::Bool(true)), 1);
        round_trip(Load(Scalar::Float(Number::new(f32::from_bits(1)))), 2);
        round_trip(
            Load(Scalar::Color(Color([
                Number::ZERO,
                Number::MISSING,
                Number::new(-0.),
            ]))),
            4,
        );
        for kind in super::TYPES {
            round_trip(Local(kind, 0x3f_fffe), 1);
            round_trip(Local(kind, 0x3f_ffff), 2);
            round_trip(Column(kind, 0), 1);
            round_trip(Column(kind, u32::MAX), 2);
        }
        round_trip(Time(Tick(0xff_fffe)), 1);
        round_trip(Time(Tick(0xff_ffff)), 2);
        round_trip(
            Pick {
                total: 255,
                offset: 252,
                width: 3,
            },
            1,
        );
        round_trip(
            Pick {
                total: 256,
                offset: 253,
                width: 3,
            },
            4,
        );
        let query = Query {
            operation: Read::MarkAt,
            source: Source::LiveMarks(4094),
            origin: Origin::Played(50),
        };
        round_trip(Instruction::Inspect(query), 2);
        round_trip(
            Instruction::Inspect(Query {
                source: Source::LiveMarks(4095),
                ..query
            }),
            3,
        );
        round_trip(
            Instruction::Inspect(Query {
                source: Source::Data {
                    offset: 512,
                    words: 256,
                },
                origin: Origin::Timed(Tick(13), Tick(17)),
                ..query
            }),
            4,
        );
    }

    #[test]
    fn reject_overlong_and_malformed_operands_with_valid_checksums() {
        use Instruction::{Load, Local, Paint, Pick};
        let code = [
            Load(Scalar::Color(Color::BLACK)),
            Local(Kind::Color, 0),
            Pick {
                total: 6,
                offset: 3,
                width: 3,
            },
            Paint(Width::One),
        ];
        let mut builder = LayoutBuilder::new(1, 100.try_into().unwrap());
        for inst in code {
            builder.push(inst).unwrap();
        }
        let mut encoder = Encoder::new(builder.finish().unwrap());
        for inst in code {
            encoder.push(inst);
        }
        let image = encoder.finish().unwrap();
        assert_eq!(image.bytes().len(), (HEADER + 4) * WORD);
        let reject = |index: usize, forged: &[u32]| {
            let mut bytes = image.bytes().to_vec();
            let start = (HEADER + index) * WORD;
            bytes.splice(
                start..start + WORD,
                forged.iter().flat_map(|value| value.to_le_bytes()),
            );
            let length = bytes.len() as u32;
            bytes[2 * WORD..3 * WORD].copy_from_slice(&length.to_le_bytes());
            let sum = checksum(&bytes);
            bytes[(HEADER - 1) * WORD..HEADER * WORD].copy_from_slice(&sum.to_le_bytes());
            assert_eq!(Executable::open(&bytes).unwrap_err(), Error::Encoding);
        };
        reject(0, &[super::COLOR, 0, 0, 0]);
        reject(
            1,
            &[super::typed(super::LOCAL, Kind::Color) | (!0 << 10), 0],
        );
        reject(2, &[super::PICK, 6, 3, 3]);
        reject(0, &[super::BOOL | (2 << 8)]);
        reject(0, &[super::SHORT_GRAY | f32::INFINITY.to_bits()]);
        reject(0, &[super::INSPECT | (255 << 8)]);
        reject(0, &[super::INSPECT | (7 << 16)]);
        reject(0, &[super::INSPECT | (1 << 16) | (1 << 20)]);
    }
}
