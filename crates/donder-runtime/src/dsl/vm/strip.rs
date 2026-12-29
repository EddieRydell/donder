//! The strip interpreter. A program runs over strips of up to [`STRIP`]
//! pixels: its query and target blocks once, then its body once per strip. A
//! scalar instruction runs once; a row instruction loops over the strip's
//! selected pixels, held as ascending ranges so that every instruction has
//! one dense loop. Rows are cells, so an instruction reads its operands and
//! writes its destination through shared references.
//!
//! A program partitions the shared scratch arena into words and flags.
//! Operand windows span one strip. A scalar uses a zero lane mask.
//! Fixed-width windows keep bounds checks out of embedded inner loops.
//! A color occupies three consecutive scalar words or three adjacent rows.
//!
//! With the `iram` feature, every function here is linked into instruction RAM
//! (see `docs/performance.md`); `pnpm firmware:build` checks the placement.
#![cfg_attr(feature = "iram", allow(unsafe_code))]
use super::RunContext;
use super::context::Clock;
#[cfg(not(feature = "iram"))]
use super::row;
use super::workspace::{NEIGHBORHOOD, Neighborhood, Segment, StripWorkspace};
use crate::format::GradientStop;
use crate::resources::ParamsView;
use crate::sampling::{
    clamp_array_index, color_hue, color_intensity, color_saturation, float_binary, float_unary,
    gradient_color_scaled, hsv, int_binary, mark_at, mark_duration, max_float, min_float,
    previous_mark_index, sample_gradient_stops, track_at, value_or,
};
#[cfg(feature = "work-trace")]
use crate::trace::{Event, record};
use crate::view::{ProgramView, Show};
use core::cell::Cell;
use donder_language::sampling::{CurveView, TILE, gap, real, real_color};
use donder_language::{
    Direction, Edges, FloatBinary, IntBinary, IntUnary, SignalPixel, vm::Bank, vm::ColorComponent,
    vm::CompareOp, vm::ContextRead, vm::CurveOp, vm::Input, vm::Instruction, vm::MarkOp,
    vm::Reducer, vm::Slot, vm::SlotKind,
};
use donder_language::{
    values::Color, values::GradientSpace, values::MarkWindow, values::TrackView,
    vm::InstructionWord,
};
use donder_runtime_iram::iram;

pub(crate) use donder_language::vm::STRIP;
use donder_language::vm::key_bucket;

use super::workspace::Shared;
use crate::arena::{Element, Lane, Row};

/// On the host, expose both decode and step to the same dispatch
/// loop. Keep one shared decoder in instruction RAM on the device.
#[cfg_attr(feature = "iram", inline(never))]
#[cfg_attr(not(feature = "iram"), inline(always))]
#[iram]
fn decoded(code: &[InstructionWord]) -> Instruction {
    InstructionWord::decode(code)
}

/// A bound color word: the index of its color in the show.
#[iram]
fn word_color(show: Show<'_>, word: u32) -> Color {
    show.s.colors[word as usize]
}

/// Signal queries of a running strip. Pixel `n` of a strip is its `n`th
/// pixel; the provider knows which pixels the strip covers.
pub(crate) trait StripSignals {
    /// `input` for every pixel of the strip, each at its own pixel.
    fn read_strip(&mut self, input: usize, output: &mut [Color; STRIP]);

    /// `input` for one pixel at an explicit address.
    fn read_pixel(&mut self, input: usize, offset: usize, pixel: SignalPixel<i32>) -> Color;

    /// The strip's pixels of `query`'s scan, computed for the whole frame
    /// the first time the node reads it.
    fn scan(
        &mut self,
        query: &ScanQuery,
        weights: &mut dyn Contributions,
        output: &mut [Color; STRIP],
    );

    /// `input` for the pixels from `start` pixels after the strip's
    /// first, in the target's order: their colors and indices in their
    /// fixtures, black and [`OUTSIDE`] past the target's ends.
    fn sample_range(
        &mut self,
        input: usize,
        start: isize,
        colors: &mut [Color],
        locals: &mut [i32],
    );
}

/// A scan: its input, the scratch frame of its result, and how it runs.
#[derive(Clone, Copy)]
pub(crate) struct ScanQuery {
    pub(crate) input: usize,
    pub(crate) cache: usize,
    pub(crate) direction: Direction,
    pub(crate) decay: f32,
}

/// The scan binder maps input colors to the colors added at each step.
pub(crate) trait Contributions {
    fn evaluate(&mut self, colors: &[Color], output: &mut [Color]);
}

/// A program without signal inputs. All-zero RGB is black. Byte fills
/// avoid two fully unrolled 128-color stores in instruction RAM.
#[iram]
impl StripSignals for super::NoSignals {
    fn read_strip(&mut self, _: usize, output: &mut [Color; STRIP]) {
        bytemuck::fill_zeroes(output);
    }

    fn read_pixel(&mut self, _: usize, _: usize, _: SignalPixel<i32>) -> Color {
        Color::BLACK
    }

    fn sample_range(&mut self, _: usize, _: isize, colors: &mut [Color], locals: &mut [i32]) {
        colors.fill(Color::BLACK);
        locals.fill(super::OUTSIDE);
    }

    fn scan(&mut self, _: &ScanQuery, _: &mut dyn Contributions, output: &mut [Color; STRIP]) {
        bytemuck::fill_zeroes(output);
    }
}

/// Per-pixel inputs. The traversal fills them for each strip.
pub(crate) struct Pixels<'w> {
    pub(crate) index: &'w Row<i32>,
    pub(crate) x: &'w Row<f32>,
    pub(crate) y: &'w Row<f32>,
    /// Held by workspaces whose programs read depth or structure.
    pub(crate) structure: Option<StructureRows<'w>>,
}

/// Pixels' depth and place in their target's structure.
pub(crate) struct StructureRows<'w> {
    pub(crate) z: &'w Row<f32>,
    pub(crate) member: &'w Row<i32>,
    pub(crate) strand: &'w Row<i32>,
    pub(crate) along: &'w Row<i32>,
}

/// A strip's scope: its bounds and the counts of its target's structure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Extent {
    pub(crate) min: [f32; 3],
    pub(crate) max: [f32; 3],
    pub(crate) members: i32,
    pub(crate) strands: i32,
    pub(crate) strand_length: i32,
}

#[iram]
impl Extent {
    #[inline(always)]
    fn key(&self) -> [u32; 9] {
        [
            self.min[0].to_bits(),
            self.min[1].to_bits(),
            self.min[2].to_bits(),
            self.max[0].to_bits(),
            self.max[1].to_bits(),
            self.max[2].to_bits(),
            self.members as u32,
            self.strands as u32,
            self.strand_length as u32,
        ]
    }
}

#[iram]
impl<'w> Pixels<'w> {
    /// The structure rows, which a program that reads them was given.
    #[inline(always)]
    fn structure(&self) -> &StructureRows<'w> {
        match &self.structure {
            Some(rows) => rows,
            None => unreachable!("workspaces of programs reading structure hold its rows"),
        }
    }
}

/// A resource: one of the show's, by index into its kind's section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(transparent)]
pub(super) struct Handle(u32);

#[iram]
impl Handle {
    #[inline(always)]
    fn show(index: u32) -> Self {
        Self(index)
    }

    /// Its index in its kind's section.
    #[inline(always)]
    pub(super) fn index(self) -> u32 {
        self.0
    }
}

impl Element for Handle {
    type Bits = u32;
    fn encode(self) -> u32 {
        self.0
    }
    fn decode(bits: u32) -> Self {
        Self(bits)
    }
}

const MASK: usize = STRIP - 1;

struct Store<'w, T: Element> {
    values: &'w [Lane<T>],
    scalars: usize,
}

#[iram]
impl<'w, T: Element> Store<'w, T> {
    fn scalar(&self, index: u16) -> &'w Lane<T> {
        &self.values[usize::from(index)]
    }
    fn window(&self, start: usize) -> &'w Row<T> {
        let Ok(window) = <&Row<T>>::try_from(&self.values[start..start + STRIP]) else {
            unreachable!("a window spans one strip")
        };
        window
    }

    fn row(&self, index: u16) -> &'w Row<T> {
        self.window(self.scalars + usize::from(index) * STRIP)
    }

    /// A scalar operand: the scalar masks every pixel to itself.
    fn one(&self, index: u16) -> Src<'w, T> {
        Src {
            row: self.window(usize::from(index)),
            mask: 0,
        }
    }

    fn many(&self, index: u16) -> Src<'w, T> {
        Src {
            row: self.row(index),
            mask: MASK,
        }
    }
}

/// Reborrow once per program. A new program may use entirely different
/// word and flag extents over the same memory, without clearing it.
struct Scratch<'w> {
    words: &'w [Cell<u32>],
    scalars: usize,
    flags: Store<'w, bool>,
}

impl<'w> Scratch<'w> {
    fn new(arena: &'w mut [u32], program: ProgramView<'_>) -> Self {
        let (s, r, _) = program.slots();
        let (words, tail) = arena.split_at_mut(s.word_extent(r));
        Self {
            words: Cell::from_mut(words).as_slice_of_cells(),
            scalars: usize::from(s.words),
            flags: Store {
                values: Lane::view(
                    Cell::from_mut(bytemuck::cast_slice_mut(tail)).as_slice_of_cells(),
                ),
                scalars: usize::from(s.flags),
            },
        }
    }

    #[inline(always)]
    fn view<T: Element<Bits = u32>>(&self) -> Store<'w, T> {
        Store {
            values: Lane::view(self.words),
            scalars: self.scalars,
        }
    }
}

/// A run of pixels, `start..end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub(super) struct Range {
    start: u8,
    end: u8,
}

#[iram]
impl Range {
    pub(super) const EMPTY: Self = Self { start: 0, end: 0 };

    #[inline(always)]
    fn new(start: u8, end: u8) -> Self {
        Self { start, end }
    }

    #[inline(always)]
    fn get(self) -> (u8, u8) {
        (self.start, self.end)
    }
}

/// A selection of one range.
#[inline(always)]
#[iram]
fn range(start: u8, end: u8) -> [Cell<Range>; 1] {
    [Cell::new(Range::new(start, end))]
}

/// The pixels an instruction runs for: ascending, disjoint, nonempty ranges.
#[derive(Clone, Copy)]
pub(super) struct Sel<'s>(&'s [Cell<Range>]);

/// Selections open in one construct: a branch partitions into `sets[0]`; a
/// reduction keeps its participating pixels in `sets[0]`, its filtered
/// contributing ones in `sets[1]`, an early exit's decided ones in the set its
/// contributing pixels are not in, and which pixels still run in `running`.
struct Level<'w> {
    sets: [&'w [Cell<Range>]; 2],
    running: &'w [Cell<bool>; STRIP],
}

/// The levels a block may open, innermost last: a workspace's selection
/// storage from some depth down.
#[derive(Clone, Copy)]
pub(super) struct Levels<'w> {
    sets: &'w [Cell<Range>],
    running: &'w [Cell<bool>],
}

impl<'w> Levels<'w> {
    pub(super) fn new(sets: &'w [Cell<Range>], running: &'w [Cell<bool>]) -> Self {
        Self { sets, running }
    }

    /// The next level, and the levels inside it.
    #[iram]
    fn split(self) -> (Level<'w>, Self) {
        let (sets, inner_sets) = self.sets.split_at(2 * STRIP);
        let (running, inner_running) = self.running.split_at(STRIP);
        let (first, second) = sets.split_at(STRIP);
        let Ok(running) = <&[Cell<bool>; STRIP]>::try_from(running) else {
            unreachable!("a level holds a strip of flags")
        };
        (
            Level {
                sets: [first, second],
                running,
            },
            Self {
                sets: inner_sets,
                running: inner_running,
            },
        )
    }
}

#[inline(always)]
#[iram]
fn each(sel: Sel<'_>, mut visit: impl FnMut(usize)) {
    for range in sel.0 {
        let (start, end) = range.get().get();
        for index in usize::from(start)..usize::from(end).min(STRIP) {
            visit(index);
        }
    }
}

#[cfg(feature = "work-trace")]
fn active(sel: Sel<'_>) -> usize {
    sel.0
        .iter()
        .map(|r| {
            let (a, b) = r.get().get();
            usize::from(b - a)
        })
        .sum()
}

/// The runs of the selected pixels where `keep` holds, written into `buffer`;
/// returns how many.
#[iram]
fn filter(sel: Sel<'_>, buffer: &[Cell<Range>], keep: impl Fn(usize) -> bool) -> usize {
    #[cfg(feature = "work-trace")]
    record(Event::Filter(active(sel)));
    let mut count = 0;
    let mut push = |start: usize, end: usize| {
        if let Some(slot) = buffer.get(count) {
            slot.set(Range::new(start as u8, end as u8));
            count += 1;
        }
    };
    for range in sel.0 {
        let (start, end) = range.get().get();
        let (start, end) = (usize::from(start), usize::from(end).min(STRIP));
        let mut run = None;
        for index in start..end {
            match (keep(index), run) {
                (true, None) => run = Some(index),
                (false, Some(first)) => {
                    push(first, index);
                    run = None;
                }
                _ => {}
            }
        }
        if let Some(first) = run {
            push(first, end);
        }
    }
    count
}

/// An operand: a row-sized window and a mask, 0 for a scalar.
#[derive(Clone, Copy)]
pub(super) struct Src<'r, T: Element> {
    row: &'r Row<T>,
    mask: usize,
}

#[iram]
impl<T: Element> Src<'_, T> {
    #[inline(always)]
    pub(super) fn at(self, index: usize) -> T {
        self.row[index & self.mask & MASK].get()
    }

    fn is_scalar(self) -> bool {
        self.mask == 0
    }
}

