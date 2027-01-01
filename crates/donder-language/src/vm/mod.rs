//! Portable strip bytecode. A program runs over strips of up to [`STRIP`]
//! pixels: its query and target blocks once, as scalar code, then its body
//! once per strip. A value is a scalar or a per-pixel row; which one is fixed
//! when the program is compiled. Control flow is structured: a branch's arms
//! and a reduction's parts follow their instruction inline.
//!
//! A color is three floats: a color operand names the first of three
//! consecutive float slots of one kind, red, green and blue. Float
//! arithmetic, mixes, choices and copies take colors as operands and run once
//! per channel; a channel read is the channel's own slot.
use crate::types::{Identifier, Type, Value};
mod program;
mod word;
use crate::{Direction, Edges, FloatBinary, FloatUnary, IntBinary, IntUnary, SignalPixel};
use alloc::{boxed::Box, string::String, vec::Vec};
pub use program::{BoundProgram, Program};
pub use word::InstructionWord;

/// Pixels per strip. A power of two, so a selection index masked to it is in
/// range of every row.
pub const STRIP: usize = 128;
/// Most selections a program may hold open at once.
pub const MAX_DEPTH: u16 = 16;
/// Most bytes of rows per pixel a program may use.
pub const MAX_ROW_BYTES: u32 = 192;

const ROW: u16 = 1 << 15;
const INPUT: u16 = 1 << 14;
const INDEX: u16 = INPUT - 1;

/// An operand of the bank its instruction implies: a scalar, a per-pixel row,
/// or one of the strip's pixel inputs. The compiler numbers slots freely
/// before allocation; an instruction word holds an allocated slot in a byte.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(transparent)]
pub struct Slot(u16);

/// What a slot names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlotKind {
    Scalar(u16),
    Row(u16),
    Input(Input),
}

/// Per-pixel values the strip supplies.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Input {
    /// Int: the pixel's index in its fixture.
    PixelIndex,
    /// Floats.
    PixelX,
    PixelY,
    PixelZ,
    /// Ints: the target member, the strand in the target, and the place
    /// along that strand.
    PixelMember,
    PixelStrand,
    PixelAlong,
}

impl Input {
    pub(crate) const ALL: [Self; 7] = [
        Self::PixelIndex,
        Self::PixelX,
        Self::PixelY,
        Self::PixelZ,
        Self::PixelMember,
        Self::PixelStrand,
        Self::PixelAlong,
    ];

    pub(crate) const fn number(self) -> u16 {
        match self {
            Self::PixelIndex => 0,
            Self::PixelX => 1,
            Self::PixelY => 2,
            Self::PixelZ => 3,
            Self::PixelMember => 4,
            Self::PixelStrand => 5,
            Self::PixelAlong => 6,
        }
    }

    /// Whether the strip fills it only for programs that read the target's
    /// structure.
    pub fn structural(self) -> bool {
        matches!(
            self,
            Self::PixelZ | Self::PixelMember | Self::PixelStrand | Self::PixelAlong
        )
    }
}

impl Slot {
    /// An absent optional operand.
    pub const NONE: Self = Self(u16::MAX);
    /// Allocated scalars of one address space an instruction word can name.
    pub const SCALARS: u16 = 192;
    /// Allocated rows of one address space an instruction word can name.
    pub const ROWS: u16 = 248 - Self::SCALARS;
    /// Virtual slots of one address space and kind the compiler may number before
    /// allocation.
    pub const VIRTUAL: u16 = INDEX;

    /// The slot's encoding, as a program record stores its result.
    pub const fn bits(self) -> u16 {
        self.0
    }

    pub const fn from_bits(raw: u16) -> Self {
        Self(raw)
    }

    pub const fn scalar(index: u16) -> Self {
        Self(index & INDEX)
    }
    pub const fn row(index: u16) -> Self {
        Self(ROW | (index & INDEX))
    }
    pub const fn input(input: Input) -> Self {
        Self(INPUT | input.number())
    }

    pub fn kind(self) -> SlotKind {
        if self.0 & ROW != 0 {
            SlotKind::Row(self.0 & INDEX)
        } else if self.0 & INPUT != 0 {
            SlotKind::Input(Input::ALL[usize::from(self.0 & 7)])
        } else {
            SlotKind::Scalar(self.0)
        }
    }

    pub fn is_scalar(self) -> bool {
        matches!(self.kind(), SlotKind::Scalar(_))
    }

    pub fn is_none(self) -> bool {
        self == Self::NONE
    }

    /// Channel `channel` of the color this slot names.
    pub fn channel(self, channel: u16) -> Self {
        Self(self.0 + channel)
    }
}

/// A slot bank.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Bank {
    Float,
    /// Ints, and enum options as indices into the program's names.
    Int,
    Bool,
    /// Three consecutive floats.
    Color,
    /// Curves, gradients, marks and arrays, by reference.
    Resource,
}

impl Bank {
    pub fn for_type(ty: &Type) -> Self {
        match ty {
            Type::Float => Self::Float,
            Type::Int | Type::Enum(_) => Self::Int,
            Type::Bool => Self::Bool,
            Type::Color => Self::Color,
            _ => Self::Resource,
        }
    }

