//! Instructions as fixed-size 8-byte words, the form programs store them in.
//! A word is its opcode, a byte of small enum operands, then the
//! instruction's slots, one byte each, and its constants and lengths, in a
//! layout each opcode fixes. A reduction and a stencil continue into a second
//! word. Words are trusted: the compiler wrote them, so decoding reads each
//! field as its instruction declares it.
use crate::{
    Direction, Edges, FloatBinary, FloatUnary, IntBinary, IntUnary, SignalPixel, vm::Bank,
    vm::ColorComponent, vm::Colors, vm::CompareOp, vm::ContextRead, vm::CurveOp, vm::GlyphOp,
    vm::ImageOp, vm::Instruction, vm::MarkOp, vm::Reducer, vm::Slot, vm::SlotKind,
};

/// One encoded instruction word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct InstructionWord(pub [u8; 8]);

/// A fieldless enum stored in bits of a byte: its index among its variants.
trait Wire: Sized + Copy + 'static {
    fn to_wire(self) -> u8;
    fn from_wire(value: u8) -> Self;
}

impl Wire for bool {
    fn from_wire(value: u8) -> Self {
        value != 0
    }
    fn to_wire(self) -> u8 {
        u8::from(self)
    }
}
impl Wire for Colors {
    fn to_wire(self) -> u8 {
        self.bits()
    }
    fn from_wire(value: u8) -> Self {
        Self::from_bits(value)
    }
}

macro_rules! wire {
    ($($ty:ident { $($variant:ident),+ $(,)? })+) => {$(
        impl Wire for $ty {
            fn from_wire(value:u8)->Self { [$($ty::$variant),+][usize::from(value)] }
            fn to_wire(self) -> u8 {
                // Every variant is listed: a missing one is not matched.
                match self {
                    $($ty::$variant)|+ => self as u8,
                }
            }
        }
        // Listed in declaration order, so a variant's index is its number.
        const _: () = {
            let all=&[$($ty::$variant),+];
            let mut index = 0;
            while index < all.len() {
                assert!(all[index] as usize == index);
                index += 1;
            }
        };
    )+};
}

wire! {
    FloatUnary { Negate, Sin, Cos, Tan, Exp, Log, Abs, Floor, Fract, Ceil, Round, Sqrt, Smoothstep, Rand }
    FloatBinary { Add, Subtract, Multiply, Divide, Remainder, Min, Max, ValueOr, Atan2, Power }
    IntUnary { Negate, Abs }
    IntBinary { Add, Subtract, Multiply, Remainder, FloorDivide, Min, Max }
    CompareOp { Less, LessEqual, Greater, GreaterEqual, Equal, NotEqual }
    ColorComponent { Hue, Saturation, Intensity }
    CurveOp { Sample, Integral, Crossing, LastCrossing }
    MarkOp { At, Duration, LastIndex }
    GlyphOp { Height, Advance, Coverage }
    ImageOp { Width, Height, Rate, Frames, Color }
    Reducer { Max, Min, Sum, Any, All, First, Last }
    Bank { Float, Int, Bool, Color, Resource }
    ContextRead {
        Seconds, Duration, FrameRate, PixelCount, TargetMinX, TargetMinY, TargetMaxX,
        TargetMaxY, TargetMinZ, TargetMaxZ, TargetMembers, TargetStrands, TargetStrandLength,
        Origin, Live
    }
    Direction { Forward, Backward }
    Edges { Skip, Extend, Mirror }
}

/// Opcodes with custom layouts. Regular opcodes live in vm::layouts.
mod op {
    pub(super) const CONST: u8 = 0;
    pub(super) const PARAM: u8 = 1;
    pub(super) const MARK: u8 = 17;
    pub(super) const SAMPLE: u8 = 23;
    pub(super) const BRANCH: u8 = 24;
    pub(super) const REDUCE: u8 = 25;
    pub(super) const STENCIL: u8 = 26;
    pub(super) const SCAN: u8 = 27;
    pub(super) const GUARD: u8 = 28;
    pub(super) const TABULATE: u8 = 29;
    pub(super) const GLYPH: u8 = 34;
    pub(super) const IMAGE: u8 = 35;
    pub(super) const SWITCH: u8 = 36;
    pub(super) const CASE: u8 = 37;
    pub(super) const SEARCH: u8 = 38;
    pub(super) const DISTINCT: u8 = 41;
    pub(super) const TILE: u8 = 45;
    pub(super) const BATCH: u8 = 42;
    pub(super) const DISK: u8 = 44;
    /// Additional words of a reduction, search or stencil.
    pub(super) const CONTINUED: u8 = 28;
}