/// A destination: one value, or a row written at the selected pixels.
#[derive(Clone, Copy)]
pub(super) enum Dst<'r, T: Element> {
    One(&'r Lane<T>),
    Many(&'r Row<T>),
}

/// A color operand: its channels.
type ColorSrc<'r> = [Src<'r, f32>; 3];
pub(super) type ColorDst<'r> = [Dst<'r, f32>; 3];

#[inline(always)]
#[iram]
fn color_at(color: ColorSrc<'_>, index: usize) -> Color {
    Color {
        red: color[0].at(index),
        green: color[1].at(index),
        blue: color[2].at(index),
    }
}

/// Write `value(i)` at the selected pixels of a color, or once for a scalar.
#[inline(always)]
#[iram]
pub(super) fn pick_color(sel: Sel<'_>, dst: ColorDst<'_>, value: impl Fn(usize) -> Color) {
    match dst {
        [Dst::Many(red), Dst::Many(green), Dst::Many(blue)] => each(sel, |i| {
            let color = real_color(value(i));
            red[i].set(color.red);
            green[i].set(color.green);
            blue[i].set(color.blue);
        }),
        [red, green, blue] => {
            let color = real_color(value(0));
            for (dst, channel) in [(red, color.red), (green, color.green), (blue, color.blue)] {
                if let Dst::One(dst) = dst {
                    dst.set(channel);
                }
            }
        }
    }
}

/// Cheap operations: rows, and a row with a scalar, have their own loops.
#[inline(always)]
#[iram]
fn map1<A: Element, D: Element>(sel: Sel<'_>, dst: Dst<'_, D>, a: Src<'_, A>, f: impl Fn(A) -> D) {
    match dst {
        Dst::One(dst) => dst.set(f(a.at(0))),
        Dst::Many(dst) if a.is_scalar() => {
            let value = f(a.at(0));
            each(sel, |i| dst[i].set(value));
        }
        Dst::Many(dst) => each(sel, |i| dst[i].set(f(a.row[i].get()))),
    }
}

#[inline(always)]
#[iram]
fn map2<A: Element, B: Element, D: Element>(
    sel: Sel<'_>,
    dst: Dst<'_, D>,
    a: Src<'_, A>,
    b: Src<'_, B>,
    f: impl Fn(A, B) -> D,
) {
    match dst {
        Dst::One(dst) => dst.set(f(a.at(0), b.at(0))),
        Dst::Many(dst) if !a.is_scalar() && !b.is_scalar() => {
            each(sel, |i| dst[i].set(f(a.row[i].get(), b.row[i].get())));
        }
        Dst::Many(dst) if !a.is_scalar() => {
            let b = b.at(0);
            each(sel, |i| dst[i].set(f(a.row[i].get(), b)));
        }
        // Keep the embedded loop compact. On a host, direct row
        // indexing exposes contiguous reads in either operand order.
        #[cfg(not(feature = "iram"))]
        Dst::Many(dst) if !b.is_scalar() => {
            let a = a.at(0);
            each(sel, |i| dst[i].set(f(a, b.row[i].get())));
        }
        Dst::Many(dst) => each(sel, |i| dst[i].set(f(a.at(i), b.at(i)))),
    }
}

#[inline(always)]
#[iram]
fn map3<A: Element, B: Element, C: Element, D: Element>(
    sel: Sel<'_>,
    dst: Dst<'_, D>,
    a: Src<'_, A>,
    b: Src<'_, B>,
    c: Src<'_, C>,
    f: impl Fn(A, B, C) -> D,
) {
    match dst {
        Dst::One(dst) => dst.set(f(a.at(0), b.at(0), c.at(0))),
        #[cfg(not(feature = "iram"))]
        Dst::Many(dst) if !a.is_scalar() && !b.is_scalar() && !c.is_scalar() => {
            each(sel, |i| {
                dst[i].set(f(a.row[i].get(), b.row[i].get(), c.row[i].get()))
            });
        }
        #[cfg(not(feature = "iram"))]
        Dst::Many(dst) if !a.is_scalar() && !b.is_scalar() && c.is_scalar() => {
            let c = c.at(0);
            each(sel, |i| dst[i].set(f(a.row[i].get(), b.row[i].get(), c)));
        }
        #[cfg(not(feature = "iram"))]
        Dst::Many(dst) if !a.is_scalar() && b.is_scalar() && !c.is_scalar() => {
            let b = b.at(0);
            each(sel, |i| dst[i].set(f(a.row[i].get(), b, c.row[i].get())));
        }
        Dst::Many(dst) if !a.is_scalar() && b.is_scalar() && c.is_scalar() => {
            let (b, c) = (b.at(0), c.at(0));
            each(sel, |i| dst[i].set(f(a.row[i].get(), b, c)));
        }
        Dst::Many(dst) => each(sel, |i| dst[i].set(f(a.at(i), b.at(i), c.at(i)))),
    }
}

/// One operand of a costly operation: the operation, not operand dispatch,
/// dominates, so one loop serves every operand kind.
#[inline(always)]
#[iram]
pub(super) fn apply1<A: Element, D: Element>(
    sel: Sel<'_>,
    dst: Dst<'_, D>,
    a: Src<'_, A>,
    f: impl Fn(A) -> D,
) {
    match dst {
        Dst::One(dst) => dst.set(f(a.at(0))),
        Dst::Many(dst) => each(sel, |i| dst[i].set(f(a.at(i)))),
    }
}

#[inline(always)]
#[iram]
fn apply2<A: Element, B: Element, D: Element>(
    sel: Sel<'_>,
    dst: Dst<'_, D>,
    a: Src<'_, A>,
    b: Src<'_, B>,
    f: impl Fn(A, B) -> D,
) {
    match dst {
        Dst::One(dst) => dst.set(f(a.at(0), b.at(0))),
        Dst::Many(dst) => each(sel, |i| dst[i].set(f(a.at(i), b.at(i)))),
    }
}

#[inline(always)]
#[iram]
pub(super) fn apply3<A: Element, B: Element, C: Element, D: Element>(
    sel: Sel<'_>,
    dst: Dst<'_, D>,
    a: Src<'_, A>,
    b: Src<'_, B>,
    c: Src<'_, C>,
    f: impl Fn(A, B, C) -> D,
) {
    match dst {
        Dst::One(dst) => dst.set(f(a.at(0), b.at(0), c.at(0))),
        Dst::Many(dst) => each(sel, |i| dst[i].set(f(a.at(i), b.at(i), c.at(i)))),
    }
}

#[inline(always)]
#[iram]
fn squared_distance(x: f32, y: f32, a: f32, b: f32) -> f32 {
    let dx = x - a;
    let dy = y - b;
    real(dx * dx + dy * dy)
}

/// Costly per-pixel operations, called rather than inlined into every loop.
/// A host gives rounding, sine and cosine row loops instead.
#[inline(never)]
#[iram]
fn unary(op: donder_language::FloatUnary, value: f32) -> f32 {
    float_unary(op, value)
}

#[inline(never)]
#[iram]
fn binary(op: FloatBinary, a: f32, b: f32) -> f32 {
    float_binary(op, a, b)
}

#[inline(never)]
#[iram]
fn int(op: IntBinary, a: i32, b: i32) -> i32 {
    int_binary(op, a, b)
}

#[inline(never)]
#[iram]
fn component(op: ColorComponent, color: Color) -> f32 {
    real(match op {
        ColorComponent::Hue => color_hue(color),
        ColorComponent::Saturation => color_saturation(color),
        ColorComponent::Intensity => color_intensity(color),
    })
}

#[inline(never)]
#[iram]
fn hsv_color(hue: f32, saturation: f32, value: f32) -> Color {
    hsv(hue, saturation, value)
}

#[inline(never)]
#[iram]
fn recolor(color: Color, hue: f32, shift: bool) -> Color {
    crate::sampling::recolor(color, hue, shift)
}

/// Offsets of pixel `i`'s range, as a reduction counts its iterations.
#[inline(always)]
#[iram]
fn offset_count(start: Src<'_, i32>, end: Src<'_, i32>, i: usize) -> u32 {
    end.at(i).max(start.at(i)).abs_diff(start.at(i))
}

/// The union of the selected pixels' nonempty ranges, as `(first, past)`;
/// `past <= first` when no pixel has one.
#[inline(always)]
#[iram]
fn range_union(start: Src<'_, i32>, end: Src<'_, i32>, sel: Sel<'_>) -> (i32, i32) {
    let (mut first, mut past) = (i32::MAX, i32::MIN);
    each(sel, |i| {
        let count = offset_count(start, end, i);
        if count > 0 {
            first = first.min(start.at(i));
            past = past.max(end.at(i));
        }
    });
    (first, past)
}

/// `max` or `min` of two ints, one loop body for both orders.
#[inline(always)]
#[iram]
fn int_extreme(max: bool, a: i32, b: i32) -> i32 {
    if (b > a) == max && b != a { b } else { a }
}

/// A stencil's neighborhood, read by every offset.
struct Term<'n, 'm> {
    edges: Edges,
    /// Pixels in each strip pixel's fixture, when reading past its ends.
    count: i32,
    /// The strip position of the neighborhood's first pixel.
    origin: i32,
    colors: &'n [Color],
    weights: &'n [f32],
    pixel: Src<'m, f32>,
    /// Skipped edges' neighborhood segments and selected pixel runs.
    segments: &'n [Segment],
    runs: &'n [Segment],
}

/// A scan's contribution block, run over strips of input colors.
struct ScanBody<'s, 'm, 'w> {
    machine: &'s Machine<'m, 'w>,
    code: &'s [InstructionWord],
    sample: Slot,
    contribution: Slot,
    levels: Levels<'w>,
}

#[iram]
impl Contributions for ScanBody<'_, '_, '_> {
    fn evaluate(&mut self, colors: &[Color], output: &mut [Color]) {
        for (colors, output) in colors.chunks(STRIP).zip(output.chunks_mut(STRIP)) {
            self.machine.fill_sample(self.sample, colors);
            let all = range(0, colors.len() as u8);
            self.machine
                .block(self.code, Sel(&all), self.levels, &mut super::NoSignals);
            let computed = self.machine.color(self.contribution);
            for (k, color) in output.iter_mut().enumerate() {
                *color = color_at(computed, k);
            }
        }
    }
}

/// What a program runs with: its show, code, parameters and target.
#[derive(Clone, Copy)]
pub(crate) struct Bound<'a> {
    pub(crate) show: Show<'a>,
    pub(crate) program: ProgramView<'a>,
    pub(crate) params: ParamsView<'a>,
}

/// Frame-uniform bypass discovered by running a program's `query` block once
/// when its `body` is a single top-level scalar `Branch`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum QueryBypass {
    Run,
    Uniform(Color),
    PassThrough(usize),
}

pub(crate) struct Strip<'a, 'w> {
    bound: Bound<'a>,
    context: RunContext,
    clock: Clock,
    workspace: &'a Shared<'w>,
    scratch: Scratch<'a>,
    /// Pixel count and extent of the initialized target block.
    shape: Option<(i32, [u32; 9])>,
    extent: Extent,
    query_ran: bool,
}

#[iram]
impl<'a, 'w> Strip<'a, 'w> {
    pub(crate) fn new(
        bound: Bound<'a>,
        context: &RunContext,
        workspace: &'a mut StripWorkspace<'w>,
    ) -> Self {
        Self {
            bound,
            context: *context,
            clock: Clock::new(context),
            workspace: &workspace.shared,
            scratch: Scratch::new(workspace.arena, bound.program),
            shape: None,
            extent: Extent::default(),
            query_ran: false,
        }
    }

    /// If `body` is a single top-level scalar `Branch` with a trivial bypass arm
    /// (constant uniform color or single `Current` signal pass-through) finalized
    /// in `query`, run `query` once and return the bypass when that arm is selected.
    pub(crate) fn probe_query(&mut self, signals: &mut dyn StripSignals) -> QueryBypass {
        if !self.bound.program.flag(crate::format::PROGRAM_QUERY_BYPASS) {
            return QueryBypass::Run;
        }
        let code = self.bound.program.code;
        let record = self.bound.program.record;
        let (query, rest) = code.split_at(record.query_end as usize);
        let (_target, body) = rest.split_at((record.target_end - record.query_end) as usize);
        let Instruction::Branch {
            condition,
            then_len,
            else_len,
        } = decoded(&body[..1])
        else {
            return QueryBypass::Run;
        };
        let (then_len, _else_len) = (usize::from(then_len), usize::from(else_len));
        let then_code = &body[1..1 + then_len];
        let else_code = &body[1 + then_len..];
        let result = Slot::from_bits(record.result as u16);
        let machine = Machine {
            bound: self.bound,
            context: &self.context,
            clock: self.clock,
            extent: self.extent,
            ws: self.workspace,
            scratch: &self.scratch,
        };
        #[cfg(feature = "work-trace")]
        if !self.query_ran {
            crate::trace::record(Event::Query {
                query,
                target: _target,
                body,
                params: self.bound.params.words,
            });
        }
        if !self.query_ran {
            let one = range(0, 1);
            machine.block(query, Sel(&one), machine.ws.levels, signals);
            self.query_ran = true;
        }
        let arm = if machine.boolean(condition).at(0) {
            then_code
        } else {
            else_code
        };
        if arm.is_empty() && result.is_scalar() {
            return QueryBypass::Uniform(color_at(machine.color(result), 0));
        }
        if arm.len() == 1 {
            match decoded(arm) {
                Instruction::Move {
                    bank: Bank::Color,
                    dst,
                    src,
                } if dst == result && src.is_scalar() => {
                    return QueryBypass::Uniform(color_at(machine.color(src), 0));
                }
                Instruction::Read {
                    dst,
                    input,
                    pixel: SignalPixel::Current,
                } if dst == result => {
                    return QueryBypass::PassThrough(usize::from(input));
                }
                _ => {}
            }
        }
        QueryBypass::Run
    }