    /// The bank whose slots hold this bank's values: floats hold colors.
    pub fn storage(self) -> Self {
        match self {
            Self::Color => Self::Float,
            bank => bank,
        }
    }

    /// Slots of its storage one value takes.
    pub fn width(self) -> u16 {
        match self {
            Self::Color => 3,
            _ => 1,
        }
    }
}

/// Extent of a scalar or row region in the program's scratch arena.
/// Integers, floats and resource references share word addresses.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct Scratch {
    pub words: u16,
    pub flags: u16,
}

impl Scratch {
    pub fn get_mut(&mut self, bank: Bank) -> &mut u16 {
        if bank == Bank::Bool {
            &mut self.flags
        } else {
            &mut self.words
        }
    }

    pub fn row_bytes(self) -> u32 {
        4 * u32::from(self.words) + u32::from(self.flags)
    }

    // Even the last broadcast has a complete window. Its unused tail
    // overlaps the rows whenever there is at least one.
    fn extent(scalars: u16, rows: u16) -> usize {
        let tail = if rows == 0 && scalars != 0 {
            STRIP - 1
        } else {
            STRIP * usize::from(rows)
        };
        usize::from(scalars) + tail
    }

    pub fn word_extent(self, rows: Self) -> usize {
        Self::extent(self.words, rows.words)
    }

    /// Exact aligned extent, including the compact flag tail.
    pub fn arena_words(self, rows: Self) -> usize {
        let bytes = self.word_extent(rows) * 4 + Self::extent(self.flags, rows.flags);
        bytes.div_ceil(4)
    }
}

/// Values the strip's context supplies once.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ContextRead {
    /// Floats of the query.
    Seconds,
    Duration,
    /// The sequence's frames per second.
    FrameRate,
    /// Int of the target.
    PixelCount,
    /// Floats of the target.
    TargetMinX,
    TargetMinY,
    TargetMaxX,
    TargetMaxY,
    TargetMinZ,
    TargetMaxZ,
    /// Ints of the target: its members, its strands, and its longest
    /// strand's pixels.
    TargetMembers,
    TargetStrands,
    TargetStrandLength,
    /// Float of the query: the seconds of the show its time counts from.
    Origin,
    /// Float of the query: the live store's word that the int `word` names.
    Live,
}

impl ContextRead {
    pub fn bank(self) -> Bank {
        match self {
            Self::PixelCount
            | Self::TargetMembers
            | Self::TargetStrands
            | Self::TargetStrandLength => Bank::Int,
            _ => Bank::Float,
        }
    }

    fn reads_target(self) -> bool {
        !matches!(
            self,
            Self::Seconds | Self::Duration | Self::FrameRate | Self::Origin | Self::Live
        )
    }

    pub fn reads_geometry(self) -> bool {
        matches!(
            self,
            Self::TargetMinX
                | Self::TargetMinY
                | Self::TargetMaxX
                | Self::TargetMaxY
                | Self::TargetMinZ
                | Self::TargetMaxZ
                | Self::TargetMembers
                | Self::TargetStrands
                | Self::TargetStrandLength
        )
    }
}

/// Which operands of a float instruction are colors, read channel by
/// channel; the others are floats every channel reads. Its destination is a
/// color when any operand is.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Colors(u8);

impl Colors {
    /// Every operand a float.
    pub const NONE: Self = Self(0);

    /// Operand `index`, counting from 0, is a color.
    pub const fn with(self, index: u8) -> Self {
        Self(self.0 | 1 << index)
    }

    pub(crate) const fn bits(self) -> u8 {
        self.0
    }

    pub(crate) const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    fn is_color(self, index: u8) -> bool {
        self.0 & 1 << index != 0
    }

    /// Channels the instruction runs: three for a color, else one.
    #[inline(always)]
    pub fn channels(self) -> u16 {
        if self.0 == 0 { 1 } else { 3 }
    }

    /// The slot channel `channel` reads of operand `index`.
    #[inline(always)]
    pub fn operand(self, slot: Slot, index: u8, channel: u16) -> Slot {
        if self.is_color(index) {
            slot.channel(channel)
        } else {
            slot
        }
    }

    /// The bank of operand `index`, or of the destination for `None`.
    pub fn bank(self, index: Option<u8>) -> Bank {
        let color = match index {
            Some(index) => self.is_color(index),
            None => self.0 != 0,
        };
        if color { Bank::Color } else { Bank::Float }
    }
}

/// A comparison. Bools compare only for equality.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CompareOp {
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
}