/// How a sample addresses its pixel, in the low bits of its enum byte.
const PIXEL_CURRENT: u8 = 0;
const PIXEL_LOCAL: u8 = 1;
const PIXEL_SHIFTED: u8 = 2;

/// One byte addresses scratch or the seven pixel inputs. The last code is absent.
const NONE_BYTE: u8 = 255;
const ROW_BYTE: u8 = Slot::SCALARS as u8;
const INPUT_BYTE: u8 = ROW_BYTE + Slot::ROWS as u8;

fn pack(slot: Slot) -> u8 {
    if slot.is_none() {
        return NONE_BYTE;
    }
    match slot.kind() {
        SlotKind::Scalar(index) => {
            debug_assert!(index < Slot::SCALARS, "allocation bounds scalars");
            index as u8
        }
        SlotKind::Row(index) => {
            debug_assert!(index < Slot::ROWS, "allocation bounds rows");
            ROW_BYTE + index as u8
        }
        SlotKind::Input(input) => INPUT_BYTE + input.number() as u8,
    }
}

// A single byte indexes the entire wire alphabet. Keep the inverse of
// pack in read-only data instead of inlining a case split per operand.
static SLOTS: [Slot; 256] = {
    let mut slots = [Slot::NONE; 256];
    let mut i = 0;
    while i < 255 {
        let byte = i as u8;
        slots[i] = match byte {
            NONE_BYTE => Slot::NONE,
            INPUT_BYTE.. => Slot::input(crate::vm::Input::ALL[(byte - INPUT_BYTE) as usize]),
            ROW_BYTE.. => Slot::row((byte - ROW_BYTE) as u16),
            _ => Slot::scalar(byte as u16),
        };
        i += 1;
    }
    slots
};

/// Fills a word: the opcode, its enum byte, then fields by byte position.
struct Writer([u8; 8]);

impl Writer {
    fn new(opcode: u8, enums: u8) -> Self {
        let mut word = [0; 8];
        word[0] = opcode;
        word[1] = enums;
        Self(word)
    }
    /// Slots from byte 2 on.
    fn slots(mut self, slots: &[Slot]) -> Self {
        for (at, &slot) in slots.iter().enumerate() {
            self.0[2 + at] = pack(slot);
        }
        self
    }
    fn half(mut self, at: usize, value: u16) -> Self {
        self.0[at..at + 2].copy_from_slice(&value.to_le_bytes());
        self
    }
    fn wide(mut self, value: u32) -> Self {
        self.0[4..8].copy_from_slice(&value.to_le_bytes());
        self
    }
    fn done(self) -> InstructionWord {
        InstructionWord(self.0)
    }
}

macro_rules! encode_layouts {
    ($instruction:ident,$code:ident,{$($other:tt)*}; $( $tag:literal $variant:ident ($($lo:ident $(,$hi:ident)?)?) => $out:expr, $($src:ident:$bank:expr),+; )+) => {
        match *$instruction {
            $(Instruction::$variant {dst,$($lo,$($hi,)?)? $($src),+} => {
                let flags=0 $(| $lo.to_wire() $(| ($hi.to_wire()<<4))? )?;
                $code.push(Writer::new($tag,flags).slots(&[dst,$($src),+]).done());
            })+
            $($other)*
        }
    }
}

macro_rules! decode_layouts {
    ($word:ident,{$($other:tt)*}; $( $tag:literal $variant:ident ($($lo:ident $(,$hi:ident)?)?) => $out:expr, $($src:ident:$bank:expr),+; )+) => {
        match $word.0[0] {
            $($tag=>{
                let mut at=2;
                Instruction::$variant {
                    $($lo:$word.low(), $($hi:$word.high(),)?)?
                    dst:$word.slot(at),
                    $($src:{at+=1;$word.slot(at)}),+
                }
            })+
            $($other)*
        }
    }
}