    pub(crate) fn pixels(&self) -> &Pixels<'w> {
        &self.workspace.pixels
    }

    /// Evaluate the first `output.len()` pixels. They share a pixel count and
    /// target bounds.
    pub(crate) fn run(
        &mut self,
        pixel_count: usize,
        extent: Extent,
        signals: &mut dyn StripSignals,
        output: &mut [Color],
    ) {
        let len = output.len();
        assert!(len != 0 && len <= STRIP);
        let shape = (pixel_count as i32, extent.key());
        let initialize = self.shape.map(|current| current != shape);
        if initialize != Some(false) {
            self.context.pixel_count = shape.0;
            self.extent = extent;
        }
        let machine = Machine {
            bound: self.bound,
            context: &self.context,
            clock: self.clock,
            extent: self.extent,
            ws: self.workspace,
            scratch: &self.scratch,
        };
        let code = self.bound.program.code;
        let record = self.bound.program.record;
        let (query, rest) = code.split_at(record.query_end as usize);
        let (target, body) = rest.split_at((record.target_end - record.query_end) as usize);
        #[cfg(feature = "work-trace")]
        {
            if initialize.is_none() && !self.query_ran {
                crate::trace::record(Event::Query {
                    query,
                    target,
                    body,
                    params: self.bound.params.words,
                })
            }
            let indices = &self.pixels().index[..len];
            let first = indices[0].get();
            let consecutive = indices
                .iter()
                .enumerate()
                .all(|(i, x)| x.get() == first.wrapping_add(i as i32));
            crate::trace::record(Event::Strip {
                count: pixel_count,
                first: consecutive.then_some(first),
                lanes: len,
                new_target: initialize != Some(false),
            });
        }
        let levels = machine.ws.levels;
        let one = range(0, 1);
        match initialize {
            None => {
                if !self.query_ran {
                    machine.block(query, Sel(&one), levels, signals);
                    self.query_ran = true;
                }
                machine.block(target, Sel(&one), levels, signals);
            }
            Some(true) => machine.block(target, Sel(&one), levels, signals),
            Some(false) => {}
        }
        self.shape = Some(shape);
        let strip = range(0, len as u8);
        machine.block(body, Sel(&strip), levels, signals);
        let result = machine.color(Slot::from_bits(record.result as u16));
        for (index, output) in output.iter_mut().enumerate() {
            *output = color_at(result, index);
        }
    }

    /// Host-only GPU bridge: run `query` (once) and `target` (when target shape
    /// changes), returning `Some(color)` when `body` is empty and the result is
    /// already a uniform scalar color, or `None` after appending the scalar words,
    /// scalar flags, and requested `Tabulate` rows into `batch_words`.
    #[cfg(feature = "host")]
    pub(crate) fn run_query_target_for_gpu(
        &mut self,
        pixel_count: usize,
        extent: Extent,
        tabulated_word_rows: &[u16],
        tabulated_flag_rows: &[u16],
        batch_words: &mut alloc::vec::Vec<u32>,
    ) -> Option<Color> {
        let shape = (pixel_count as i32, extent.key());
        let initialize = self.shape.map(|current| current != shape);
        if initialize != Some(false) {
            self.context.pixel_count = shape.0;
            self.extent = extent;
        }
        let machine = Machine {
            bound: self.bound,
            context: &self.context,
            clock: self.clock,
            extent: self.extent,
            ws: self.workspace,
            scratch: &self.scratch,
        };
        let code = self.bound.program.code;
        let record = self.bound.program.record;
        let (query, rest) = code.split_at(record.query_end as usize);
        let (target, body) = rest.split_at((record.target_end - record.query_end) as usize);
        let levels = machine.ws.levels;
        let one = range(0, 1);
        let mut no_signals = super::NoSignals;
        match initialize {
            None => {
                if !self.query_ran {
                    machine.block(query, Sel(&one), levels, &mut no_signals);
                    self.query_ran = true;
                }
                machine.block(target, Sel(&one), levels, &mut no_signals);
            }
            Some(true) => machine.block(target, Sel(&one), levels, &mut no_signals),
            Some(false) => {}
        }
        self.shape = Some(shape);

        let result_slot = Slot::from_bits(record.result as u16);
        if body.is_empty() && result_slot.is_scalar() {
            return Some(color_at(machine.color(result_slot), 0));
        }

        let (scalars, _, _) = self.bound.program.slots();
        let sw = usize::from(scalars.words);
        for cell in &self.scratch.words[..sw] {
            batch_words.push(cell.get());
        }
        let sf = usize::from(scalars.flags);
        for lane in &self.scratch.flags.values[..sf] {
            batch_words.push(u32::from(lane.get()));
        }
        for &row in tabulated_word_rows {
            let start = sw + usize::from(row) * STRIP;
            for cell in &self.scratch.words[start..start + STRIP] {
                batch_words.push(cell.get());
            }
        }
        for &row in tabulated_flag_rows {
            let start = sf + usize::from(row) * STRIP;
            for lane in &self.scratch.flags.values[start..start + STRIP] {
                batch_words.push(u32::from(lane.get()));
            }
        }
        None
    }
}

pub(super) struct Machine<'m, 'w> {
    pub(super) bound: Bound<'m>,
    context: &'m RunContext,
    clock: Clock,
    extent: Extent,
    ws: &'m Shared<'w>,
    scratch: &'m Scratch<'m>,
}