/// A float of a whole color.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ColorComponent {
    Hue,
    Saturation,
    Intensity,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CurveOp {
    /// The curve at a float position.
    Sample,
    /// Its area from position 0 to a float position.
    Integral,
    /// The first position at or after a float position (the `before` slot)
    /// where it reaches a float value.
    Crossing,
    /// The last such position before a float position.
    LastCrossing,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GlyphOp {
    Height,
    Advance,
    Coverage,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ImageOp {
    /// Float: its width in pixels.
    Width,
    /// Float: its height in pixels.
    Height,
    /// Float: its frames a second, 0 for a still picture.
    Rate,
    /// Int: how many frames it has.
    Frames,
    /// Color: an int frame's color at float `x` and `y`.
    Color,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MarkOp {
    /// Float: the mark at an int index.
    At,
    /// Float: the duration of the mark at an int index.
    Duration,
    /// Int: the index of the latest mark at or before float seconds.
    LastIndex,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Reducer {
    Max,
    Min,
    Sum,
    Any,
    All,
    First,
    Last,
}

// The enum, its constructor interface and the adapter for already
// encoded programs have exactly the same operands. An interpreter has
// to handle a new instruction before it can implement this trait.
macro_rules! instruction_set {
    ($($(#[$doc:meta])* $name:ident => $method:ident { $($field:ident: $ty:ty),* $(,)? }),* $(,)?) => {
        /// One instruction. Operands name slots of the banks noted beside them. Each
        /// takes one [`InstructionWord`], except a reduction and a stencil, which
        /// take two; lengths of nested code count words.
        #[derive(Clone, Debug, Eq, Hash, PartialEq)]
        pub enum Instruction {
            $($(#[$doc])* $name { $($field: $ty),* }),*
        }
        /// Typed eliminator for the strip machine's primitive operations.
        #[allow(clippy::too_many_arguments)]
        pub trait InstructionSet {
            $(fn $method(&mut self, $($field: $ty),*);)*
        }
        impl InstructionSet for Vec<Instruction> {
            $(fn $method(&mut self, $($field: $ty),*) {
                self.push(Instruction::$name { $($field),* });
            })*
        }
        impl Instruction {
            pub fn apply_to(self, sink: &mut impl InstructionSet) {
                match self {
                    $(Self::$name { $($field),* } => sink.$method($($field),*),)*
                }
            }
        }
    }
}

instruction_set! {
    /// A scalar from bits: a float's, an int, a bool as 0 or 1, or the
    /// program's resource constant at that index.
    Const => constant { bank: Bank, dst: Slot, bits: u32 },
    /// Bound parameter `index` of its storage (see [`ParamStorage`]): a word
    /// of a float, int, bool or color parameter, or a resource. An enum
    /// parameter is an int, its option's index in the program's names.
    Param => param { bank: Bank, dst: Slot, index: u16 },
    /// A scalar of the query or target, of its read's bank; a live read
    /// names its word in the int `word`.
    Context => context {
        dst: Slot,
        read: ContextRead,
        word: Slot,
    },
    /// Floats.
    FloatUnary => float_unary { op: FloatUnary, dst: Slot, a: Slot },
    FloatBinary => float_binary {
        op: FloatBinary,
        colors: Colors,
        dst: Slot,
        a: Slot,
        b: Slot,
    },
    /// Float arithmetic with a scalar table entry on the right. Both
    /// index and origin are scalar. Read the entry once per dispatch.
    FloatTable => float_table {
        op: FloatBinary,
        dst: Slot,
        a: Slot,
        table: Slot,
        index: Slot,
        start: Slot,
    },
    Clamp => clamp {
        dst: Slot,
        value: Slot,
        min: Slot,
        max: Slot,
    },
    Mix => mix {
        colors: Colors,
        dst: Slot,
        a: Slot,
        b: Slot,
        amount: Slot,
    },
    /// Ints.
    IntUnary => int_unary { op: IntUnary, dst: Slot, a: Slot },
    IntBinary => int_binary {
        op: IntBinary,
        dst: Slot,
        a: Slot,
        b: Slot,
    },
    /// Float from int.
    IntToFloat => int_to_float { dst: Slot, a: Slot },
    /// Int from float: truncated, saturated, NaN to zero.
    FloatToInt => float_to_int { dst: Slot, a: Slot },
    /// A scalar: the least, or with `high` the greatest, of the float or int
    /// row `src` over the strip's selected pixels.
    Extent => extent {
        high: bool,
        bank: Bank,
        dst: Slot,
        src: Slot,
    },
    /// x*a + y*b or (x-a)^2 + (y-b)^2, rounded at each operation.
    Pair => pair { distance: bool, dst: Slot, x: Slot, a: Slot, y: Slot, b: Slot },
    /// Bool from two floats, ints or bools.
    Compare => compare {
        op: CompareOp,
        bank: Bank,
        dst: Slot,
        a: Slot,
        b: Slot,
    },
    /// Float from color.
    ColorComponent => color_component {
        op: ColorComponent,
        dst: Slot,
        color: Slot,
    },
    /// Color from floats.
    Hsv => hsv {
        dst: Slot,
        hue: Slot,
        saturation: Slot,
        value: Slot,
    },
    /// Color with its hue replaced by a float, or shifted by it when `shift`;
    /// its saturation and value stay.
    Recolor => recolor {
        shift: bool,
        dst: Slot,
        color: Slot,
        hue: Slot,
    },
    /// Float: a query of a curve resource with a float `value`, and for a
    /// crossing the float position it is at or after, or for the last
    /// crossing the position it is at or before, in `before`.
    Curve => curve {
        op: CurveOp,
        dst: Slot,
        curve: Slot,
        value: Slot,
        before: Slot,
    },
    /// Color: a gradient resource at a float position, scaled by a float
    /// clamped to the unit range when `scale` is present.
    Gradient => gradient {
        dst: Slot,
        gradient: Slot,
        position: Slot,
        scale: Slot,
    },
    /// A query of a marks resource; `operand` is an int index or float seconds.
    Mark => mark {
        op: MarkOp,
        dst: Slot,
        marks: Slot,
        operand: Slot,
    },
    /// Float: channel `channel` (an int) of a track resource at float
    /// seconds `time`.
    Track => track {
        dst: Slot,
        track: Slot,
        channel: Slot,
        time: Slot,
    },
    /// Int: character `char` (an int) of the label of mark `index` (an
    /// int) of a marks resource, or 0 past it.
    MarkText => mark_text {
        dst: Slot,
        marks: Slot,
        index: Slot,
        char: Slot,
    },
    /// Int: how many of the first `len` entries of the ascending float
    /// table row `table` are at most float `value`.
    Partition => partition {
        dst: Slot,
        table: Slot,
        len: Slot,
        value: Slot,
    },
    /// Float: of a font resource, the line height, character `code`'s
    /// advance, or its coverage at float `x` and `y`. An advance or a
    /// coverage reads one font for the whole strip: text lays out in tables,
    /// which a font that varies by pixel cannot fill.
    Glyph => glyph {
        op: GlyphOp,
        dst: Slot,
        font: Slot,
        code: Slot,
        x: Slot,
        y: Slot,
    },
    /// Of an image resource, a measure or a color by `op`. A color reads
    /// one image for the whole strip, which the compiler proves: an image is
    /// chosen once a frame.
    Image => image {
        op: ImageOp,
        dst: Slot,
        image: Slot,
        frame: Slot,
        x: Slot,
        y: Slot,
    },
    /// Int: the length of an array resource, or with `marks` of a marks
    /// resource.
    Length => resource_length {
        marks: bool,
        dst: Slot,
        resource: Slot,
    },
    /// An array resource's item at a clamped int index, in `bank`; `default`
    /// when the array is empty.
    Index => index {
        bank: Bank,
        dst: Slot,
        array: Slot,
        index: Slot,
        default: Slot,
    },
    /// A choice by bool condition.
    Select => select {
        bank: Bank,
        dst: Slot,
        condition: Slot,
        yes: Slot,
        no: Slot,
    },
    /// A copy.
    Move => copy { bank: Bank, dst: Slot, src: Slot },
    /// Color: an operator input at this frame and a pixel.
    Read => signal {
        dst: Slot,
        input: u16,
        pixel: SignalPixel<Slot>,
    },
    /// First matching point in index order. The producer maps a tile of
    /// indices to xs,ys. For each point matching any remaining pixel's
    /// closed box, the scalar payload maps index to the winning value.
    Search => search {
        bank: Bank,
        acc: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        indices: Slot,
        xs: Slot,
        ys: Slot,
        value: Slot,
        x: Slot,
        y: Slot,
        dx: Slot,
        dy: Slot,
        producer_len: u16,
        payload_len: u16,
    },
    /// A table, in a query or target block: for each index of `start..end`,
    /// which spans at most a strip, the next `len` words run as scalar code
    /// with `index` set, and `value`, of `bank`, lands in the row `dst` at the
    /// index less `start`. With `prefix`, entry `k` is instead the sum of the
    /// values before index `start + k`, through `end`, so the range spans less
    /// than a strip. With a row index, the body runs once over the whole
    /// range, writing directly to the table (value == dst, no prefix).
    Tabulate => tabulate {
        bank: Bank,
        prefix: bool,
        dst: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        value: Slot,
        len: u8,
    },
    /// The entry of the table row `table`, of `bank`, at the int `index` less
    /// `start`.
    Lookup => lookup {
        bank: Bank,
        dst: Slot,
        table: Slot,
        index: Slot,
        start: Slot,
    },
    /// One bounding rectangle per group of consecutive strip lanes.
    TileBounds => tile_bounds { dst: Slot, x: Slot, y: Slot },
    /// Final prefix of a reduction. After the following len words supply
    /// the center and cutoff, visit only the matching lanes, binding their
    /// squared distances. A disabled cutoff passes every lane.
    Disk => disk {
        inclusive: bool, len: u16, distance: Slot, bounds: Slot, x: Slot, y: Slot,
        cx: Slot, cy: Slot, cutoff: Slot, enabled: Slot
    },
    /// Assign a dense index to each distinct pair of float bit patterns in
    /// the selection. xs[map[i]], ys[map[i]] reconstruct x[i], y[i] exactly.
    Distinct => distinct { x: Slot, y: Slot, map: Slot, xs: Slot, ys: Slot, count: Slot },
    /// Run the following pure pointwise block on compact rows 0..count.
    Batch => batch { count: Slot, len: u16 },
    /// First in a uniform reduction. Compact the translated product of
    /// keys and offsets in strip-sized chunks. The nested producer only
    /// runs on a new chunk. Each iteration composes the two inverse maps.
    Tile => tile { count: Slot, index: Slot, start: Slot, end: Slot, xs: Slot, ys: Slot, dx: Slot, dy: Slot, map: Slot, inverse: Slot, tx: Slot, ty: Slot, mapped: Slot, len: u16 },
    /// Prefix of a reduction iteration. Execute the next len words once
    /// with the scalar index set, skipping this iteration unless the scalar
    /// condition equals holds. Another guard can follow.
    Guard => guard {
        condition: Slot,
        holds: bool,
        len: u16,
    },
    /// The next `then_len` words run where a bool condition holds, the
    /// `else_len` after them where it does not.
    Branch => branch {
        condition: Slot,
        then_len: u16,
        else_len: u16,
    },
    /// A multi-way branch on the int `index`, an enum's option. The next
    /// `len` words are `cases` [`Instruction::Case`]s, one for each index from
    /// `base`, then the arms' code: each pixel runs the arm its index's case
    /// names. Arms are laid out in the order of their first case.
    Switch => switch {
        index: Slot,
        base: u16,
        cases: u8,
        len: u16,
    },
    /// A switch's case: its arm is `len` words from word `start` of the arms.
    Case => case { start: u16, len: u16 },
    /// A reduction into `acc` of `bank`, which holds its identity or default.
    /// Each iteration runs the next `loop_len` words with `index` set, then,
    /// where the bool `filter` holds (or always when it is absent), the
    /// `contribute_len` after them, and combines `value` into `acc`. A scalar
    /// `index` with per-pixel bounds is shared: iterations run over the union
    /// of the pixels' ranges, and each pixel takes part in its own.
    Reduce => reduce {
        reducer: Reducer,
        bank: Bank,
        acc: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        filter: Slot,
        value: Slot,
        loop_len: u16,
        contribute_len: u16,
    },
    /// A neighborhood reduction into the color `acc`, which holds black: for
    /// each pixel, the sum or max over shared offsets `o` in its `start..end`
    /// of the input `o` pixels along its fixture, read past its ends as
    /// `edges` say, scaled by the product of the float `weight` there,
    /// `scale` and the pixel's `pixel`. Skipped positions contribute nothing.
    /// Present neighbors multiply strictly, including zero weights.
    ///
    /// The next `weight_len` words are the weight block: a `Read` at the
    /// current pixel names the input, then code computing `weight` from that
    /// sample alone. The block runs over the strip's neighborhood, not its
    /// pixels. The `tap_len` after it run once per offset with `index` set
    /// and compute the scalar `scale`.
    Stencil => stencil {
        reducer: Reducer,
        edges: Edges,
        acc: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        weight: Slot,
        scale: Slot,
        pixel: Slot,
        weight_len: u16,
        tap_len: u16,
    },
    /// Color: a trail along each fixture in `direction`. From black at the
    /// fixture's first pixel in that order, each pixel's value is the
    /// previous pixel's times the float `decay`, plus the color
    /// `contribution`. The scan computes every pixel of the frame once per query
    /// into frame cache `cache`.
    ///
    /// The next `body_len` words are its contribution block: a
    /// `Read` at the current pixel names the input, then code computing
    /// `contribution` from that sample alone.
    Scan => scan {
        direction: Direction,
        dst: Slot,
        decay: Slot,
        contribution: Slot,
        cache: u8,
        body_len: u16,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct BytecodeProgram {
    /// The types of the parameters an invocation binds, in slot order.
    pub params: Box<[Type]>,
    pub code: Box<[InstructionWord]>,
    /// The query block is `code[..query_end]`, the target block runs to
    /// `target_end`, and the body follows.
    pub query_end: u16,
    pub target_end: u16,
    /// The color result.
    pub result: Slot,
    pub scalars: Scratch,
    pub rows: Scratch,
    /// Most selections open at once in the body.
    pub depth: u16,
    /// Constant curves, gradients, marks and arrays.
    pub resources: Box<[Value]>,
    /// Every option of the enums the program reads; enum values are indices.
    pub enums: Box<[Identifier]>,
    /// Whole-frame scans; each keeps its frame while the node runs.
    pub scans: u16,
    /// Conservative maximum pixel offset any signal read reaches from the
    /// current pixel (`0` = current-pixel-only, `1..=STRIP` = bounded shifted
    /// or stencil neighborhood, `u16::MAX` = unbounded, local, or scan).
    pub read_radius: u16,
}

/// A parameter's bound bank.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParameterKind {
    Void,
    Int,
    Float,
    Bool,
    Color,
    Marks,
    Curve,
    Gradient,
    Track,
    Font,
    Image,
    Enum,
    Array,
}

impl ParameterKind {
    pub fn for_type(ty: &Type) -> Self {
        match ty {
            Type::Void => Self::Void,
            Type::Int => Self::Int,
            Type::Float => Self::Float,
            Type::Bool => Self::Bool,
            Type::Color => Self::Color,
            Type::Marks => Self::Marks,
            Type::Curve => Self::Curve,
            Type::Gradient => Self::Gradient,
            Type::Track => Self::Track,
            Type::Font => Self::Font,
            Type::Image => Self::Image,
            Type::Text => Self::Array,
            Type::Enum(_) => Self::Enum,
            Type::Array(_) => Self::Array,
        }
    }

    pub fn storage(self) -> Option<ParamStorage> {
        match self {
            Self::Void => None,
            Self::Int | Self::Float | Self::Bool | Self::Color | Self::Enum => {
                Some(ParamStorage::Word)
            }
            Self::Marks
            | Self::Curve
            | Self::Gradient
            | Self::Track
            | Self::Font
            | Self::Image
            | Self::Array => Some(ParamStorage::Resource),
        }
    }
}

/// Where a bound parameter lives. Each storage numbers its parameters in
/// declaration order; a void parameter has no storage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParamStorage {
    /// One 32-bit word: float bits, an int, a bool, a color's index in the
    /// image or an enum option's index in the program's names.
    Word,
    /// A curve, gradient, marks, track or array.
    Resource,
}

/// How an instruction uses a slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Read,
    Write,
    /// A reduction's accumulator, read and written by every iteration.
    Update,
}

/// How an instruction's slots are read and written, for allocation: each
/// destination and operand with its bank.
struct Operands {
    dst: Option<(Bank, Slot)>,
    reads: Vec<(Bank, Slot)>,
}

// Single-word operations with a destination followed by source slots.
// Each row fixes the opcode, low/high nibbles, result bank and ordered
// source banks. The codecs and register allocator consume the same rows.
// Control flow, immediates and operations whose arity varies stay explicit.
macro_rules! layouts {
    ($apply:ident, $($args:tt)*) => {
        $apply! { $($args)* ;
            2 Context(read) => read.bank(), word:Int;
            3 FloatUnary(op) => Float, a:Float;
            4 FloatBinary(op, colors) => colors.bank(None), a:colors.bank(Some(0)), b:colors.bank(Some(1));
            5 Clamp() => Float, value:Float, min:Float, max:Float;
            6 Mix(colors) => colors.bank(None), a:colors.bank(Some(0)), b:colors.bank(Some(1)), amount:colors.bank(Some(2));
            7 IntUnary(op) => Int, a:Int;
            8 IntBinary(op) => Int, a:Int, b:Int;
            9 IntToFloat() => Float, a:Int;
            10 FloatToInt() => Int, a:Float;
            11 Compare(op, bank) => Bool, a:*bank, b:*bank;
            12 ColorComponent(op) => Float, color:Color;
            13 Hsv() => Color, hue:Float, saturation:Float, value:Float;
            14 Recolor(shift) => Color, color:Color, hue:Float;
            15 Curve(op) => Float, curve:Resource, value:Float, before:Float;
            16 Gradient() => Color, gradient:Resource, position:Float, scale:Float;
            18 Length(marks) => Int, resource:Resource;
            19 Index(bank) => *bank, array:Resource, index:Int, default:*bank;
            20 Select(bank) => *bank, condition:Bool, yes:*bank, no:*bank;
            21 Move(bank) => *bank, src:*bank;
            22 Extent(bank,high) => *bank, src:*bank;
            30 Lookup(bank) => *bank, table:*bank, index:Int, start:Int;
            31 Track() => Float, track:Resource, channel:Int, time:Float;
            32 MarkText() => Int, marks:Resource, index:Int, char:Int;
            33 Partition() => Int, table:Float, len:Int, value:Float;
            39 FloatTable(op) => Float, a:Float, table:Float, index:Int, start:Int;
            40 Pair(distance) => Float, x:Float, a:Float, y:Float, b:Float;
            43 TileBounds() => Float, x:Float, y:Float;
        }
    };
}
pub(crate) use layouts;

macro_rules! visit_layouts {
    ($this:ident, $v:ident, {$($other:tt)*}; $( $tag:literal $variant:ident ($($lo:ident $(,$hi:ident)?)?) => $out:expr, $($src:ident:$bank:expr),+; )+) => {
        match $this {
            $(Instruction::$variant {dst,$($lo,$($hi,)?)? $($src),+} => {
                $(let _ = &$lo; $(let _ = &$hi;)? )?
                $($v($bank,$src,Access::Read);)+
                $v($out,dst,Access::Write);
            })+
            $($other)*
        }
    }
}

impl Instruction {
    /// Visit every slot field with its bank and access, skipping absent
    /// optional operands.
    pub fn visit_slots(&mut self, visit: &mut impl FnMut(Bank, &mut Slot, Access)) {
        use Access::{Read, Update, Write};
        use Bank::*;
        use Instruction as I;
        let mut v = |bank, slot: &mut Slot, access| {
            if !slot.is_none() {
                visit(bank, slot, access);
            }
        };
        layouts!(visit_layouts, self, v, {
            I::Const { bank, dst, .. } | I::Param { bank, dst, .. } => v(*bank, dst, Write),
            I::Mark {
                op,
                dst,
                marks,
                operand,
            } => {
                v(Resource, marks, Read);
                match op {
                    MarkOp::At | MarkOp::Duration => {
                        v(Int, operand, Read);
                        v(Float, dst, Write);
                    }
                    MarkOp::LastIndex => {
                        v(Float, operand, Read);
                        v(Int, dst, Write);
                    }
                }
            }
            I::Glyph {
                op,
                dst,
                font,
                code,
                x,
                y,
            } => {
                v(Resource, font, Read);
                if *op != GlyphOp::Height {
                    v(Int, code, Read);
                }
                if *op == GlyphOp::Coverage {
                    v(Float, x, Read);
                    v(Float, y, Read);
                }
                v(Float, dst, Write);
            }
            I::Image {
                op,
                dst,
                image,
                frame,
                x,
                y,
            } => {
                v(Resource, image, Read);
                match op {
                    ImageOp::Color => {
                        v(Int, frame, Read);
                        v(Float, x, Read);
                        v(Float, y, Read);
                        v(Color, dst, Write);
                    }
                    ImageOp::Frames => v(Int, dst, Write),
                    ImageOp::Width | ImageOp::Height | ImageOp::Rate => v(Float, dst, Write),
                }
            }
            I::Read { dst, pixel, .. } => {
                if let Some(index) = pixel.index_mut() {
                    v(Int, index, Read);
                }
                v(Color, dst, Write);
            }
            I::Search {
                bank,
                acc,
                index,
                start,
                end,
                indices,
                xs,
                ys,
                value,
                x,
                y,
                dx,
                dy,
                ..
            } => {
                for slot in [start, end] {
                    v(Int, slot, Read);
                }
                for slot in [index, indices] {
                    v(Int, slot, Write);
                }
                for slot in [xs, ys, x, y, dx, dy] {
                    v(Float, slot, Read);
                }
                v(*bank, value, Read);
                v(*bank, acc, Update);
            }
            I::Tabulate {
                bank,
                dst,
                index,
                start,
                end,
                value,
                ..
            } => {
                v(Int, start, Read);
                v(Int, end, Read);
                v(Int, index, Write);
                v(*bank, value, Read);
                v(*bank, dst, Write);
            }
            I::Disk { distance, bounds, x, y, cx, cy, cutoff, enabled, .. } => {
                for arg in [bounds, x, y, cx, cy, cutoff] {
                    v(Float, arg, Read);
                }
                v(Bool, enabled, Read);
                v(Float, distance, Write);
            }
            I::Distinct { x, y, map, xs, ys, count } => {
                v(Float, x, Read);
                v(Float, y, Read);
                v(Int, map, Write);
                v(Float, xs, Write);
                v(Float, ys, Write);
                v(Int, count, Write);
            }
            I::Tile{count,index,start,end,xs,ys,dx,dy,map,inverse,tx,ty,mapped,..}=>{
              for slot in [count,index,start,end,map]{v(Int,slot,Read);}
              for slot in [xs,ys,dx,dy]{v(Float,slot,Read);}
              for slot in [inverse,mapped]{v(Int,slot,Write);}
              for slot in [tx,ty]{v(Float,slot,Write);}
            }
            I::Batch { count, .. } => v(Int, count, Read),
            I::Guard { condition, .. } | I::Branch { condition, .. } => v(Bool, condition, Read),
            I::Switch { index, .. } => v(Int, index, Read),
            I::Case { .. } => {}
            I::Reduce {
                bank,
                acc,
                index,
                start,
                end,
                filter,
                value,
                ..
            } => {
                v(Int, start, Read);
                v(Int, end, Read);
                v(Int, index, Write);
                v(Bool, filter, Read);
                v(*bank, value, Read);
                v(*bank, acc, Update);
            }
            I::Scan {
                dst, decay, contribution, ..
            } => {
                v(Float, decay, Read);
                v(Color, contribution, Read);
                v(Color, dst, Write);
            }
            I::Stencil {
                acc,
                index,
                start,
                end,
                weight,
                scale,
                pixel,
                ..
            } => {
                v(Int, start, Read);
                v(Int, end, Read);
                v(Int, index, Write);
                v(Float, weight, Read);
                v(Float, scale, Read);
                v(Float, pixel, Read);
                v(Color, acc, Update);
            }
        })
    }

    /// The destination and operands, with their banks; a reduction's index is
    /// left out and its accumulator is both.
    fn operands(&self) -> Operands {
        let mut operands = Operands {
            dst: None,
            reads: Vec::new(),
        };
        let mut copy = self.clone();
        let reduction = matches!(
            self,
            Self::Reduce { .. } | Self::Stencil { .. } | Self::Search { .. }
        );
        copy.visit_slots(&mut |bank, slot, access| match access {
            Access::Read => operands.reads.push((bank, *slot)),
            Access::Write if !reduction => operands.dst = Some((bank, *slot)),
            Access::Write => {}
            Access::Update => {
                operands.reads.push((bank, *slot));
                operands.dst = Some((bank, *slot));
            }
        });
        operands
    }

    /// Words of code this instruction takes.
    #[inline(always)]
    pub fn width(&self) -> usize {
        match self {
            Self::Tile { .. } | Self::Search { .. } => 3,
            Self::Disk { .. } | Self::Reduce { .. } | Self::Stencil { .. } => 2,
            _ => 1,
        }
    }

    /// Words of code nested in this one, in order.
    fn nested(&self) -> u32 {
        match *self {
            Self::Branch {
                then_len, else_len, ..
            } => u32::from(then_len) + u32::from(else_len),
            Self::Disk { len, .. }
            | Self::Tile { len, .. }
            | Self::Batch { len, .. }
            | Self::Guard { len, .. }
            | Self::Switch { len, .. } => u32::from(len),
            Self::Reduce {
                loop_len,
                contribute_len,
                ..
            } => u32::from(loop_len) + u32::from(contribute_len),
            Self::Stencil {
                weight_len,
                tap_len,
                ..
            } => u32::from(weight_len) + u32::from(tap_len),
            Self::Scan { body_len, .. } => u32::from(body_len),
            Self::Search {
                producer_len,
                payload_len,
                ..
            } => u32::from(producer_len) + u32::from(payload_len),
            Self::Tabulate { len, .. } => u32::from(len),
            _ => 0,
        }
    }
}

/// The instructions of `code`, in order.
pub fn instructions(code: &[InstructionWord]) -> impl Iterator<Item = Instruction> + '_ {
    let mut at = 0;
    core::iter::from_fn(move || {
        let rest = code.get(at..).filter(|rest| !rest.is_empty())?;
        let instruction = InstructionWord::decode(rest);
        at += instruction.width();
        Some(instruction)
    })
}

impl BytecodeProgram {
    /// The query block's code, run once per query.
    pub fn query(&self) -> &[InstructionWord] {
        &self.code[..usize::from(self.query_end)]
    }

    /// The target block's code, run again for each target shape.
    pub fn target(&self) -> &[InstructionWord] {
        &self.code[usize::from(self.query_end)..usize::from(self.target_end)]
    }

    pub fn body(&self) -> &[InstructionWord] {
        &self.code[usize::from(self.target_end)..]
    }

    /// Every instruction, in order.
    pub fn instructions(&self) -> impl Iterator<Item = Instruction> + '_ {
        instructions(&self.code)
    }

    /// Whether the result varies by pixel.
    pub fn uses_pixel_context(&self) -> bool {
        !self.result.is_scalar()
    }

    fn reads(&self, read: impl Fn(&Instruction) -> bool) -> bool {
        self.instructions().any(|instruction| read(&instruction))
    }

    /// Reads pixel positions or target bounds.
    pub fn uses_spatial_context(&self) -> bool {
        self.reads(|instruction| {
            matches!(instruction, Instruction::Context { read, .. } if read.reads_geometry())
                || instruction.operands().reads.iter().any(|(_, slot)| {
                    matches!(
                        slot.kind(),
                        SlotKind::Input(Input::PixelX | Input::PixelY | Input::PixelZ)
                    )
                })
        })
    }

    /// Reads a pixel's depth or its place in its target's structure.
    pub fn uses_structure(&self) -> bool {
        self.reads(|instruction| {
            instruction.operands().reads.iter().any(
                |(_, slot)| matches!(slot.kind(), SlotKind::Input(input) if input.structural()),
            )
        })
    }

    /// Reads the target's pixel count or bounds, so strips must not mix them.
    /// Neighbors read past a fixture's ends depend on its pixel count.
    pub fn reads_target(&self) -> bool {
        self.reads(|instruction| match instruction {
            Instruction::Context { read, .. } => read.reads_target(),
            Instruction::Stencil { edges, .. }
            | Instruction::Read {
                pixel: SignalPixel::Shifted(_, edges),
                ..
            } => *edges != Edges::Skip,
            _ => false,
        })
    }

    /// Whether its body holds a neighborhood reduction.
    pub fn has_stencil(&self) -> bool {
        instructions(self.body())
            .any(|instruction| matches!(instruction, Instruction::Stencil { .. }))
    }

    /// Whether the program queries any curve integral.
    pub fn uses_curve_integral(&self) -> bool {
        self.reads(|instruction| {
            matches!(
                instruction,
                Instruction::Curve {
                    op: CurveOp::Integral,
                    ..
                }
            )
        })
    }
}

/// One instruction per line, nested code indented, for inspecting lowered
/// programs.
pub fn listing(program: &BytecodeProgram) -> String {
    use core::fmt::Write;
    let mut text = String::new();
    // Words left in each open construct.
    let mut open: Vec<u32> = Vec::new();
    let mut ip = 0;
    for instruction in program.instructions() {
        if ip == usize::from(program.query_end) {
            let _ = writeln!(text, "target:");
        }
        if ip == usize::from(program.target_end) {
            let _ = writeln!(text, "body:");
        }
        let indent = "  ".repeat(open.len() + 1);
        let _ = writeln!(text, "{ip:>4}{indent}{instruction:?}");
        let width = instruction.width() as u32;
        ip += instruction.width();
        for remaining in &mut open {
            *remaining -= width;
        }
        open.retain(|&remaining| remaining != 0);
        if instruction.nested() != 0 {
            open.push(instruction.nested());
        }
    }
    let _ = writeln!(text, "result {:?}", program.result);
    text
}

/// Initial bucket for an exact pair of float bit patterns.
#[inline(always)]
pub fn key_bucket(a: f32, b: f32) -> usize {
    let bits = a.to_bits().wrapping_mul(0x9e37_79b1) ^ b.to_bits().rotate_left(13);
    let hash = (bits ^ (bits >> 16)).wrapping_mul(0x85eb_ca6b);
    (hash >> (32 - (2 * STRIP).ilog2())) as usize
}