impl InstructionWord {
    #[inline(always)]
    fn slot(&self, at: usize) -> Slot {
        SLOTS[usize::from(self.0[at])]
    }

    #[inline(always)]
    fn half(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }

    #[inline(always)]
    fn wide(&self) -> u32 {
        u32::from_le_bytes([self.0[4], self.0[5], self.0[6], self.0[7]])
    }

    /// Whether a reduction iteration starts with a uniform guard.
    #[inline(always)]
    pub fn is_guard(&self) -> bool {
        self.0[0] == op::GUARD
    }

    /// Whether a reduction visits pixels through a disk index.
    #[inline(always)]
    pub fn is_disk(&self) -> bool {
        self.0[0] == op::DISK
    }

    /// A case word's arm: its start within the arms and its length.
    #[inline(always)]
    pub fn case(&self) -> (u16, u16) {
        (self.half(4), self.half(6))
    }

    /// The enum operand in the low or high four bits of the enum byte.
    #[inline(always)]
    fn low<T: Wire>(&self) -> T {
        T::from_wire(self.0[1] & 0xf)
    }

    #[inline(always)]
    fn high<T: Wire>(&self) -> T {
        T::from_wire(self.0[1] >> 4)
    }

    /// Append the words of `instruction` to `code`.
    pub fn encode(instruction: &Instruction, code: &mut alloc::vec::Vec<Self>) {
        use Instruction as I;
        let w = Writer::new;
        let both = |low: u8, high: u8| low | (high << 4);
        crate::vm::layouts!(encode_layouts,instruction,code,{
            I::Const { bank, dst, bits } => {
                code.push(w(op::CONST, bank.to_wire()).slots(&[dst]).wide(bits).done());
            }
            I::Param { bank, dst, index } => code.push(
                w(op::PARAM, bank.to_wire())
                    .slots(&[dst])
                    .half(4, index)
                    .done(),
            ),
            I::Mark {
                op,
                dst,
                marks,
                operand,
            } => code.push(
                w(op::MARK, op.to_wire())
                    .slots(&[dst, marks, operand])
                    .done(),
            ),
            I::Glyph {
                op,
                dst,
                font,
                code: character,
                x,
                y,
            } => code.push(
                w(op::GLYPH, op.to_wire())
                    .slots(&[dst, font, character, x, y])
                    .done(),
            ),
            I::Image {
                op,
                dst,
                image,
                frame,
                x,
                y,
            } => code.push(
                w(op::IMAGE, op.to_wire())
                    .slots(&[dst, image, frame, x, y])
                    .done(),
            ),
            I::Read { dst, input, pixel } => {
                let (kind, edges, index) = match pixel {
                    SignalPixel::Current => (PIXEL_CURRENT, 0, Slot::NONE),
                    SignalPixel::Local(index) => (PIXEL_LOCAL, 0, index),
                    SignalPixel::Shifted(offset, edges) => (PIXEL_SHIFTED, edges.to_wire(), offset),
                };
                code.push(
                    w(op::SAMPLE, both(kind, edges))
                        .slots(&[dst, index])
                        .half(4, input)
                        .done(),
                );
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
                producer_len,
                payload_len,
            } => {
                code.push(
                    w(op::SEARCH, bank.to_wire())
                        .slots(&[acc, index, start, end])
                        .half(6, producer_len)
                        .done(),
                );
                code.push(
                    w(op::CONTINUED, 0)
                        .slots(&[indices, xs, ys, value])
                        .half(6, payload_len)
                        .done(),
                );
                code.push(w(op::CONTINUED, 0).slots(&[x, y, dx, dy]).done());
            }
            I::Disk { inclusive, len, distance, bounds, x, y, cx, cy, cutoff, enabled } => {
                code.push(
                    w(op::DISK, u8::from(inclusive))
                        .slots(&[distance, bounds, x, y, enabled])
                        .done(),
                );
                code.push(w(op::CONTINUED, 0).slots(&[cx, cy, cutoff]).half(6, len).done());
            }
            I::Distinct { x, y, map, xs, ys, count } => code.push(
                w(op::DISTINCT, 0).slots(&[x, y, map, xs, ys, count]).done(),
            ),
            I::Tile{count,index,start,end,xs,ys,dx,dy,map,inverse,tx,ty,mapped,len}=>{
                code.push(w(op::TILE,0).slots(&[count,index,start,end,xs,ys]).done());
                code.push(w(op::CONTINUED,0).slots(&[dx,dy,map,inverse,tx,ty]).done());
                code.push(w(op::CONTINUED,0).slots(&[mapped]).half(4,len).done());
            }
            I::Batch { count, len } => code.push(w(op::BATCH, 0).slots(&[count]).half(4, len).done()),
            I::Guard {
                condition,
                holds,
                len,
            } => code.push(
                w(op::GUARD, u8::from(holds))
                    .slots(&[condition])
                    .half(4, len)
                    .done(),
            ),
            I::Branch {
                condition,
                then_len,
                else_len,
            } => code.push(
                w(op::BRANCH, 0)
                    .slots(&[condition])
                    .half(4, then_len)
                    .half(6, else_len)
                    .done(),
            ),
            I::Switch {
                index,
                base,
                cases,
                len,
            } => {
                let mut word = w(op::SWITCH, 0).slots(&[index]).half(4, base).half(6, len);
                word.0[3] = cases;
                code.push(word.done());
            }
            I::Case { start, len } => {
                code.push(w(op::CASE, 0).half(4, start).half(6, len).done());
            }
            I::Reduce {
                reducer,
                bank,
                acc,
                index,
                start,
                end,
                filter,
                value,
                loop_len,
                contribute_len,
            } => {
                code.push(
                    w(op::REDUCE, both(reducer.to_wire(), bank.to_wire()))
                        .slots(&[acc, index, start, end])
                        .half(6, loop_len)
                        .done(),
                );
                code.push(
                    w(op::CONTINUED, 0)
                        .slots(&[filter, value])
                        .half(6, contribute_len)
                        .done(),
                );
            }
            I::Stencil {
                reducer,
                edges,
                acc,
                index,
                start,
                end,
                weight,
                scale,
                pixel,
                weight_len,
                tap_len,
            } => {
                code.push(
                    w(op::STENCIL, both(reducer.to_wire(), edges.to_wire()))
                        .slots(&[acc, index, start, end])
                        .half(6, weight_len)
                        .done(),
                );
                code.push(
                    w(op::CONTINUED, 0)
                        .slots(&[weight, scale, pixel])
                        .half(6, tap_len)
                        .done(),
                );
            }
            I::Tabulate {
                bank,
                prefix,
                dst,
                index,
                start,
                end,
                value,
                len,
            } => {
                let mut word = w(op::TABULATE, both(bank.to_wire(), u8::from(prefix)))
                    .slots(&[dst, index, start, end, value]);
                word.0[7] = len;
                code.push(word.done());
            }
            I::Scan {
                direction,
                dst,
                decay,
                contribution,
                cache,
                body_len,
            } => {
                let mut word = w(op::SCAN, direction.to_wire())
                    .slots(&[dst, decay, contribution])
                    .half(6, body_len);
                word.0[5] = cache;
                code.push(word.done());
            }
        })
    }