impl<'m, 'w: 'm> Machine<'m, 'w> {
    // Operand lookups run once per instruction, so they stay out of line: one
    // bounds check each rather than one per instruction arm.
    #[inline(never)]
    #[iram]
    pub(super) fn float(&self, slot: Slot) -> Src<'m, f32> {
        let ws = self.ws;
        let input = |row| Src { row, mask: MASK };
        match slot.kind() {
            SlotKind::Scalar(index) => self.scratch.view().one(index),
            SlotKind::Row(index) => self.scratch.view().many(index),
            SlotKind::Input(Input::PixelX) => input(ws.pixels.x),
            SlotKind::Input(Input::PixelY) => input(ws.pixels.y),
            SlotKind::Input(_) => input(ws.pixels.structure().z),
        }
    }

    #[inline(never)]
    #[iram]
    pub(super) fn int(&self, slot: Slot) -> Src<'m, i32> {
        let ws = self.ws;
        match slot.kind() {
            SlotKind::Scalar(index) => self.scratch.view().one(index),
            SlotKind::Row(index) => self.scratch.view().many(index),
            SlotKind::Input(input) => Src {
                mask: MASK,
                row: match input {
                    Input::PixelMember => ws.pixels.structure().member,
                    Input::PixelStrand => ws.pixels.structure().strand,
                    Input::PixelAlong => ws.pixels.structure().along,
                    _ => ws.pixels.index,
                },
            },
        }
    }

    #[inline(never)]
    #[iram]
    fn boolean(&self, slot: Slot) -> Src<'m, bool> {
        operand(&self.scratch.flags, slot)
    }

    #[iram]
    fn color(&self, slot: Slot) -> ColorSrc<'m> {
        [
            self.float(slot),
            self.float(slot.channel(1)),
            self.float(slot.channel(2)),
        ]
    }

    #[inline(never)]
    #[iram]
    pub(super) fn handle(&self, slot: Slot) -> Src<'m, Handle> {
        operand(&self.scratch.view(), slot)
    }

    #[inline(never)]
    #[iram]
    pub(super) fn float_dst(&self, slot: Slot) -> Dst<'m, f32> {
        destination(&self.scratch.view(), slot)
    }

    #[inline(never)]
    #[iram]
    pub(super) fn int_dst(&self, slot: Slot) -> Dst<'m, i32> {
        destination(&self.scratch.view(), slot)
    }

    #[inline(never)]
    #[iram]
    fn bool_dst(&self, slot: Slot) -> Dst<'m, bool> {
        destination(&self.scratch.flags, slot)
    }

    #[iram]
    pub(super) fn color_dst(&self, slot: Slot) -> ColorDst<'m> {
        [
            self.float_dst(slot),
            self.float_dst(slot.channel(1)),
            self.float_dst(slot.channel(2)),
        ]
    }

    #[inline(never)]
    #[iram]
    fn handle_dst(&self, slot: Slot) -> Dst<'m, Handle> {
        destination(&self.scratch.view(), slot)
    }

    /// The rows of the color row `slot`.
    #[iram]
    fn color_rows(&self, slot: Slot) -> [&'m Row<f32>; 3] {
        let row = |dst| match dst {
            Dst::Many(row) => row,
            Dst::One(_) => unreachable!("the compiler keeps samples in rows"),
        };
        let [red, green, blue] = self.color_dst(slot);
        [row(red), row(green), row(blue)]
    }

    /// Write the first pixels of the color row `slot` from `colors`.
    #[iram]
    fn fill_sample(&self, slot: Slot, colors: &[Color]) {
        let [red, green, blue] = self.color_rows(slot);
        for (k, color) in colors.iter().enumerate() {
            red[k].set(color.red);
            green[k].set(color.green);
            blue[k].set(color.blue);
        }
    }

    /// The first entry of a table row.
    #[iram]
    fn set_first<T: Element>(dst: Dst<'_, T>, value: T) {
        if let Dst::Many(row) = dst {
            row[0].set(value);
        }
    }

    #[iram]
    fn set_scalar<T: Element>(dst: Dst<'_, T>, value: T) {
        if let Dst::One(dst) = dst {
            dst.set(value);
        }
    }

    /// The least or greatest of a row over the selected pixels.
    #[inline(never)]
    #[iram]
    fn extent(&self, high: bool, bank: Bank, dst: Slot, src: Slot, sel: Sel<'_>) {
        if bank == Bank::Int {
            let src = self.int(src);
            let mut extent = if high { i32::MIN } else { i32::MAX };
            each(sel, |i| {
                let value = src.at(i);
                extent = if high {
                    extent.max(value)
                } else {
                    extent.min(value)
                };
            });
            Self::set_scalar(self.int_dst(dst), extent);
        } else {
            let src = self.float(src);
            let mut extent = if high {
                f32::NEG_INFINITY
            } else {
                f32::INFINITY
            };
            each(sel, |i| {
                let value = src.at(i);
                extent = if high {
                    crate::sampling::max_float(extent, value)
                } else {
                    crate::sampling::min_float(extent, value)
                };
            });
            Self::set_scalar(self.float_dst(dst), extent);
        }
    }

    #[iram]
    fn block(
        &self,
        code: &[InstructionWord],
        sel: Sel<'_>,
        levels: Levels<'w>,
        signals: &mut dyn StripSignals,
    ) {
        let mut at = 0;
        while at < code.len() {
            let instruction = &decoded(&code[at..]);
            #[cfg(feature = "work-trace")]
            record(Event::Dispatch {
                op: instruction,
                lanes: active(sel),
                runs: sel.0.len(),
            });
            at += instruction.width();
            match *instruction {
                Instruction::Tile {
                    count,
                    index,
                    start,
                    end,
                    xs,
                    ys,
                    dx,
                    dy,
                    map,
                    inverse,
                    tx,
                    ty,
                    mapped,
                    len,
                } => {
                    let end_pc = at + usize::from(len);
                    let k = self.int(count).at(0) as usize;
                    let i = self.int(index).at(0);
                    let offset = i.wrapping_sub(self.int(start).at(0)) as usize;
                    let width = STRIP / k;
                    let position = offset % width;
                    let (Dst::Many(inverse), Dst::Many(mapped)) =
                        (self.int_dst(inverse), self.int_dst(mapped))
                    else {
                        unreachable!()
                    };
                    if position == 0 {
                        let remaining = self.int(end).at(0).wrapping_sub(i) as usize;
                        let pairs = width.min(remaining) * k;
                        let (xs, ys, dx, dy) = (
                            self.float(xs),
                            self.float(ys),
                            self.float(dx),
                            self.float(dy),
                        );
                        let (Dst::Many(tx), Dst::Many(ty)) =
                            (self.float_dst(tx), self.float_dst(ty))
                        else {
                            unreachable!()
                        };
                        let candidates = range(0, pairs as u8);
                        let n = compact(
                            Sel(&candidates),
                            |j| {
                                let row = j % k;
                                let d = offset + j / k;
                                (real(xs.at(row) + dx.at(d)), real(ys.at(row) + dy.at(d)))
                            },
                            inverse,
                            tx,
                            ty,
                        );
                        #[cfg(feature = "work-trace")]
                        record(Event::Tile {
                            pairs,
                            rows: n as usize,
                        });
                        let packed = range(0, n as u8);
                        self.block(&code[at..end_pc], Sel(&packed), levels, signals);
                    }
                    let map = self.int(map);
                    let base = position * k;
                    each(sel, |j| {
                        mapped[j].set(inverse[base + map.at(j) as usize].get())
                    });
                    at = end_pc;
                }
                Instruction::Batch { count, len } => {
                    let end = at + usize::from(len);
                    let rows = range(0, self.int(count).at(0) as u8);
                    self.block(&code[at..end], Sel(&rows), levels, signals);
                    at = end;
                }
                Instruction::Branch {
                    condition,
                    then_len,
                    else_len,
                } => {
                    let then_code = &code[at..at + usize::from(then_len)];
                    at += usize::from(then_len);
                    let else_code = &code[at..at + usize::from(else_len)];
                    at += usize::from(else_len);
                    self.branch(condition, then_code, else_code, sel, levels, signals);
                }
                Instruction::Switch { len, .. } => {
                    let nested = &code[at..at + usize::from(len)];
                    at += usize::from(len);
                    self.switch(instruction, nested, sel, levels, signals);
                }
                Instruction::Reduce {
                    loop_len,
                    contribute_len,
                    ..
                } => {
                    let loop_code = &code[at..at + usize::from(loop_len)];
                    at += usize::from(loop_len);
                    let contribute = &code[at..at + usize::from(contribute_len)];
                    at += usize::from(contribute_len);
                    self.reduce(instruction, loop_code, contribute, sel, levels, signals);
                    // A missing term propagates. Only empty lanes retain a private infinity.
                    if let Instruction::Reduce {
                        bank: Bank::Float,
                        reducer: Reducer::Min | Reducer::Max,
                        acc,
                        ..
                    } = *instruction
                    {
                        map1(sel, self.float_dst(acc), self.float(acc), real);
                    }
                }
                Instruction::Stencil {
                    weight_len,
                    tap_len,
                    ..
                } => {
                    let source = &code[at..at + usize::from(weight_len)];
                    at += usize::from(weight_len);
                    let taps = &code[at..at + usize::from(tap_len)];
                    at += usize::from(tap_len);
                    self.stencil(instruction, source, taps, sel, levels, signals);
                }
                Instruction::Scan { body_len, .. } => {
                    let source = &code[at..at + usize::from(body_len)];
                    at += usize::from(body_len);
                    self.scan(instruction, source, sel, levels, signals);
                }
                Instruction::Search {
                    producer_len,
                    payload_len,
                    ..
                } => {
                    let mid = at + usize::from(producer_len);
                    let end = mid + usize::from(payload_len);
                    self.search(
                        instruction,
                        &code[at..mid],
                        &code[mid..end],
                        sel,
                        levels,
                        signals,
                    );
                    at = end;
                }
                Instruction::Tabulate { len, .. } => {
                    let body = &code[at..at + usize::from(len)];
                    at += usize::from(len);
                    self.tabulate(instruction, body, sel, levels, signals);
                }
                _ => self.step(instruction, sel, signals),
            }
        }
    }

    #[iram]
    fn branch(
        &self,
        condition: Slot,
        then_code: &[InstructionWord],
        else_code: &[InstructionWord],
        sel: Sel<'_>,
        levels: Levels<'w>,
        signals: &mut dyn StripSignals,
    ) {
        let condition = self.boolean(condition);
        if condition.is_scalar() {
            let code = if condition.at(0) {
                then_code
            } else {
                else_code
            };
            self.block(code, sel, levels, signals);
            return;
        }
        let condition = condition.row;
        let (level, inner) = levels.split();
        let buffer = level.sets[0];
        let holding = filter(sel, buffer, |i| condition[i].get());
        let failing = filter(sel, &buffer[holding..], |i| !condition[i].get());
        if failing == 0 {
            self.block(then_code, sel, inner, signals);
        } else if holding == 0 {
            self.block(else_code, sel, inner, signals);
        } else {
            self.block(then_code, Sel(&buffer[..holding]), inner, signals);
            let failing = Sel(&buffer[holding..holding + failing]);
            self.block(else_code, failing, inner, signals);
        }
    }

    /// Each arm of a switch for its pixels: on a scalar index the one arm
    /// its case names, on a row each arm some pixel's case names, for those
    /// pixels.
    #[iram]
    fn switch(
        &self,
        instruction: &Instruction,
        nested: &[InstructionWord],
        sel: Sel<'_>,
        levels: Levels<'w>,
        signals: &mut dyn StripSignals,
    ) {
        let Instruction::Switch {
            index, base, cases, ..
        } = *instruction
        else {
            unreachable!("switches are switch instructions")
        };
        let (cases, arms) = nested.split_at(usize::from(cases));
        let index = self.int(index);
        let case = |i: usize| cases[index.at(i).wrapping_sub(i32::from(base)) as usize].case();
        let arm = |(start, len): (u16, u16)| &arms[usize::from(start)..usize::from(start + len)];
        if index.is_scalar() {
            self.block(arm(case(0)), sel, levels, signals);
            return;
        }
        let (level, inner) = levels.split();
        let buffer = level.sets[0];
        // An arm's first case starts where the arms before it end.
        let mut next = 0;
        for word in cases {
            let own = word.case();
            if own.0 != next || own.1 == 0 {
                continue;
            }
            next = own.0 + own.1;
            let count = filter(sel, buffer, |i| case(i) == own);
            if count != 0 {
                self.block(arm(own), Sel(&buffer[..count]), inner, signals);
            }
        }
    }

    /// Query whole tiles before testing individual points. Write the runs
    /// straight into the reduction's existing selection buffer. A hit at a
    /// tile boundary continues the previous run.
    #[iram]
    fn disk(&self, op: &Instruction, sel: Sel<'_>, out: &[Cell<Range>]) -> usize {
        let Instruction::Disk {
            inclusive,
            distance,
            bounds,
            x,
            y,
            cx,
            cy,
            cutoff,
            enabled,
            ..
        } = *op
        else {
            unreachable!()
        };
        let Dst::Many(d2) = self.float_dst(distance) else {
            unreachable!()
        };
        let test = self.boolean(enabled).at(0);
        let [cx, cy, end] = [cx, cy, cutoff].map(|s| self.float(s).at(0));
        let [x, y, bounds] = [x, y, bounds].map(|s| self.float(s));
        let mut count = 0;
        #[cfg(feature = "work-trace")]
        let (mut tiles, mut candidates, mut hits) = (0, 0, 0);
        let mut push = |first: usize, last: usize| {
            out[count].set(Range::new(first as u8, last as u8));
            count += 1;
        };
        for r in sel.0 {
            let (first, last) = r.get().get();
            let mut start = usize::from(first);
            let last = usize::from(last).min(STRIP);
            let mut run = None;
            while start < last {
                #[cfg(feature = "work-trace")]
                {
                    tiles += 1;
                }
                let tile = start / TILE;
                let stop = last.min((tile + 1) * TILE);
                let k = 4 * tile;
                // Monotone f32 subtraction, squaring nonnegative gaps and
                // addition bound the Pair kernel. Missing never rejects.
                let dx = gap(bounds.at(k), bounds.at(k + 1), cx);
                let dy = gap(bounds.at(k + 2), bounds.at(k + 3), cy);
                if test && dx * dx + dy * dy > end {
                    if let Some(first) = run.take() {
                        push(first, start);
                    }
                } else {
                    #[cfg(feature = "work-trace")]
                    {
                        candidates += stop - start;
                    }
                    for (offset, lane) in d2[start..stop].iter().enumerate() {
                        let i = start + offset;
                        let dx = x.at(i) - cx;
                        let dy = y.at(i) - cy;
                        let d = real(dx * dx + dy * dy);
                        if !test || d < end || (inclusive && d == end) {
                            #[cfg(feature = "work-trace")]
                            {
                                hits += 1;
                            }
                            lane.set(d);
                            run.get_or_insert(i);
                        } else if let Some(first) = run.take() {
                            push(first, i);
                        }
                    }
                }
                start = stop;
            }
            if let Some(first) = run {
                push(first, last);
            }
        }
        #[cfg(feature = "work-trace")]
        record(Event::Disk {
            tiles,
            candidates,
            hits,
            ranges: count,
        });
        count
    }

    #[iram]
    fn reduce(
        &self,
        instruction: &Instruction,
        loop_code: &[InstructionWord],
        contribute: &[InstructionWord],
        sel: Sel<'_>,
        levels: Levels<'w>,
        signals: &mut dyn StripSignals,
    ) {
        let Instruction::Reduce {
            reducer,
            bank,
            acc,
            index,
            start,
            end,
            filter: filter_slot,
            value,
            ..
        } = *instruction
        else {
            unreachable!("dispatched by block")
        };
        let (start, end) = (self.int(start), self.int(end));
        let last = reducer == Reducer::Last;
        let early = matches!(
            reducer,
            Reducer::Any | Reducer::All | Reducer::First | Reducer::Last
        );
        let count = |i: usize| offset_count(start, end, i);
        let index_at = |i: usize, k: u32| {
            let k = k as i32;
            if last {
                end.at(i).wrapping_sub(1).wrapping_sub(k)
            } else {
                start.at(i).wrapping_add(k)
            }
        };
        if acc.is_scalar() {
            let count = count(0);
            let index = self.int_dst(index);
            for k in 0..count {
                #[cfg(feature = "work-trace")]
                record(Event::Iteration);
                Self::set_scalar(index, index_at(0, k));
                self.block(loop_code, sel, levels, signals);
                if !filter_slot.is_none() && !self.boolean(filter_slot).at(0) {
                    continue;
                }
                self.block(contribute, sel, levels, signals);
                if !early {
                    self.combine(reducer, bank, acc, value, sel);
                } else if self.decides(reducer, value, 0) {
                    self.assign(bank, acc, value, sel);
                    break;
                }
            }
            return;
        }
        let (level, inner) = levels.split();
        // Over rows, `any` and `all` combine every iteration branch-free and
        // stop once every pixel has decided: splitting the selection where
        // pixels decide costs more than finishing their iterations.
        let early = matches!(reducer, Reducer::First | Reducer::Last);
        let uniform_bounds = start.is_scalar() && end.is_scalar();
        let index_dst = self.int_dst(index);
        // A scalar index with per-pixel bounds is shared: the loop runs the
        // union of the pixels' ranges, and each pixel takes part in its own.
        let shared = !uniform_bounds && matches!(index_dst, Dst::One(_));
        // Early exits track the pixels still running; per-pixel bounds run
        // each pixel's own count.
        let mut running = 0;
        if early {
            each(sel, |i| {
                level.running[i].set(true);
                running += 1;
            });
        }
        let (mut first, mut past) = (i32::MAX, i32::MIN);
        let mut iterations = 0;
        if shared {
            (first, past) = range_union(start, end, sel);
            // No pixel takes part when none has a count.
            iterations = if past > first {
                past.abs_diff(first)
            } else {
                0
            };
        } else {
            each(sel, |i| iterations = iterations.max(count(i)));
        }
        // The shared index at iteration `k`, ascending or, for `last`, descending.
        let shared_at = |k: u32| {
            if last {
                (past - 1).wrapping_sub(k as i32)
            } else {
                first.wrapping_add(k as i32)
            }
        };
        let takes_part = |i: usize, k: u32| {
            if shared {
                let (index, start) = (shared_at(k), start.at(i));
                index >= start && index < end.at(i)
            } else {
                k < count(i)
            }
        };
        // The scalar guard prefix depends on the shared index alone.
        // Reject before walking even one pixel to construct the mask.
        'iteration: for k in 0..iterations {
            #[cfg(feature = "work-trace")]
            record(Event::Iteration);
            if let Dst::One(index) = index_dst {
                index.set(if shared { shared_at(k) } else { index_at(0, k) });
            }
            let mut body = loop_code;
            while body.first().is_some_and(InstructionWord::is_guard) {
                let Instruction::Guard {
                    condition,
                    holds,
                    len,
                } = InstructionWord::decode(body)
                else {
                    unreachable!()
                };
                let (prefix, tail) = body[1..].split_at(usize::from(len));
                self.block(prefix, sel, inner, signals);
                if self.boolean(condition).at(0) != holds {
                    continue 'iteration;
                }
                body = tail;
            }
            let participating = if uniform_bounds && !early {
                sel
            } else {
                let kept = filter(sel, level.sets[0], |i| {
                    (!early || level.running[i].get()) && takes_part(i, k)
                });
                Sel(&level.sets[0][..kept])
            };
            if participating.0.is_empty() {
                continue;
            }
            if let Dst::Many(index) = index_dst {
                each(participating, |i| index[i].set(index_at(i, k)));
            }
            let mut in_set_one = false;
            let contributing = if body.first().is_some_and(InstructionWord::is_disk) {
                let disk = InstructionWord::decode(body);
                let Instruction::Disk { len, .. } = disk else {
                    unreachable!()
                };
                let (inputs, rest) = body[disk.width()..].split_at(usize::from(len));
                self.block(inputs, participating, inner, signals);
                #[cfg(feature = "work-trace")]
                {
                    let lanes = active(participating);
                    record(Event::Dispatch {
                        op: &disk,
                        lanes,
                        runs: participating.0.len(),
                    });
                    record(Event::Filter(lanes));
                }
                let kept = self.disk(&disk, participating, level.sets[1]);
                let hits = Sel(&level.sets[1][..kept]);
                if rest.is_empty() || hits.0.is_empty() {
                    in_set_one = true;
                    hits
                } else {
                    self.block(rest, hits, inner, signals);
                    let condition = self.boolean(filter_slot);
                    let kept = filter(hits, level.sets[0], |i| condition.at(i));
                    Sel(&level.sets[0][..kept])
                }
            } else {
                self.block(body, participating, inner, signals);
                // With nothing to run behind it, a filter masks the combination
                // instead of narrowing the selection every iteration.
                if !early && !filter_slot.is_none() && contribute.is_empty() {
                    self.combine_where(reducer, bank, acc, value, filter_slot, participating);
                    if matches!(reducer, Reducer::Any | Reducer::All)
                        && self.all_decided(reducer, acc, sel)
                    {
                        break;
                    }
                    continue;
                }
                if filter_slot.is_none() {
                    participating
                } else {
                    in_set_one = true;
                    let condition = self.boolean(filter_slot);
                    let kept = filter(participating, level.sets[1], |i| condition.at(i));
                    Sel(&level.sets[1][..kept])
                }
            };
            if contributing.0.is_empty() {
                continue;
            }
            self.block(contribute, contributing, inner, signals);
            if !early {
                self.combine(reducer, bank, acc, value, contributing);
                if matches!(reducer, Reducer::Any | Reducer::All)
                    && self.all_decided(reducer, acc, sel)
                {
                    break;
                }
                continue;
            }
            // Decisions can split a range into several runs, so they go to
            // the set `contributing` is not read from. An index, not a branch,
            // so the loop is not duplicated per case in instruction RAM.
            let free = level.sets[usize::from(!in_set_one)];
            let decided = filter(contributing, free, |i| self.decides(reducer, value, i));
            let decided = Sel(&free[..decided]);
            self.assign(bank, acc, value, decided);
            each(decided, |i| {
                level.running[i].set(false);
                running -= 1;
            });
            if running == 0 {
                break;
            }
        }
    }

    /// A neighborhood reduction. The union of the selected pixels' offset
    /// ranges and the pixels they read make a neighborhood of at most two
    /// strips: its input is read once and its neighbor weights computed once,
    /// a strip at a time; then each offset runs its scalar code and
    /// accumulates its term at every selected pixel.
    #[iram]
    fn stencil(
        &self,
        instruction: &Instruction,
        source: &[InstructionWord],
        taps: &[InstructionWord],
        sel: Sel<'_>,
        levels: Levels<'w>,
        signals: &mut dyn StripSignals,
    ) {
        let Instruction::Stencil {
            reducer,
            edges,
            acc,
            index,
            start,
            end,
            weight,
            scale,
            pixel,
            ..
        } = *instruction
        else {
            unreachable!()
        };
        let Instruction::Read {
            dst: sample, input, ..
        } = decoded(source)
        else {
            unreachable!()
        };
        let (start, end) = (self.int(start), self.int(end));
        let (first, past) = range_union(start, end, sel);
        if past <= first {
            return;
        }
        let (Some(low), Some(high)) = (sel.0.first(), sel.0.last()) else {
            return;
        };
        let (low, high) = (
            usize::from(low.get().get().0),
            usize::from(high.get().get().1).min(STRIP),
        );
        // The compiler admits offsets spanning at most a strip, reaching at
        // most half a strip each way past a fixture's ends.
        let offsets = (past.wrapping_sub(first) as usize).min(STRIP);
        let (origin, len) = match edges {
            Edges::Skip => (low as i32 + first, high - low + offsets - 1),
            Edges::Extend | Edges::Mirror => {
                let reach = first
                    .unsigned_abs()
                    .max((past - 1).unsigned_abs())
                    .min(STRIP as u32 / 2);
                (
                    low as i32 - reach as i32,
                    (high - low + 2 * reach as usize).min(NEIGHBORHOOD),
                )
            }
        };
        let Some(neighborhood) = &self.ws.neighborhood else {
            unreachable!()
        };
        let mut neighborhood = neighborhood.borrow_mut();
        #[cfg(feature = "work-trace")]
        record(Event::Neighborhood(len));
        let Neighborhood {
            colors,
            locals,
            weights,
            segments,
            runs,
        } = &mut *neighborhood;
        signals.sample_range(
            usize::from(input),
            origin as isize,
            &mut colors[..len],
            &mut locals[..len],
        );
        let unit_weight =
            source.len() == 1 && weight.is_scalar() && self.float(weight).at(0) == 1.0;
        // A black neighbor still participates: its factor can be missing.
        if !unit_weight {
            for chunk in (0..len).step_by(STRIP) {
                let size = (len - chunk).min(STRIP);
                self.fill_sample(sample, &colors[chunk..chunk + size]);
                self.block(&source[1..], Sel(&range(0, size as u8)), levels, signals);
                let computed = self.float(weight);
                for k in 0..size {
                    weights[chunk + k] = computed.at(k);
                }
            }
        }
        let index = self.int_dst(index);
        let acc = self.color_rows(acc);
        // Skipped edges read a neighbor only in the pixel's own fixture: where
        // the neighbor's key, its fixture index less its position, is the
        // pixel's. Both sides are runs of one key, so each offset combines
        // whole runs.
        let (segments, runs) = if edges == Edges::Skip {
            let local = &self.ws.pixels.index;
            let mut neighbors = 0;
            for (at, &read) in locals[..len].iter().enumerate() {
                if read != super::OUTSIDE {
                    extend(segments, &mut neighbors, at as i32, read - at as i32);
                }
            }
            let mut pixels = 0;
            each(sel, |i| {
                let key = local[i].get() - (i as i32 - origin);
                extend(runs, &mut pixels, i as i32, key);
            });
            (&segments[..neighbors], &runs[..pixels])
        } else {
            (&segments[..0], &runs[..0])
        };
        // Fast path for uniform-weight Sum stencils with Skip edges and scalar
        // bounds (box, tent, exponential, and pre-tabulated kernels). Preserves
        // exact summation order `k = 0..offsets` so strips match lone pixels
        // bit-for-bit, while keeping accumulators in registers and skipping
        // black spans.
        if unit_weight
            && reducer == Reducer::Sum
            && edges == Edges::Skip
            && taps.is_empty()
            && start.is_scalar()
            && end.is_scalar()
        {
            let scales = self.float(scale);
            let pixel_src = self.float(pixel);
            let mut scale_buf = [0.0f32; STRIP];
            let mut max_scale = 0.0f32;
            let mut ok = true;
            for (k, slot) in scale_buf[..offsets].iter_mut().enumerate() {
                let s = scales.at(k);
                if !(s.is_finite() && s >= 0.0) {
                    ok = false;
                    break;
                }
                *slot = s;
                max_scale = max_scale.max(s);
            }
            let mut max_pixel = 0.0f32;
            if ok {
                if pixel_src.is_scalar() {
                    let p = pixel_src.at(0);
                    ok = p.is_finite() && p >= 0.0;
                    max_pixel = p;
                } else {
                    each(sel, |i| {
                        let p = pixel_src.at(i);
                        ok &= p.is_finite() && p >= 0.0;
                        max_pixel = max_pixel.max(p);
                    });
                }
            }
            let mut max_color = 0.0f32;
            let mut any_lit = false;
            if ok {
                for &c in &colors[..len] {
                    if c != Color::BLACK {
                        any_lit = true;
                        if !(c.red.is_finite()
                            && c.green.is_finite()
                            && c.blue.is_finite()
                            && c.red >= 0.0
                            && c.green >= 0.0
                            && c.blue >= 0.0)
                        {
                            ok = false;
                            break;
                        }
                        max_color = max_color.max(c.red).max(c.green).max(c.blue);
                    }
                }
            }
            let mut max_acc = 0.0f32;
            if ok {
                each(sel, |i| {
                    let (r, g, b) = (acc[0][i].get(), acc[1][i].get(), acc[2][i].get());
                    ok &= r.is_finite()
                        && g.is_finite()
                        && b.is_finite()
                        && r >= 0.0
                        && g >= 0.0
                        && b >= 0.0
                        && r.is_sign_positive()
                        && g.is_sign_positive()
                        && b.is_sign_positive();
                    max_acc = max_acc.max(r).max(g).max(b);
                });
            }
            if ok && (max_acc + (offsets as f32) * max_color * max_scale * max_pixel) < 1e30 {
                if !any_lit {
                    return;
                }
                let unit_pixel = pixel_src.is_scalar() && pixel_src.at(0) == 1.0;
                let base_shift = first - origin;
                for run in runs {
                    for segment in segments {
                        if segment.key != run.key {
                            continue;
                        }
                        let seg_lo = segment.start.max(0) as usize;
                        let seg_hi = segment.end.max(0) as usize;
                        let mut lit_lo = seg_lo;
                        while lit_lo < seg_hi && colors[lit_lo] == Color::BLACK {
                            lit_lo += 1;
                        }
                        if lit_lo == seg_hi {
                            continue;
                        }
                        let mut lit_hi = seg_hi;
                        while lit_hi > lit_lo && colors[lit_hi - 1] == Color::BLACK {
                            lit_hi -= 1;
                        }
                        let run_lo = run.start.max(0) as usize;
                        let run_hi = run.end.max(0) as usize;
                        for (offset, ((ar, ag), ab)) in acc[0][run_lo..run_hi]
                            .iter()
                            .zip(&acc[1][run_lo..run_hi])
                            .zip(&acc[2][run_lo..run_hi])
                            .enumerate()
                        {
                            let i = run_lo + offset;
                            let at_base = i as i32 + base_shift;
                            let k_lo = (lit_lo as i32 - at_base).max(0) as usize;
                            let k_hi = (lit_hi as i32 - at_base).min(offsets as i32);
                            if (k_lo as i32) >= k_hi {
                                continue;
                            }
                            let k_hi = k_hi as usize;
                            let src_lo = (at_base + k_lo as i32) as usize;
                            let src_hi = src_lo + (k_hi - k_lo);
                            let mut r = ar.get();
                            let mut g = ag.get();
                            let mut b = ab.get();
                            if unit_pixel {
                                for (&c, &s) in
                                    colors[src_lo..src_hi].iter().zip(&scale_buf[k_lo..k_hi])
                                {
                                    r += c.red * s;
                                    g += c.green * s;
                                    b += c.blue * s;
                                }
                            } else {
                                let p = pixel_src.at(i);
                                for (&c, &s) in
                                    colors[src_lo..src_hi].iter().zip(&scale_buf[k_lo..k_hi])
                                {
                                    let factor = s * p;
                                    r += c.red * factor;
                                    g += c.green * factor;
                                    b += c.blue * factor;
                                }
                            }
                            ar.set(r);
                            ag.set(g);
                            ab.set(b);
                        }
                    }
                }
                return;
            }
        }
        if unit_weight {
            weights[..len].fill(1.0);
        }
        let term = Term {
            edges,
            count: self.context.pixel_count,
            origin,
            colors: &colors[..len],
            weights: &weights[..len],
            pixel: self.float(pixel),
            segments,
            runs,
        };
        // A row scale is a table of the offsets.
        let scales = self.float(scale);
        for k in 0..offsets {
            let offset = first + k as i32;
            Self::set_scalar(index, offset);
            self.block(taps, sel, levels, signals);
            let scale = scales.at(k);
            self.accumulate(reducer, &term, offset, scale, start, end, sel, acc);
        }
    }

    /// Combine offset `offset`'s term into `acc` at the selected pixels
    /// whose range holds it and whose neighbor there is in their fixture.
    #[allow(clippy::too_many_arguments)]
    #[iram]
    fn accumulate(
        &self,
        reducer: Reducer,
        term: &Term<'_, '_>,
        offset: i32,
        scale: f32,
        start: Src<'_, i32>,
        end: Src<'_, i32>,
        sel: Sel<'_>,
        acc: [&Row<f32>; 3],
    ) {
        let max = reducer == Reducer::Max;
        // Uniform bounds hold every offset the stencil runs.
        let bounded = !(start.is_scalar() && end.is_scalar());
        let inside = |i: usize| {
            !bounded || (offset.wrapping_sub(start.at(i)) as u32) < offset_count(start, end, i)
        };
        let shift = offset - term.origin;
        if term.edges == Edges::Skip {
            for run in term.runs {
                for segment in term
                    .segments
                    .iter()
                    .filter(|segment| segment.key == run.key)
                {
                    // The run's pixels whose neighbor lies in the segment.
                    let first = i32::from(run.start).max(i32::from(segment.start) - shift);
                    let past = i32::from(run.end).min(i32::from(segment.end) - shift);
                    for i in first.max(0) as usize..past.max(0) as usize {
                        if inside(i) {
                            let at = (i as i32 + shift) as usize;
                            combine_term(
                                acc,
                                i,
                                term.colors[at],
                                term.weights[at] * scale * term.pixel.at(i),
                                max,
                            );
                        }
                    }
                }
            }
            return;
        }
        let local = &self.ws.pixels.index;
        each(sel, |i| {
            let local = local[i].get();
            if let (true, Some(read)) = (
                inside(i),
                term.edges.local(local.wrapping_add(offset), term.count),
            ) {
                let at = (i as i32 + read - local - term.origin) as usize;
                combine_term(
                    acc,
                    i,
                    term.colors[at],
                    term.weights[at] * scale * term.pixel.at(i),
                    max,
                );
            }
        });
    }

    #[iram]
    fn iota(&self, index: Slot, start: i32, size: usize) {
        let Dst::Many(row) = self.int_dst(index) else {
            unreachable!()
        };
        for (i, cell) in row[..size].iter().enumerate() {
            cell.set(start + i as i32);
        }
    }

    /// Sorting changes only the order of independent pixels. Visit points
    /// in source order and retire a pixel permanently after its first hit.
    #[iram]
    fn search(
        &self,
        instruction: &Instruction,
        producer: &[InstructionWord],
        payload: &[InstructionWord],
        sel: Sel<'_>,
        levels: Levels<'w>,
        signals: &mut dyn StripSignals,
    ) {
        let Instruction::Search {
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
        } = *instruction
        else {
            unreachable!()
        };
        let (mut base, end) = (self.int(start).at(0), self.int(end).at(0));
        let (dx, dy) = (self.float(dx).at(0), self.float(dy).at(0));
        if !(dx >= 0.0 && dy >= 0.0) {
            return;
        }
        let (x, y) = (self.float(x), self.float(y));
        let (xs, ys) = (self.float(xs), self.float(ys));
        let mut ids = [0u8; STRIP];
        let mut count = 0;
        let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
        each(sel, |i| {
            if !x.at(i).is_nan() && !y.at(i).is_nan() {
                ids[count] = i as u8;
                count += 1;
                low = low.min(y.at(i));
                high = high.max(y.at(i));
            }
        });
        let ids = &mut ids[..count];
        let sorted = count >= 16;
        if sorted {
            ids.sort_unstable_by(|a, b| x.at(*a as usize).total_cmp(&x.at(*b as usize)));
        }
        // Top bit marks a retired lane without disturbing the search key.
        const {
            assert!(STRIP <= 128);
        }
        while base < end && count > 0 {
            let size = end.saturating_sub(base).min(STRIP as i32) as usize;
            self.iota(indices, base, size);
            self.block(producer, Sel(&range(0, size as u8)), levels, signals);
            for j in 0..size {
                let (px, py) = (xs.at(j), ys.at(j));
                if py - high > dy || low - py > dy {
                    continue;
                }
                // Keep the same rounded subtraction as abs(px - x) <= dx.
                let left = if sorted {
                    ids.partition_point(|&i| px - x.at((i & 127) as usize) > dx)
                } else {
                    0
                };
                let mut ready = false;
                for id in &mut ids[left..] {
                    #[cfg(feature = "work-trace")]
                    record(Event::Probe);
                    let i = (*id & 127) as usize;
                    let delta = px - x.at(i);
                    if sorted && delta < -dx {
                        break;
                    }
                    if *id < 128 && delta.abs() <= dx && (py - y.at(i)).abs() <= dy {
                        if !ready {
                            Self::set_scalar(self.int_dst(index), base + j as i32);
                            self.block(payload, Sel(&range(0, 1)), levels, signals);
                            ready = true;
                        }
                        self.assign(bank, acc, value, Sel(&range(*id, *id + 1)));
                        *id |= 128;
                        count -= 1;
                        if count == 0 {
                            return;
                        }
                    }
                }
            }
            base += size as i32;
        }
    }

    #[iram]
    fn tabulate(
        &self,
        instruction: &Instruction,
        body: &[InstructionWord],
        sel: Sel<'_>,
        levels: Levels<'w>,
        signals: &mut dyn StripSignals,
    ) {
        let Instruction::Tabulate {
            bank,
            prefix,
            dst,
            index,
            start,
            end,
            value,
            ..
        } = *instruction
        else {
            unreachable!("dispatched by block")
        };
        let (start, end) = (self.int(start).at(0), self.int(end).at(0));
        if !index.is_scalar() {
            let size = end.saturating_sub(start).clamp(0, STRIP as i32) as usize;
            if size > 0 {
                self.iota(index, start, size);
                self.block(body, Sel(&range(0, size as u8)), levels, signals);
            }
            return;
        }
        let index = self.int_dst(index);
        // Prefix sums start from nothing and land one entry later.
        let shift = usize::from(prefix);
        if prefix {
            match bank {
                Bank::Int => Self::set_first(self.int_dst(dst), 0),
                Bank::Color => {
                    for channel in 0..3 {
                        Self::set_first(self.float_dst(dst.channel(channel)), 0.0);
                    }
                }
                _ => Self::set_first(self.float_dst(dst), 0.0),
            }
        }
        for (k, at) in (start..end).take(STRIP - shift).enumerate() {
            Self::set_scalar(index, at);
            self.block(body, sel, levels, signals);
            match bank {
                Bank::Int => {
                    if let Dst::Many(row) = self.int_dst(dst) {
                        let sum = if prefix { row[k].get() } else { 0 };
                        row[k + shift].set(sum.wrapping_add(self.int(value).at(0)));
                    }
                }
                Bank::Bool => {
                    if let Dst::Many(row) = self.bool_dst(dst) {
                        row[k].set(self.boolean(value).at(0));
                    }
                }
                Bank::Color => {
                    for channel in 0..3 {
                        self.tabulate_float(
                            dst.channel(channel),
                            value.channel(channel),
                            k,
                            prefix,
                        );
                    }
                }
                _ => self.tabulate_float(dst, value, k, prefix),
            }
        }
    }

    /// Entry `k` of a float table row: the scalar `value`, or with `prefix`
    /// the entry before it plus the value, one entry later.
    #[iram]
    fn tabulate_float(&self, dst: Slot, value: Slot, k: usize, prefix: bool) {
        if let Dst::Many(row) = self.float_dst(dst) {
            let shift = usize::from(prefix);
            let sum = if prefix { row[k].get() } else { 0.0 };
            row[k + shift].set(real(sum + self.float(value).at(0)));
        }
    }

    /// A scan: the provider computes it for the whole frame, once per query,
    /// with the contribution block mapping the input colors.
    #[iram]
    fn scan(
        &self,
        instruction: &Instruction,
        source: &[InstructionWord],
        sel: Sel<'_>,
        levels: Levels<'w>,
        signals: &mut dyn StripSignals,
    ) {
        let Instruction::Scan {
            direction,
            dst,
            decay,
            contribution,
            cache,
            ..
        } = *instruction
        else {
            unreachable!()
        };
        let Instruction::Read {
            dst: sample, input, ..
        } = decoded(source)
        else {
            unreachable!()
        };
        let query = ScanQuery {
            input: usize::from(input),
            cache: usize::from(cache),
            direction,
            decay: self.float(decay).at(0),
        };
        let mut body = ScanBody {
            machine: self,
            code: &source[1..],
            sample,
            contribution,
            levels,
        };
        let mut samples = self.ws.samples.borrow_mut();
        signals.scan(&query, &mut body, &mut samples);
        let samples = &**samples;
        pick_color(sel, self.color_dst(dst), |i| samples[i]);
    }

    /// Whether an `any` or `all` reduction has decided every selected pixel.
    #[inline(always)]
    #[iram]
    fn all_decided(&self, reducer: Reducer, acc: Slot, sel: Sel<'_>) -> bool {
        let (decided, any) = (self.boolean(acc), reducer == Reducer::Any);
        let mut open = false;
        each(sel, |i| open |= decided.at(i) != any);
        !open
    }

    /// Whether `value` at pixel `i` ends an early-exit reduction there.
    #[iram]
    fn decides(&self, reducer: Reducer, value: Slot, i: usize) -> bool {
        match reducer {
            Reducer::Any => self.boolean(value).at(i),
            Reducer::All => !self.boolean(value).at(i),
            _ => true,
        }
    }

    /// `acc = acc ⊕ value` for `max`, `min` and `sum`.
    #[iram]
    fn combine(&self, reducer: Reducer, bank: Bank, acc: Slot, value: Slot, sel: Sel<'_>) {
        #[cfg(feature = "work-trace")]
        record(Event::Combine(if acc.is_scalar() {
            1
        } else {
            active(sel)
        }));
        match bank {
            Bank::Float | Bank::Color => {
                for channel in 0..bank.width() {
                    let (acc, value) = (acc.channel(channel), value.channel(channel));
                    let (dst, a, b) = (self.float_dst(acc), self.float(acc), self.float(value));
                    match reducer {
                        Reducer::Max => map2(sel, dst, a, b, max_float),
                        Reducer::Min => map2(sel, dst, a, b, min_float),
                        _ => map2(sel, dst, a, b, |a, b| real(a + b)),
                    }
                }
            }
            Bank::Int => {
                let (dst, a, b) = (self.int_dst(acc), self.int(acc), self.int(value));
                // One loop for both orders keeps instruction RAM within budget.
                let max = reducer == Reducer::Max;
                match reducer {
                    Reducer::Max | Reducer::Min => {
                        map2(sel, dst, a, b, |a, b| int_extreme(max, a, b))
                    }
                    _ => map2(sel, dst, a, b, i32::wrapping_add),
                }
            }
            Bank::Bool => {
                let (a, b) = (self.boolean(acc), self.boolean(value));
                let any = reducer == Reducer::Any;
                pick_each(sel, self.bool_dst(acc), |i| {
                    if any {
                        a.at(i) | b.at(i)
                    } else {
                        a.at(i) & b.at(i)
                    }
                });
            }
            Bank::Resource => self.assign(bank, acc, value, sel),
        }
    }

    /// `acc = acc ⊕ value` where the bool `mask` holds.
    #[iram]
    fn combine_where(
        &self,
        reducer: Reducer,
        bank: Bank,
        acc: Slot,
        value: Slot,
        mask: Slot,
        sel: Sel<'_>,
    ) {
        let mask = self.boolean(mask);
        #[cfg(feature = "work-trace")]
        record(Event::Combine(active(sel)));
        match bank {
            Bank::Int => {
                let (dst, a, b) = (self.int_dst(acc), self.int(acc), self.int(value));
                let max = reducer == Reducer::Max;
                pick_each(sel, dst, |i| {
                    let (a, b) = (a.at(i), b.at(i));
                    let combined = match reducer {
                        Reducer::Max | Reducer::Min => int_extreme(max, a, b),
                        _ => a.wrapping_add(b),
                    };
                    choose(mask.at(i), combined, a)
                });
            }
            Bank::Bool => {
                let (a, b) = (self.boolean(acc), self.boolean(value));
                let any = reducer == Reducer::Any;
                pick_each(sel, self.bool_dst(acc), |i| {
                    let (a, b, m) = (a.at(i), b.at(i), mask.at(i));
                    if any { a | (m & b) } else { a & (!m | b) }
                });
            }
            _ => {
                for channel in 0..bank.width() {
                    let (acc, value) = (acc.channel(channel), value.channel(channel));
                    let (dst, a, b) = (self.float_dst(acc), self.float(acc), self.float(value));
                    pick_each(sel, dst, |i| {
                        let (a, b) = (a.at(i), b.at(i));
                        let combined = match reducer {
                            Reducer::Max => max_float(a, b),
                            Reducer::Min => min_float(a, b),
                            _ => real(a + b),
                        };
                        choose(mask.at(i), combined, a)
                    });
                }
            }
        }
    }

    #[iram]
    fn assign(&self, bank: Bank, dst: Slot, src: Slot, sel: Sel<'_>) {
        match bank {
            Bank::Float | Bank::Color => {
                for channel in 0..bank.width() {
                    let (dst, src) = (dst.channel(channel), src.channel(channel));
                    map1(sel, self.float_dst(dst), self.float(src), |v| v);
                }
            }
            Bank::Int => map1(sel, self.int_dst(dst), self.int(src), |v| v),
            Bank::Bool => map1(sel, self.bool_dst(dst), self.boolean(src), |v| v),
            Bank::Resource => map1(sel, self.handle_dst(dst), self.handle(src), |v| v),
        }
    }

    #[inline(never)]
    #[iram]
    fn curve(&self, handle: Handle) -> CurveView<'m> {
        self.bound.show.curve(handle.index())
    }

    #[iram]
    fn gradient(&self, handle: Handle) -> (GradientSpace, &'m [GradientStop]) {
        self.bound.show.gradient(handle.index())
    }

    #[inline(never)]
    #[iram]
    pub(super) fn marks(&self, handle: Handle) -> MarkWindow<'m> {
        self.bound
            .params
            .marks(self.bound.show, handle.index(), self.context.origin)
    }

    #[iram]
    fn array(&self, handle: Handle) -> &'m [u32] {
        self.bound.show.array(handle.index())
    }

    #[inline(never)]
    #[iram]
    fn curve_query(&self, op: CurveOp, curve: Handle, value: f32, bound: f32) -> f32 {
        let curve = self.curve(curve);
        match op {
            CurveOp::Sample => curve.sample(value),
            CurveOp::Integral => curve.integral(value),
            CurveOp::Crossing => curve.crossing(value, bound),
            CurveOp::LastCrossing => curve.last_crossing(value, bound),
        }
    }

    /// `gradient_color_scaled` of one gradient over a strip.
    #[inline(never)]
    #[iram]
    fn gradient_strip(
        sel: Sel<'_>,
        dst: ColorDst<'_>,
        (space, stops): (GradientSpace, &[GradientStop]),
        position: Src<'_, f32>,
        scale: Option<Src<'_, f32>>,
    ) {
        match scale {
            Some(scale) => pick_color(sel, dst, |i| {
                #[cfg(feature = "work-trace")]
                if !(scale.at(i) <= 0.0 && !position.at(i).is_nan()) {
                    record(Event::Gradient)
                }
                gradient_color_scaled(space, stops, position.at(i), scale.at(i))
            }),
            None => pick_color(sel, dst, |i| {
                #[cfg(feature = "work-trace")]
                record(Event::Gradient);
                sample_gradient_stops(space, stops, position.at(i))
            }),
        }
    }

    #[inline(never)]
    #[iram]
    fn gradient_at(&self, gradient: Handle, position: f32, scale: Option<f32>) -> Color {
        let (space, stops) = self.gradient(gradient);
        #[cfg(feature = "work-trace")]
        if !(scale.is_some_and(|s| s <= 0.0) && !position.is_nan()) {
            record(Event::Gradient)
        }
        match scale {
            Some(scale) => gradient_color_scaled(space, stops, position, scale),
            None => sample_gradient_stops(space, stops, position),
        }
    }

    /// A gradient of each pixel's own at its position.
    #[inline(never)]
    #[iram]
    fn gradients(
        &self,
        sel: Sel<'_>,
        dst: ColorDst<'_>,
        gradient: Src<'_, Handle>,
        position: Src<'_, f32>,
        scale: Option<Src<'_, f32>>,
    ) {
        pick_color(sel, dst, |i| {
            self.gradient_at(gradient.at(i), position.at(i), scale.map(|s| s.at(i)))
        });
    }

    #[inline(never)]
    #[iram]
    fn length(&self, marks: bool, resource: Handle) -> i32 {
        if marks {
            self.marks(resource).len() as i32
        } else {
            self.array(resource).len() as i32
        }
    }

    /// Item `index` of `array`, clamped to it; none of an empty array.
    #[inline(never)]
    #[iram]
    fn array_item(&self, array: Handle, index: i32) -> Option<u32> {
        let items = self.array(array);
        if items.is_empty() {
            return None;
        }
        Some(items[clamp_array_index(index, items.len())])
    }

    #[inline(never)]
    #[iram]
    fn mark_at(&self, marks: Handle, index: i32) -> f32 {
        mark_at(&self.marks(marks), index)
    }

    #[iram]
    fn track(&self, handle: Handle) -> TrackView<'m> {
        self.bound.show.audio(handle.index())
    }

    #[inline(never)]
    #[iram]
    fn track_at(&self, track: Handle, channel: i32, seconds: f32) -> f32 {
        track_at(&self.track(track), channel, seconds)
    }

    #[inline(never)]
    #[iram]
    fn mark_duration(&self, marks: Handle, index: i32) -> f32 {
        mark_duration(&self.marks(marks), index)
    }

    #[inline(never)]
    #[iram]
    fn previous_mark_index(&self, marks: Handle, seconds: f32, cursor: &Cell<usize>) -> i32 {
        previous_mark_index(&self.marks(marks), seconds, cursor)
    }

    /// A scalar of the query or target.
    #[iram]
    fn context_float(&self, read: ContextRead) -> f32 {
        match read {
            ContextRead::Seconds => self.clock.seconds,
            ContextRead::Duration => self.clock.duration,
            ContextRead::FrameRate => self.context.frame_rate,
            ContextRead::Origin => self.clock.origin,
            ContextRead::TargetMinX => self.extent.min[0],
            ContextRead::TargetMinY => self.extent.min[1],
            ContextRead::TargetMinZ => self.extent.min[2],
            ContextRead::TargetMaxX => self.extent.max[0],
            ContextRead::TargetMaxY => self.extent.max[1],
            _ => self.extent.max[2],
        }
    }

    #[cfg_attr(not(feature = "iram"), inline(always))]
    #[iram]
    fn step(&self, instruction: &Instruction, sel: Sel<'_>, signals: &mut dyn StripSignals) {
        use Instruction as I;
        let params = self.bound.params;
        match *instruction {
            I::Const { bank, dst, bits } => match bank {
                Bank::Float => Self::set_scalar(self.float_dst(dst), f32::from_bits(bits)),
                Bank::Int => Self::set_scalar(self.int_dst(dst), bits as i32),
                Bank::Bool => Self::set_scalar(self.bool_dst(dst), bits != 0),
                _ => {
                    let index = self.bound.program.resources[bits as usize];
                    Self::set_scalar(self.handle_dst(dst), Handle::show(index));
                }
            },
            I::Param { bank, dst, index } => {
                let word = || params.words[usize::from(index)];
                match bank {
                    Bank::Float => {
                        Self::set_scalar(self.float_dst(dst), real(f32::from_bits(word())))
                    }
                    Bank::Int => Self::set_scalar(self.int_dst(dst), word() as i32),
                    Bank::Bool => Self::set_scalar(self.bool_dst(dst), word() != 0),
                    Bank::Color => {
                        let color = word_color(self.bound.show, word());
                        pick_color(sel, self.color_dst(dst), |_| color);
                    }
                    Bank::Resource => {
                        let handle = Handle::show(params.resources[usize::from(index)]);
                        Self::set_scalar(self.handle_dst(dst), handle);
                    }
                }
            }
            I::Context { dst, read, word } => match read {
                ContextRead::PixelCount => {
                    Self::set_scalar(self.int_dst(dst), self.context.pixel_count);
                }
                ContextRead::TargetMembers => {
                    Self::set_scalar(self.int_dst(dst), self.extent.members);
                }
                ContextRead::TargetStrands => {
                    Self::set_scalar(self.int_dst(dst), self.extent.strands);
                }
                ContextRead::TargetStrandLength => {
                    Self::set_scalar(self.int_dst(dst), self.extent.strand_length);
                }
                ContextRead::Live => {
                    let value = params.live.values[self.int(word).at(0) as usize];
                    Self::set_scalar(self.float_dst(dst), value);
                }
                read => Self::set_scalar(self.float_dst(dst), self.context_float(read)),
            },
            I::FloatUnary { op, dst, a } => {
                let (dst, a) = (self.float_dst(dst), self.float(a));
                use donder_language::FloatUnary as U;
                match op {
                    U::Negate => map1(sel, dst, a, |v| -v),
                    U::Abs => map1(sel, dst, a, |v| float_unary(U::Abs, v)),
                    // Instruction RAM has no room for a loop of each of
                    // these; a host has, and its compiler vectorizes their
                    // row forms, which give `float_unary`'s bits.
                    #[cfg(not(feature = "iram"))]
                    U::Floor => map1(sel, dst, a, row::floor),
                    #[cfg(not(feature = "iram"))]
                    U::Fract => map1(sel, dst, a, |v| v - row::floor(v)),
                    #[cfg(not(feature = "iram"))]
                    U::Rand => map1(sel, dst, a, |v| float_unary(U::Rand, v)),
                    #[cfg(not(feature = "iram"))]
                    U::Smoothstep => map1(sel, dst, a, |v| float_unary(U::Smoothstep, v)),
                    #[cfg(not(feature = "iram"))]
                    U::Ceil => map1(sel, dst, a, row::ceil),
                    #[cfg(not(feature = "iram"))]
                    U::Round => map1(sel, dst, a, row::round),
                    #[cfg(not(feature = "iram"))]
                    U::Exp => map1(sel, dst, a, |v| float_unary(U::Exp, v)),
                    #[cfg(not(feature = "iram"))]
                    U::Sqrt => map1(sel, dst, a, |v| float_unary(U::Sqrt, v)),
                    #[cfg(not(feature = "iram"))]
                    U::Sin => map1(sel, dst, a, row::sin),
                    #[cfg(not(feature = "iram"))]
                    U::Cos => map1(sel, dst, a, row::cos),
                    op => apply1(sel, dst, a, |v| unary(op, v)),
                }
            }
            I::FloatTable {
                op,
                dst,
                a,
                table,
                index,
                start,
            } => {
                let offset = self.int(index).at(0).wrapping_sub(self.int(start).at(0));
                let b = self.float(table).at(offset as usize);
                let (dst, a) = (self.float_dst(dst), self.float(a));
                match op {
                    FloatBinary::Add => map1(sel, dst, a, |x| real(x + b)),
                    FloatBinary::Subtract => map1(sel, dst, a, |x| real(x - b)),
                    FloatBinary::Multiply => map1(sel, dst, a, |x| real(x * b)),
                    FloatBinary::Divide => {
                        if b.is_finite() && b.abs() >= f32::MIN_POSITIVE {
                            let inv = 1.0 / b;
                            map1(sel, dst, a, |x| real(x * inv));
                        } else {
                            map1(sel, dst, a, |x| real(x / b));
                        }
                    }
                    _ => apply1(sel, dst, a, |x| binary(op, x, b)),
                }
            }
            I::FloatBinary {
                op,
                colors,
                dst,
                a,
                b,
            } => {
                use FloatBinary as B;
                for channel in 0..colors.channels() {
                    let (dst, a, b) = (
                        self.float_dst(dst.channel(channel)),
                        self.float(colors.operand(a, 0, channel)),
                        self.float(colors.operand(b, 1, channel)),
                    );
                    match op {
                        B::Add => map2(sel, dst, a, b, |a, b| real(a + b)),
                        B::Subtract => map2(sel, dst, a, b, |a, b| real(a - b)),
                        B::Multiply => map2(sel, dst, a, b, |a, b| real(a * b)),
                        B::Divide => {
                            if b.is_scalar() {
                                let d = b.at(0);
                                if d.is_finite() && d.abs() >= f32::MIN_POSITIVE {
                                    let inv = 1.0 / d;
                                    map1(sel, dst, a, |a| real(a * inv));
                                } else {
                                    map1(sel, dst, a, |a| real(a / d));
                                }
                            } else {
                                map2(sel, dst, a, b, |a, b| real(a / b));
                            }
                        }
                        B::Min => map2(sel, dst, a, b, min_float),
                        B::Max => map2(sel, dst, a, b, max_float),
                        B::ValueOr => map2(sel, dst, a, b, value_or),
                        op => apply2(sel, dst, a, b, |a, b| binary(op, a, b)),
                    }
                }
            }
            I::Clamp {
                dst,
                value,
                min,
                max,
            } => map3(
                sel,
                self.float_dst(dst),
                self.float(value),
                self.float(min),
                self.float(max),
                crate::sampling::clamp_float,
            ),
            I::Mix {
                colors,
                dst,
                a,
                b,
                amount,
            } => {
                for channel in 0..colors.channels() {
                    map3(
                        sel,
                        self.float_dst(dst.channel(channel)),
                        self.float(colors.operand(a, 0, channel)),
                        self.float(colors.operand(b, 1, channel)),
                        self.float(colors.operand(amount, 2, channel)),
                        |a, b, t| real(a + (b - a) * t),
                    );
                }
            }
            I::IntUnary { op, dst, a } => {
                let (dst, a) = (self.int_dst(dst), self.int(a));
                match op {
                    IntUnary::Negate => map1(sel, dst, a, i32::wrapping_neg),
                    IntUnary::Abs => map1(sel, dst, a, i32::wrapping_abs),
                }
            }
            I::IntBinary { op, dst, a, b } => {
                let (dst, a, b) = (self.int_dst(dst), self.int(a), self.int(b));
                match op {
                    IntBinary::Add => map2(sel, dst, a, b, i32::wrapping_add),
                    IntBinary::Subtract => map2(sel, dst, a, b, i32::wrapping_sub),
                    IntBinary::Multiply => map2(sel, dst, a, b, i32::wrapping_mul),
                    op => apply2(sel, dst, a, b, |a, b| int(op, a, b)),
                }
            }
            I::Pair {
                distance,
                dst,
                x,
                a,
                y,
                b,
            } => {
                let [x, a, y, b] = [x, a, y, b].map(|s| self.float(s));
                let dst = self.float_dst(dst);
                // Any overflowing intermediate forces a nonfinite sum.
                if a.is_scalar() && b.is_scalar() {
                    let (a, b) = (a.at(0), b.at(0));
                    if distance {
                        map2(sel, dst, x, y, |x, y| squared_distance(x, y, a, b));
                    } else if y.is_scalar() {
                        let y = y.at(0) * b;
                        map1(sel, dst, x, |x| real(x * a + y));
                    } else {
                        map2(sel, dst, x, y, |x, y| real(x * a + y * b));
                    }
                } else if distance {
                    match dst {
                        Dst::One(dst) => {
                            dst.set(squared_distance(x.at(0), y.at(0), a.at(0), b.at(0)))
                        }
                        Dst::Many(row) => each(sel, |i| {
                            row[i].set(squared_distance(x.at(i), y.at(i), a.at(i), b.at(i)))
                        }),
                    }
                } else {
                    pick_each(sel, dst, |i| real(x.at(i) * a.at(i) + y.at(i) * b.at(i)));
                }
            }
            I::IntToFloat { dst, a } => map1(sel, self.float_dst(dst), self.int(a), |v| v as f32),
            I::Extent {
                high,
                bank,
                dst,
                src,
            } => self.extent(high, bank, dst, src, sel),
            // `as` truncates toward zero, saturates, and maps NaN to zero.
            I::FloatToInt { dst, a } => map1(sel, self.int_dst(dst), self.float(a), |v| v as i32),
            I::Compare {
                op,
                bank,
                dst,
                a,
                b,
            } => self.compare(op, bank, dst, a, b, sel),
            I::ColorComponent { op, dst, color } => {
                let color = self.color(color);
                pick_each(sel, self.float_dst(dst), |i| {
                    component(op, color_at(color, i))
                });
            }
            I::Hsv {
                dst,
                hue,
                saturation,
                value,
            } => {
                let (hue, saturation, value) =
                    (self.float(hue), self.float(saturation), self.float(value));
                pick_color(sel, self.color_dst(dst), |i| {
                    hsv_color(hue.at(i), saturation.at(i), value.at(i))
                });
            }
            I::Recolor {
                shift,
                dst,
                color,
                hue,
            } => {
                let (color, hue) = (self.color(color), self.float(hue));
                pick_color(sel, self.color_dst(dst), |i| {
                    recolor(color_at(color, i), hue.at(i), shift)
                });
            }
            I::Curve {
                op,
                dst,
                curve,
                value,
                before,
            } => {
                let (dst, curve, value) =
                    (self.float_dst(dst), self.handle(curve), self.float(value));
                // One curve for the strip resolves once.
                match (op, curve.mask) {
                    (CurveOp::Sample, 0) => {
                        let view = self.curve(curve.at(0));
                        map1(sel, dst, value, |value| real(view.sample(value)));
                    }
                    (CurveOp::Crossing, 0) => {
                        let view = self.curve(curve.at(0));
                        map2(sel, dst, value, self.float(before), |value, after| {
                            real(view.crossing(value, after))
                        });
                    }
                    (CurveOp::Crossing | CurveOp::LastCrossing, _) => apply3(
                        sel,
                        dst,
                        curve,
                        value,
                        self.float(before),
                        |curve, value, before| real(self.curve_query(op, curve, value, before)),
                    ),
                    _ => apply2(sel, dst, curve, value, |curve, value| {
                        real(self.curve_query(op, curve, value, 0.0))
                    }),
                }
            }
            I::MarkText { .. } | I::Glyph { .. } | I::Image { .. } => {
                super::assets::run(self, instruction, sel);
            }
            I::Partition {
                dst,
                table,
                len,
                value,
            } => {
                let (dst, len) = (self.int_dst(dst), self.int(len));
                let (table, value) = (self.float(table), self.float(value));
                map2(sel, dst, len, value, |len, value| {
                    partition(len, |entry| table.at(entry) <= value)
                });
            }
            I::Track {
                dst,
                track,
                channel,
                time,
            } => {
                let (dst, track) = (self.float_dst(dst), self.handle(track));
                let (channel, time) = (self.int(channel), self.float(time));
                if track.is_scalar() {
                    let view = self.track(track.at(0));
                    map2(sel, dst, channel, time, |channel, time| {
                        track_at(&view, channel, time)
                    });
                } else {
                    apply3(sel, dst, track, channel, time, |track, channel, time| {
                        self.track_at(track, channel, time)
                    });
                }
            }
            I::Gradient {
                dst,
                gradient,
                position,
                scale,
            } => {
                let (dst, gradient, position) = (
                    self.color_dst(dst),
                    self.handle(gradient),
                    self.float(position),
                );
                let scale = (!scale.is_none()).then(|| self.float(scale));
                if gradient.is_scalar() {
                    let stops = self.gradient(gradient.at(0));
                    Self::gradient_strip(sel, dst, stops, position, scale);
                } else {
                    self.gradients(sel, dst, gradient, position, scale);
                }
            }
            I::Mark {
                op,
                dst,
                marks,
                operand,
            } => {
                let marks = self.handle(marks);
                // One search per strip; the pixels after it start from its place.
                let cursor = Cell::new(0);
                if marks.is_scalar() {
                    let window = self.marks(marks.at(0));
                    match op {
                        MarkOp::At => map1(sel, self.float_dst(dst), self.int(operand), |index| {
                            mark_at(&window, index)
                        }),
                        MarkOp::Duration => {
                            map1(sel, self.float_dst(dst), self.int(operand), |index| {
                                self.mark_duration(marks.at(0), index)
                            });
                        }
                        MarkOp::LastIndex => {
                            map1(sel, self.int_dst(dst), self.float(operand), |seconds| {
                                previous_mark_index(&window, seconds, &cursor)
                            });
                        }
                    }
                    return;
                }
                match op {
                    MarkOp::At => apply2(
                        sel,
                        self.float_dst(dst),
                        marks,
                        self.int(operand),
                        |marks, index| self.mark_at(marks, index),
                    ),
                    MarkOp::Duration => apply2(
                        sel,
                        self.float_dst(dst),
                        marks,
                        self.int(operand),
                        |marks, index| self.mark_duration(marks, index),
                    ),
                    MarkOp::LastIndex => apply2(
                        sel,
                        self.int_dst(dst),
                        marks,
                        self.float(operand),
                        |marks, seconds| self.previous_mark_index(marks, seconds, &cursor),
                    ),
                }
            }
            I::Length {
                marks,
                dst,
                resource,
            } => apply1(sel, self.int_dst(dst), self.handle(resource), |resource| {
                self.length(marks, resource)
            }),
            I::Index {
                bank,
                dst,
                array,
                index,
                default,
            } => self.index(bank, dst, array, index, default, sel),
            I::Select {
                bank,
                dst,
                condition,
                yes,
                no,
            } => {
                let condition = self.boolean(condition);
                match bank {
                    Bank::Int => map3(
                        sel,
                        self.int_dst(dst),
                        condition,
                        self.int(yes),
                        self.int(no),
                        choose,
                    ),
                    Bank::Bool => map3(
                        sel,
                        self.bool_dst(dst),
                        condition,
                        self.boolean(yes),
                        self.boolean(no),
                        choose,
                    ),
                    Bank::Resource => map3(
                        sel,
                        self.handle_dst(dst),
                        condition,
                        self.handle(yes),
                        self.handle(no),
                        choose,
                    ),
                    _ => {
                        for channel in 0..bank.width() {
                            map3(
                                sel,
                                self.float_dst(dst.channel(channel)),
                                condition,
                                self.float(yes.channel(channel)),
                                self.float(no.channel(channel)),
                                choose,
                            );
                        }
                    }
                }
            }
            I::Move { bank, dst, src } => self.assign(bank, dst, src, sel),
            I::Read { .. } => self.sample(instruction, sel, signals),
            I::Lookup {
                bank,
                dst,
                table,
                index,
                start,
            } => {
                let (index, start) = (self.int(index), self.int(start));
                let at = |i: usize| index.at(i).wrapping_sub(start.at(i)) as usize;
                match bank {
                    Bank::Int => {
                        let table = self.int(table);
                        pick_each(sel, self.int_dst(dst), |i| table.at(at(i)));
                    }
                    Bank::Bool => {
                        let table = self.boolean(table);
                        pick_each(sel, self.bool_dst(dst), |i| table.at(at(i)));
                    }
                    Bank::Color => {
                        for channel in 0..3 {
                            let table = self.float(table.channel(channel));
                            pick_each(sel, self.float_dst(dst.channel(channel)), |i| {
                                table.at(at(i))
                            });
                        }
                    }
                    _ => {
                        let table = self.float(table);
                        pick_each(sel, self.float_dst(dst), |i| table.at(at(i)));
                    }
                }
            }
            I::TileBounds { dst, x, y } => {
                let Dst::Many(dst) = self.float_dst(dst) else {
                    unreachable!()
                };
                let (x, y) = (self.float(x), self.float(y));
                // Selections are monotone, including within branch arms.
                let mut previous = STRIP;
                each(sel, |i| {
                    let k = 4 * (i / TILE);
                    let (x, y) = (x.at(i), y.at(i));
                    if previous != k {
                        dst[k].set(x);
                        dst[k + 1].set(x);
                        dst[k + 2].set(y);
                        dst[k + 3].set(y);
                        previous = k;
                    } else {
                        dst[k].set(min_float(dst[k].get(), x));
                        dst[k + 1].set(max_float(dst[k + 1].get(), x));
                        dst[k + 2].set(min_float(dst[k + 2].get(), y));
                        dst[k + 3].set(max_float(dst[k + 3].get(), y));
                    }
                });
            }
            I::Distinct {
                x,
                y,
                map,
                xs,
                ys,
                count,
            } => {
                let (Dst::Many(map), Dst::Many(xs), Dst::Many(ys)) =
                    (self.int_dst(map), self.float_dst(xs), self.float_dst(ys))
                else {
                    unreachable!()
                };
                let (x, y) = (self.float(x), self.float(y));
                let n = compact(sel, |i| (x.at(i), y.at(i)), map, xs, ys);
                Self::set_scalar(self.int_dst(count), n);
            }
            I::Disk { .. }
            | I::Batch { .. }
            | I::Tile { .. }
            | I::Guard { .. }
            | I::Branch { .. }
            | I::Switch { .. }
            | I::Case { .. }
            | I::Reduce { .. }
            | I::Stencil { .. }
            | I::Scan { .. }
            | I::Search { .. }
            | I::Tabulate { .. } => {
                unreachable!("dispatched by block")
            }
        }
    }

    #[iram]
    fn compare(&self, op: CompareOp, bank: Bank, dst: Slot, a: Slot, b: Slot, sel: Sel<'_>) {
        let dst = self.bool_dst(dst);
        match bank {
            Bank::Bool => {
                let negate = op == CompareOp::NotEqual;
                map2(sel, dst, self.boolean(a), self.boolean(b), |a, b| {
                    (a == b) != negate
                });
            }
            Bank::Int => {
                let (a, b) = (self.int(a), self.int(b));
                match op {
                    CompareOp::Less => map2(sel, dst, a, b, |a, b| a < b),
                    CompareOp::LessEqual => map2(sel, dst, a, b, |a, b| a <= b),
                    CompareOp::Greater => map2(sel, dst, a, b, |a, b| a > b),
                    CompareOp::GreaterEqual => map2(sel, dst, a, b, |a, b| a >= b),
                    CompareOp::Equal => map2(sel, dst, a, b, |a, b| a == b),
                    CompareOp::NotEqual => map2(sel, dst, a, b, |a, b| a != b),
                }
            }
            _ => {
                let (a, b) = (self.float(a), self.float(b));
                match op {
                    CompareOp::Less => map2(sel, dst, a, b, |a, b| a < b),
                    CompareOp::LessEqual => map2(sel, dst, a, b, |a, b| a <= b),
                    CompareOp::Greater => map2(sel, dst, a, b, |a, b| a > b),
                    CompareOp::GreaterEqual => map2(sel, dst, a, b, |a, b| a >= b),
                    CompareOp::Equal => map2(sel, dst, a, b, |a, b| a == b),
                    CompareOp::NotEqual => map2(sel, dst, a, b, |a, b| a != b),
                }
            }
        }
    }

    /// Array items. Indices clamp; an empty array reads the default.
    #[iram]
    fn index(&self, bank: Bank, dst: Slot, array: Slot, index: Slot, default: Slot, sel: Sel<'_>) {
        let (array, index) = (self.handle(array), self.int(index));
        let item = |i: usize| self.array_item(array.at(i), index.at(i));
        match bank {
            Bank::Float => {
                let default = self.float(default);
                pick_each(sel, self.float_dst(dst), |i| {
                    item(i).map_or(default.at(i), |word| real(f32::from_bits(word)))
                });
            }
            Bank::Int => {
                let default = self.int(default);
                pick_each(sel, self.int_dst(dst), |i| {
                    item(i).map_or(default.at(i), |word| word as i32)
                });
            }
            Bank::Bool => {
                let default = self.boolean(default);
                pick_each(sel, self.bool_dst(dst), |i| {
                    item(i).map_or(default.at(i), |word| word != 0)
                });
            }
            Bank::Color => {
                let default = self.color(default);
                pick_color(sel, self.color_dst(dst), |i| match item(i) {
                    Some(word) => word_color(self.bound.show, word),
                    None => color_at(default, i),
                });
            }
            Bank::Resource => {
                let default = self.handle(default);
                pick_each(sel, self.handle_dst(dst), |i| {
                    item(i).map_or(default.at(i), Handle::show)
                });
            }
        }
    }

    #[iram]
    fn sample(&self, instruction: &Instruction, sel: Sel<'_>, signals: &mut dyn StripSignals) {
        let Instruction::Read { dst, input, pixel } = *instruction else {
            unreachable!("dispatched by step")
        };
        let input = usize::from(input);
        let dst = self.color_dst(dst);
        if matches!(pixel, SignalPixel::Current) {
            let mut samples = self.ws.samples.borrow_mut();
            signals.read_strip(input, &mut samples);
            let samples = &**samples;
            pick_color(sel, dst, |i| samples[i]);
            return;
        }
        let address = pixel.map(|index| self.int(index));
        let [Dst::Many(red), Dst::Many(green), Dst::Many(blue)] = dst else {
            unreachable!("the compiler keeps samples in rows")
        };
        each(sel, |i| {
            let color = real_color(signals.read_pixel(input, i, address.map(|index| index.at(i))));
            red[i].set(color.red);
            green[i].set(color.green);
            blue[i].set(color.blue);
        });
    }
}

#[iram]
fn choose<T>(condition: bool, yes: T, no: T) -> T {
    if condition { yes } else { no }
}

/// How many of the first `len` entries of an ascending table hold
/// `at_most`: the place a value goes among them.
#[inline(always)]
#[iram]
fn partition(len: i32, at_most: impl Fn(usize) -> bool) -> i32 {
    let (mut low, mut high) = (0, len.clamp(0, STRIP as i32) as usize);
    while low < high {
        let middle = (low + high) / 2;
        if at_most(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low as i32
}

/// Write `value(i)` at the selected pixels, or once for a scalar destination.
#[inline(always)]
#[iram]
fn pick_each<T: Element>(sel: Sel<'_>, dst: Dst<'_, T>, value: impl Fn(usize) -> T) {
    match dst {
        Dst::One(dst) => dst.set(value(0)),
        Dst::Many(dst) => each(sel, |i| dst[i].set(value(i))),
    }
}

/// An operand of a bank without pixel inputs.
#[iram]
fn operand<'s, T: Element>(store: &Store<'s, T>, slot: Slot) -> Src<'s, T> {
    match slot.kind() {
        SlotKind::Scalar(index) => store.one(index),
        SlotKind::Row(index) => store.many(index),
        SlotKind::Input(_) => unreachable!("the compiler keeps pixel inputs in their banks"),
    }
}