    /// The instruction the words at the start of `code` encode. Only the
    /// compiler writes words, so they encode one.
    #[inline(always)]
    #[deny(unreachable_patterns)]
    pub fn decode(code: &[Self]) -> Instruction {
        use Instruction as I;
        let word = &code[0];
        let s = |at| word.slot(at);
        crate::vm::layouts!(decode_layouts,word,{
            op::CONST => I::Const {
                bank: word.low(),
                dst: s(2),
                bits: word.wide(),
            },
            op::PARAM => I::Param {
                bank: word.low(),
                dst: s(2),
                index: word.half(4),
            },
            op::MARK => I::Mark {
                op: word.low(),
                dst: s(2),
                marks: s(3),
                operand: s(4),
            },
            op::GLYPH => I::Glyph {
                op: word.low(),
                dst: s(2),
                font: s(3),
                code: s(4),
                x: s(5),
                y: s(6),
            },
            op::IMAGE => I::Image {
                op: word.low(),
                dst: s(2),
                image: s(3),
                frame: s(4),
                x: s(5),
                y: s(6),
            },
            op::SAMPLE => {
                let index = s(3);
                let pixel = match word.0[1] & 0xf {
                    PIXEL_CURRENT => SignalPixel::Current,
                    PIXEL_LOCAL => SignalPixel::Local(index),
                    _ => SignalPixel::Shifted(index, word.high()),
                };
                I::Read {
                    dst: s(2),
                    input: word.half(4),
                    pixel,
                }
            }
            op::SEARCH => I::Search {
                bank: word.low(),
                acc: s(2),
                index: s(3),
                start: s(4),
                end: s(5),
                producer_len: word.half(6),
                indices: code[1].slot(2),
                xs: code[1].slot(3),
                ys: code[1].slot(4),
                value: code[1].slot(5),
                payload_len: code[1].half(6),
                x: code[2].slot(2),
                y: code[2].slot(3),
                dx: code[2].slot(4),
                dy: code[2].slot(5),
            },
            op::DISK => I::Disk {
                inclusive: word.low(),
                distance: s(2),
                bounds: s(3),
                x: s(4),
                y: s(5),
                enabled: s(6),
                cx: code[1].slot(2),
                cy: code[1].slot(3),
                cutoff: code[1].slot(4),
                len: code[1].half(6),
            },
            op::DISTINCT => I::Distinct {
                x: s(2), y: s(3), map: s(4), xs: s(5), ys: s(6), count: s(7),
            },
            op::TILE=>I::Tile{
                count:s(2),index:s(3),start:s(4),end:s(5),xs:s(6),ys:s(7),
                dx:code[1].slot(2),dy:code[1].slot(3),map:code[1].slot(4),inverse:code[1].slot(5),
                tx:code[1].slot(6),ty:code[1].slot(7),mapped:code[2].slot(2),len:code[2].half(4)
            },
            op::BATCH => I::Batch { count: s(2), len: word.half(4) },
            op::GUARD => I::Guard {
                condition: s(2),
                holds: word.0[1] != 0,
                len: word.half(4),
            },
            op::BRANCH => I::Branch {
                condition: s(2),
                then_len: word.half(4),
                else_len: word.half(6),
            },
            op::SWITCH => I::Switch {
                index: s(2),
                cases: word.0[3],
                base: word.half(4),
                len: word.half(6),
            },
            op::CASE => {
                let (start, len) = word.case();
                I::Case { start, len }
            }
            op::REDUCE => {
                let next = &code[1];
                I::Reduce {
                    reducer: word.low(),
                    bank: word.high(),
                    acc: s(2),
                    index: s(3),
                    start: s(4),
                    end: s(5),
                    loop_len: word.half(6),
                    filter: next.slot(2),
                    value: next.slot(3),
                    contribute_len: next.half(6),
                }
            }
            op::STENCIL => {
                let next = &code[1];
                I::Stencil {
                    reducer: word.low(),
                    edges: word.high(),
                    acc: s(2),
                    index: s(3),
                    start: s(4),
                    end: s(5),
                    weight_len: word.half(6),
                    weight: next.slot(2),
                    scale: next.slot(3),
                    pixel: next.slot(4),
                    tap_len: next.half(6),
                }
            }
            op::SCAN => I::Scan {
                direction: word.low(),
                dst: s(2),
                decay: s(3),
                contribution: s(4),
                cache: word.0[5],
                body_len: word.half(6),
            },
            op::TABULATE => I::Tabulate {
                bank: word.low(),
                prefix: word.0[1] >> 4 != 0,
                dst: s(2),
                index: s(3),
                start: s(4),
                end: s(5),
                value: s(6),
                len: word.0[7],
            },
            _ => unreachable!("only the compiler writes instruction words"),
        })
    }
}