#[iram]
fn destination<'s, T: Element>(store: &Store<'s, T>, slot: Slot) -> Dst<'s, T> {
    match slot.kind() {
        SlotKind::Scalar(index) => Dst::One(store.scalar(index)),
        SlotKind::Row(index) => Dst::Many(store.row(index)),
        SlotKind::Input(_) => unreachable!("the compiler never writes pixel inputs"),
    }
}

/// Add a position to the last segment when it continues it, or start one.
#[inline(always)]
#[iram]
fn extend(segments: &mut [Segment], count: &mut usize, at: i32, key: i32) {
    if let Some(last) = count.checked_sub(1).map(|last| &mut segments[last])
        && i32::from(last.end) == at
        && last.key == key
    {
        last.end += 1;
        return;
    }
    segments[*count] = Segment {
        start: at as i16,
        end: at as i16 + 1,
        key,
    };
    *count += 1;
}

/// `acc += color * factor` at pixel `i`, or the channelwise max.
#[inline(always)]
#[iram]
fn combine_term(acc: [&Row<f32>; 3], i: usize, color: Color, factor: f32, max: bool) {
    for (acc, channel) in acc.iter().zip([color.red, color.green, color.blue]) {
        let term = real(channel * factor);
        let current = acc[i].get();
        acc[i].set(if max {
            max_float(current, term)
        } else {
            real(current + term)
        });
    }
}

/// A strip has at most STRIP distinct pairs. The probe table is half full
/// at worst. Compare bits (including signed zeros), never just the hash.
#[iram]
fn compact(
    sel: Sel<'_>,
    pair: impl Fn(usize) -> (f32, f32),
    map: &Row<i32>,
    xs: &Row<f32>,
    ys: &Row<f32>,
) -> i32 {
    let mut slots = [u8::MAX; STRIP * 2];
    #[cfg(feature = "work-trace")]
    let mut probes = 0;
    let mut n = 0;
    each(sel, |i| {
        let (a, b) = pair(i);
        let mut p = key_bucket(a, b);
        loop {
            #[cfg(feature = "work-trace")]
            {
                probes += 1;
            }
            let k = usize::from(slots[p]);
            if k == usize::from(u8::MAX) {
                xs[n].set(a);
                ys[n].set(b);
                slots[p] = n as u8;
                map[i].set(n as i32);
                n += 1;
                break;
            }
            if xs[k].get().to_bits() == a.to_bits() && ys[k].get().to_bits() == b.to_bits() {
                map[i].set(k as i32);
                break;
            }
            p = (p + 1) & (slots.len() - 1);
        }
    });
    #[cfg(feature = "work-trace")]
    record(Event::Compact {
        hashes: active(sel),
        probes,
        tests: probes - n,
    });
    n as i32
}
