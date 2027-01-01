//! Two interpretations of the same implementation rules. The VM receives
//! instructions only when encoding a winner. The resource interpretation
//! combines rates in straight regions, facts for control, and uses of names.
//! The inverse adapter is for queries on existing encoded programs.
use super::domain::Update;
use Bank::*;
#[cfg(any(test, feature = "tooling"))]
use donder_language::vm::Instruction;
use donder_language::{
    Direction, Edges, FloatBinary, FloatUnary, IntBinary, IntUnary, SignalPixel, vm::Bank,
    vm::ColorComponent, vm::Colors, vm::CompareOp, vm::ContextRead, vm::CurveOp, vm::GlyphOp,
    vm::ImageOp, vm::Input, vm::InstructionSet, vm::MarkOp, vm::Reducer, vm::Slot, vm::SlotKind,
};

impl crate::vm::fold::Algebra for Measure {
    type Bounds = Vec<super::LoopCost>;
    fn bind(
        bounds: &mut Self::Bounds,
        graph: &crate::vm::Registers,
        data: &crate::vm::Loop,
        end: Option<i32>,
        filter: Option<crate::vm::VReg>,
    ) {
        bounds.push(super::LoopCost::of(graph, data, end, filter));
    }
    fn append(&mut self, other: &mut Self) {
        self.join(std::mem::take(other))
    }
    fn words(&self) -> usize {
        self.size
    }
}

#[cfg(any(test, feature = "tooling"))]
impl Measure {
    pub(super) fn decoded(&mut self, op: Instruction) {
        // A control edge in an existing image may target any word boundary.
        self.open = false;
        op.apply_to(self);
    }
}

impl InstructionSet for Measure {
    fn constant(&mut self, bank: Bank, dst: Slot, bits: u32) {
        self.charge(
            bank,
            dst,
            &[],
            1,
            Kind::Normal,
            false,
            Update::Const { bank, dst, bits },
        );
    }
    fn param(&mut self, bank: Bank, dst: Slot, index: u16) {
        self.charge(
            bank,
            dst,
            &[],
            1,
            Kind::Normal,
            false,
            Update::Param { bank, dst, index },
        );
    }
    fn context(&mut self, dst: Slot, read: ContextRead, word: Slot) {
        self.spatial |= read.reads_geometry();
        self.charge(
            read.bank(),
            dst,
            &[(Int, word)],
            1,
            Kind::Normal,
            false,
            Update::Context { dst, read },
        );
    }
    fn float_unary(&mut self, op: FloatUnary, dst: Slot, a: Slot) {
        self.charge(
            Float,
            dst,
            &[(Float, a)],
            1,
            Kind::Normal,
            matches!(
                op,
                FloatUnary::Sin
                    | FloatUnary::Cos
                    | FloatUnary::Tan
                    | FloatUnary::Log
                    | FloatUnary::Exp
                    | FloatUnary::Sqrt
            ),
            Update::FloatUnary { op, dst, a },
        );
        self.detail(dst).unary(op, 1);
    }
    fn float_binary(&mut self, op: FloatBinary, colors: Colors, dst: Slot, a: Slot, b: Slot) {
        self.charge(
            colors.bank(None),
            dst,
            &[(colors.bank(Some(0)), a), (colors.bank(Some(1)), b)],
            colors.channels(),
            Kind::Normal,
            matches!(op, FloatBinary::Power | FloatBinary::Atan2),
            Update::FloatBinary {
                op,
                colors,
                dst,
                a,
                b,
            },
        );
        self.detail(dst).binary(op, u64::from(colors.channels()));
    }
    fn float_table(
        &mut self,
        op: FloatBinary,
        dst: Slot,
        a: Slot,
        table: Slot,
        index: Slot,
        start: Slot,
    ) {
        self.charge(
            Float,
            dst,
            &[(Float, a), (Float, table), (Int, index), (Int, start)],
            1,
            Kind::Broadcast,
            matches!(op, FloatBinary::Power | FloatBinary::Atan2),
            Update::Clear(Float, dst),
        );
        self.detail(dst).binary(op, 1);
    }
    fn clamp(&mut self, dst: Slot, value: Slot, min: Slot, max: Slot) {
        self.simple(
            Float,
            dst,
            &[(Float, value), (Float, min), (Float, max)],
            Kind::Normal,
        );
        self.detail(dst).comparisons += 2;
    }
    fn mix(&mut self, colors: Colors, dst: Slot, a: Slot, b: Slot, amount: Slot) {
        self.charge(
            colors.bank(None),
            dst,
            &[
                (colors.bank(Some(0)), a),
                (colors.bank(Some(1)), b),
                (colors.bank(Some(2)), amount),
            ],
            colors.channels(),
            Kind::Normal,
            false,
            Update::Clear(colors.bank(None), dst),
        );
        self.detail(dst).mix(u64::from(colors.channels()));
    }
    fn int_unary(&mut self, _op: IntUnary, dst: Slot, a: Slot) {
        self.simple(Int, dst, &[(Int, a)], Kind::Normal);
    }
    fn int_binary(&mut self, op: IntBinary, dst: Slot, a: Slot, b: Slot) {
        self.charge(
            Int,
            dst,
            &[(Int, a), (Int, b)],
            1,
            Kind::Normal,
            false,
            Update::IntBinary { op, dst, a, b },
        );
        self.detail(dst).integer(op, 1);
    }
    fn pair(&mut self, distance: bool, dst: Slot, x: Slot, a: Slot, y: Slot, b: Slot) {
        self.simple(
            Float,
            dst,
            &[(Float, x), (Float, a), (Float, y), (Float, b)],
            Kind::Normal,
        );
        self.detail(dst).pair(distance, 1);
    }
    fn int_to_float(&mut self, dst: Slot, a: Slot) {
        self.charge(
            Float,
            dst,
            &[(Int, a)],
            1,
            Kind::Normal,
            false,
            Update::IntToFloat { dst, a },
        );
        self.detail(dst).conversions += 1;
    }
    fn float_to_int(&mut self, dst: Slot, a: Slot) {
        self.charge(
            Int,
            dst,
            &[(Float, a)],
            1,
            Kind::Normal,
            false,
            Update::FloatToInt { dst, a },
        );
        self.detail(dst).conversions += 1;
    }
    fn extent(&mut self, _high: bool, bank: Bank, dst: Slot, src: Slot) {
        self.simple(bank, dst, &[(bank, src)], Kind::Extent);
    }
    fn compare(&mut self, op: CompareOp, bank: Bank, dst: Slot, a: Slot, b: Slot) {
        self.charge(
            Bool,
            dst,
            &[(bank, a), (bank, b)],
            1,
            Kind::Normal,
            false,
            Update::Compare {
                op,
                bank,
                dst,
                a,
                b,
            },
        );
        self.detail(dst).comparisons += 1;
    }
    fn color_component(&mut self, _op: ColorComponent, dst: Slot, color: Slot) {
        self.simple(Float, dst, &[(Color, color)], Kind::Normal);
    }
    fn hsv(&mut self, dst: Slot, hue: Slot, saturation: Slot, value: Slot) {
        self.simple(
            Color,
            dst,
            &[(Float, hue), (Float, saturation), (Float, value)],
            Kind::Normal,
        );
    }
    fn recolor(&mut self, _shift: bool, dst: Slot, color: Slot, hue: Slot) {
        self.simple(Color, dst, &[(Color, color), (Float, hue)], Kind::Normal);
    }
    fn curve(&mut self, op: CurveOp, dst: Slot, curve: Slot, value: Slot, before: Slot) {
        self.curve_integrals |= op == CurveOp::Integral;
        self.simple(
            Float,
            dst,
            &[(Resource, curve), (Float, value), (Float, before)],
            Kind::Resource,
        );
    }
    fn gradient(&mut self, dst: Slot, gradient: Slot, position: Slot, scale: Slot) {
        self.charge(
            Color,
            dst,
            &[(Resource, gradient), (Float, position), (Float, scale)],
            1,
            Kind::Resource,
            false,
            Update::Gradient {
                dst,
                position,
                scale,
            },
        );
    }
    fn mark(&mut self, op: MarkOp, dst: Slot, marks: Slot, operand: Slot) {
        let (bank, arg) = if op == MarkOp::LastIndex {
            (Int, Float)
        } else {
            (Float, Int)
        };
        self.simple(
            bank,
            dst,
            &[(Resource, marks), (arg, operand)],
            Kind::Resource,
        );
    }
    fn track(&mut self, dst: Slot, track: Slot, channel: Slot, time: Slot) {
        self.simple(
            Float,
            dst,
            &[(Resource, track), (Int, channel), (Float, time)],
            Kind::Resource,
        );
    }
    fn mark_text(&mut self, dst: Slot, marks: Slot, index: Slot, char: Slot) {
        self.simple(
            Int,
            dst,
            &[(Resource, marks), (Int, index), (Int, char)],
            Kind::Resource,
        );
    }
    fn partition(&mut self, dst: Slot, table: Slot, len: Slot, value: Slot) {
        self.simple(
            Int,
            dst,
            &[(Float, table), (Int, len), (Float, value)],
            Kind::Normal,
        );
    }
    fn glyph(&mut self, _op: GlyphOp, dst: Slot, font: Slot, code: Slot, x: Slot, y: Slot) {
        self.simple(
            Float,
            dst,
            &[(Resource, font), (Int, code), (Float, x), (Float, y)],
            Kind::Resource,
        );
    }
    fn image(&mut self, op: ImageOp, dst: Slot, image: Slot, frame: Slot, x: Slot, y: Slot) {
        let bank = match op {
            ImageOp::Color => Color,
            ImageOp::Frames => Int,
            _ => Float,
        };
        self.simple(
            bank,
            dst,
            &[(Resource, image), (Int, frame), (Float, x), (Float, y)],
            Kind::Resource,
        );
    }
    fn resource_length(&mut self, _marks: bool, dst: Slot, resource: Slot) {
        self.simple(Int, dst, &[(Resource, resource)], Kind::Resource);
    }
    fn index(&mut self, bank: Bank, dst: Slot, array: Slot, index: Slot, default: Slot) {
        self.simple(
            bank,
            dst,
            &[(Resource, array), (Int, index), (bank, default)],
            Kind::Resource,
        );
    }
    fn select(&mut self, bank: Bank, dst: Slot, condition: Slot, yes: Slot, no: Slot) {
        self.charge(
            bank,
            dst,
            &[(Bool, condition), (bank, yes), (bank, no)],
            bank.width(),
            Kind::Normal,
            false,
            Update::Select {
                bank,
                dst,
                condition,
                yes,
                no,
            },
        );
    }
    fn copy(&mut self, bank: Bank, dst: Slot, src: Slot) {
        self.charge(
            bank,
            dst,
            &[(bank, src)],
            bank.width(),
            Kind::Normal,
            false,
            Update::Move { bank, dst, src },
        );
    }
    fn signal(&mut self, dst: Slot, _input: u16, pixel: SignalPixel<Slot>) {
        self.simple(
            Color,
            dst,
            &[(Int, pixel.index().copied().unwrap_or(Slot::NONE))],
            Kind::Signal,
        );
    }
    fn search(
        &mut self,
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
    ) {
        let split = 2 + u32::from(producer_len);
        let last = split + u32::from(payload_len);
        self.repeat(last, start, end);
        self.touch(Int, indices, 0);
        self.touch(Int, index, split);
        for v in [x, y, dx, dy, xs, ys] {
            self.touch(Float, v, last)
        }
        self.touch(bank, value, last);
        self.touch(bank, acc, last);
        self.control(Term::Search {
            start,
            end,
            producer_len,
            payload_len,
            index,
            indices,
            acc,
            bank,
        })
    }
    fn tabulate(
        &mut self,
        bank: Bank,
        prefix: bool,
        dst: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        value: Slot,
        len: u8,
    ) {
        self.repeat(len.into(), start, end);
        self.touch(Int, index, 0);
        self.touch(bank, value, len.into());
        self.touch(bank, dst, len.into());
        self.control(Term::Tabulate {
            value,
            index,
            start,
            end,
            prefix,
            len,
            bank,
            dst,
        })
    }
    fn lookup(&mut self, bank: Bank, dst: Slot, table: Slot, index: Slot, start: Slot) {
        self.charge(
            bank,
            dst,
            &[(bank, table), (Int, index), (Int, start)],
            bank.width(),
            Kind::Lookup,
            false,
            Update::Clear(bank, dst),
        );
    }
    fn tile_bounds(&mut self, dst: Slot, x: Slot, y: Slot) {
        self.simple(Float, dst, &[(Float, x), (Float, y)], Kind::Normal);
    }
    fn disk(
        &mut self,
        _inclusive: bool,
        len: u16,
        distance: Slot,
        bounds: Slot,
        x: Slot,
        y: Slot,
        cx: Slot,
        cy: Slot,
        cutoff: Slot,
        enabled: Slot,
    ) {
        // Its inputs are read after the prefix. The distance escapes into
        // the contribution. Selection storage belongs to the enclosing fold.
        let at = u32::from(len) + 1;
        for s in [distance, bounds, x, y, cx, cy, cutoff] {
            self.touch(Float, s, at)
        }
        self.touch(Bool, enabled, at);
        let inputs = [x, y]
            .into_iter()
            .filter(|s| matches!(s.kind(), SlotKind::Input(_)))
            .count() as u8;
        self.control(Term::Disk {
            distance,
            inputs,
            x,
            y,
            cx,
            cy,
            cutoff,
            enabled,
            inclusive: _inclusive,
            len,
        })
    }
    fn distinct(&mut self, x: Slot, y: Slot, map: Slot, xs: Slot, ys: Slot, count: Slot) {
        for f in [x, y, xs, ys] {
            self.touch(Float, f, 0)
        }
        self.touch(Int, map, 0);
        self.touch(Int, count, 0);
        self.control(Term::Distinct {
            x,
            y,
            map,
            xs,
            ys,
            count,
        });
    }
    fn tile(
        &mut self,
        count: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        xs: Slot,
        ys: Slot,
        dx: Slot,
        dy: Slot,
        map: Slot,
        inverse: Slot,
        tx: Slot,
        ty: Slot,
        mapped: Slot,
        len: u16,
    ) {
        for slot in [count, index, start, end, map, inverse, mapped] {
            self.touch(Int, slot, 0)
        }
        for slot in [xs, ys, dx, dy, tx, ty] {
            self.touch(Float, slot, 0)
        }
        self.touch(Int, inverse, 3 + u32::from(len));
        self.control(Term::Tile {
            sources: [xs, ys, dx, dy],
            count,
            tx,
            ty,
            inverse,
            mapped,
            len,
        })
    }
    fn batch(&mut self, count: Slot, len: u16) {
        self.touch(Int, count, 0);
        self.control(Term::Batch { count, len })
    }
    fn guard(&mut self, condition: Slot, holds: bool, len: u16) {
        self.touch(Bool, condition, len.into());
        self.control(Term::Guard {
            condition,
            holds,
            len,
        })
    }
    fn branch(&mut self, condition: Slot, then_len: u16, else_len: u16) {
        self.touch(Bool, condition, 0);
        self.control(Term::Branch {
            condition,
            then_len,
            else_len,
        })
    }
    fn switch(&mut self, index: Slot, base: u16, cases: u8, len: u16) {
        self.touch(Int, index, 0);
        self.touch(Int, index, len.into());
        self.control(Term::Switch {
            index,
            base,
            cases,
            len,
        })
    }
    fn case(&mut self, start: u16, len: u16) {
        self.control(Term::Case { start, len })
    }
    fn reduce(
        &mut self,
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
    ) {
        let last = 1 + u32::from(loop_len) + u32::from(contribute_len);
        self.repeat(last, start, end);
        self.touch(Int, index, 0);
        self.touch(Bool, filter, 1 + u32::from(loop_len));
        self.touch(bank, value, last);
        self.touch(bank, acc, last);
        self.control(Term::Reduce {
            index,
            start,
            end,
            reducer,
            filter,
            acc,
            bank,
            loop_len,
            contribute_len,
        })
    }
    fn stencil(
        &mut self,
        _reducer: Reducer,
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
    ) {
        let split = 1 + u32::from(weight_len);
        let last = split + u32::from(tap_len);
        self.repeat(last, start, end);
        self.touch(Int, index, 0);
        self.touch(Float, weight, split);
        self.touch(Float, scale, last);
        self.touch(Float, pixel, last);
        self.touch(Color, acc, last);
        self.stencil = true;
        self.control(Term::Stencil {
            start,
            end,
            edges,
            weight_len,
            tap_len,
            index,
            acc,
        })
    }
    fn scan(
        &mut self,
        _direction: Direction,
        dst: Slot,
        decay: Slot,
        contribution: Slot,
        cache: u8,
        body_len: u16,
    ) {
        let last = u32::from(body_len);
        self.loops
            .push((self.size, self.size + usize::from(body_len)));
        self.touch(Float, decay, last);
        self.touch(Color, contribution, last);
        self.touch(Color, dst, last);
        self.control(Term::Scan {
            body_len,
            cache,
            dst,
        })
    }
}

/// A straight region contributes fixed counts plus coefficients of the
/// active width and number of runs. One aggregate covers the whole region.
#[derive(Default, Debug)]
pub(super) struct Rate {
    pub fixed: super::Work,
    pub lanes: super::Work,
}
impl Rate {
    pub(super) fn at(&self, n: u64, runs: u64) -> super::Work {
        let mut w = self.fixed;
        w += self.lanes.repeated(n);
        w.runs = self.lanes.lane_ops * runs;
        w
    }
}
#[derive(Default)]
pub(super) struct Run {
    pub words: usize,
    pub rate: Rate,
    pub updates: Vec<Update>,
}
/// Only boundaries changing the observation domain split a region.
pub(super) enum Term {
    Run(Box<Run>),
    Switch {
        index: Slot,
        base: u16,
        cases: u8,
        len: u16,
    },
    Branch {
        condition: Slot,
        then_len: u16,
        else_len: u16,
    },
    Case {
        start: u16,
        len: u16,
    },
    Disk {
        x: Slot,
        y: Slot,
        cx: Slot,
        cy: Slot,
        cutoff: Slot,
        enabled: Slot,
        inclusive: bool,
        distance: Slot,
        inputs: u8,
        len: u16,
    },
    Distinct {
        x: Slot,
        y: Slot,
        map: Slot,
        xs: Slot,
        ys: Slot,
        count: Slot,
    },
    Tile {
        sources: [Slot; 4],
        count: Slot,
        tx: Slot,
        ty: Slot,
        inverse: Slot,
        mapped: Slot,
        len: u16,
    },
    Batch {
        count: Slot,
        len: u16,
    },
    Guard {
        condition: Slot,
        holds: bool,
        len: u16,
    },
    Tabulate {
        value: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        prefix: bool,
        len: u8,
        bank: Bank,
        dst: Slot,
    },
    Reduce {
        index: Slot,
        start: Slot,
        end: Slot,
        reducer: Reducer,
        filter: Slot,
        acc: Slot,
        bank: Bank,
        loop_len: u16,
        contribute_len: u16,
    },
    Search {
        start: Slot,
        end: Slot,
        producer_len: u16,
        payload_len: u16,
        index: Slot,
        indices: Slot,
        acc: Slot,
        bank: Bank,
    },
    Stencil {
        start: Slot,
        end: Slot,
        edges: Edges,
        weight_len: u16,
        tap_len: u16,
        index: Slot,
        acc: Slot,
    },
    Scan {
        body_len: u16,
        cache: u8,
        dst: Slot,
    },
}
impl Term {
    pub(super) fn width(&self) -> usize {
        match self {
            Self::Run(run) => run.words,
            Self::Disk { .. } | Self::Reduce { .. } | Self::Stencil { .. } => 2,
            Self::Tile { .. } | Self::Search { .. } => 3,
            _ => 1,
        }
    }
}
#[derive(Default)]
pub(crate) struct Measure {
    pub(super) terms: Vec<Term>,
    pub(crate) uses: Vec<(usize, Bank, Slot)>,
    pub(crate) loops: Vec<(usize, usize)>,
    pub(super) indexed: bool,
    pub(crate) spatial: bool,
    pub(crate) structure: bool,
    pub(crate) stencil: bool,
    pub(crate) curve_integrals: bool,
    size: usize,
    open: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Normal,
    Resource,
    Extent,
    Lookup,
    Broadcast,
    Signal,
}

impl Measure {
    /// Retain only facts which can affect demand. Logical names are
    /// never recycled. Seed controls before walking backwards because
    /// a loop header may test a predicate defined in its body.
    pub(crate) fn project(mut blocks: [&mut Self; 3]) {
        use super::domain::key;
        let mut live = Vec::<bool>::new();
        let need = |bits: &mut Vec<bool>, bank: Bank, slot: Slot| {
            if slot.is_none() || matches!(slot.kind(), SlotKind::Input(_)) {
                return;
            }
            let i = key(bank, slot);
            if bits.len() <= i {
                bits.resize(i + 1, false);
            }
            bits[i] = true;
        };
        let tiled = blocks
            .iter()
            .flat_map(|b| &b.terms)
            .any(|t| matches!(t, Term::Tile { .. }));
        for term in blocks.iter().flat_map(|block| &block.terms) {
            match *term {
                Term::Switch { index, .. } => need(&mut live, Int, index),
                Term::Branch { condition, .. } | Term::Guard { condition, .. } => {
                    need(&mut live, Bool, condition)
                }
                Term::Reduce { start, end, .. }
                | Term::Stencil { start, end, .. }
                | Term::Search { start, end, .. }
                | Term::Tabulate { start, end, .. } => {
                    need(&mut live, Int, start);
                    need(&mut live, Int, end);
                    if tiled
                        && let Term::Tabulate {
                            bank: Float, value, ..
                        } = *term
                    {
                        need(&mut live, Float, value);
                    }
                    if let Term::Reduce { filter, .. } = *term {
                        need(&mut live, Bool, filter)
                    }
                }
                Term::Distinct { x, y, .. } => {
                    need(&mut live, Float, x);
                    need(&mut live, Float, y);
                }
                Term::Disk {
                    x,
                    y,
                    cx,
                    cy,
                    cutoff,
                    enabled,
                    ..
                } => {
                    for v in [x, y, cx, cy, cutoff] {
                        need(&mut live, Float, v);
                    }
                    need(&mut live, Bool, enabled);
                }
                Term::Run(_)
                | Term::Scan { .. }
                | Term::Case { .. }
                | Term::Tile { .. }
                | Term::Batch { .. } => {}
            }
        }
        for term in blocks
            .iter_mut()
            .flat_map(|block| block.terms.iter_mut())
            .rev()
        {
            let Term::Run(run) = term else { continue };
            let mut first = run.updates.len();
            for i in (0..first).rev() {
                let update = run.updates[i];
                let (bank, dst) = update.destination();
                if matches!(update, Update::Gradient { .. })
                    || (0..bank.width()).any(|c| {
                        live.get(key(bank, dst.channel(c)))
                            .copied()
                            .unwrap_or(false)
                    })
                {
                    update.inputs(|b, s| need(&mut live, b, s));
                    first -= 1;
                    run.updates[first] = update;
                }
            }
            if first == run.updates.len() {
                run.updates = Vec::new()
            } else {
                run.updates.drain(..first);
            }
        }
    }
    fn touch(&mut self, b: Bank, s: Slot, offset: u32) {
        if s.is_none() {
            return;
        }
        match s.kind() {
            SlotKind::Input(input) => {
                self.indexed |= input == Input::PixelIndex;
                self.spatial |= matches!(input, Input::PixelX | Input::PixelY | Input::PixelZ);
                self.structure |= input.structural();
            }
            _ => self.uses.push((self.size + offset as usize, b, s)),
        }
    }
    fn repeat(&mut self, last: u32, start: Slot, end: Slot) {
        self.loops.push((self.size, self.size + last as usize));
        self.touch(Int, start, last);
        self.touch(Int, end, last)
    }
    fn control(&mut self, t: Term) {
        self.size += t.width();
        self.terms.push(t);
        self.open = false;
    }
    pub(crate) fn join(&mut self, other: Self) {
        let base = self.size;
        // Re-entry skips the producer. Its escaping rows and inverse
        // have to survive all consumers, just like outer loop inputs.
        if let Some(Term::Tile { len, .. }) = other.terms.first() {
            let &(_, end) = self
                .loops
                .last()
                .unwrap_or_else(|| unreachable!("inside reduction"));
            self.loops.push((base + 2 + usize::from(*len), end));
        }
        self.uses
            .extend(other.uses.into_iter().map(|(at, b, s)| (at + base, b, s)));
        self.loops
            .extend(other.loops.into_iter().map(|(a, b)| (a + base, b + base)));
        self.terms.extend(other.terms);
        self.indexed |= other.indexed;
        self.spatial |= other.spatial;
        self.structure |= other.structure;
        self.stencil |= other.stencil;
        self.curve_integrals |= other.curve_integrals;
        self.size += other.size;
        self.open = false;
    }
    fn detail(&mut self, dst: Slot) -> &mut super::Work {
        let Some(Term::Run(run)) = self.terms.last_mut() else {
            unreachable!("detail follows its rate")
        };
        if dst.is_scalar() {
            &mut run.rate.fixed
        } else {
            &mut run.rate.lanes
        }
    }
    fn simple(&mut self, bank: Bank, dst: Slot, args: &[(Bank, Slot)], kind: Kind) {
        self.charge(bank, dst, args, 1, kind, false, Update::Clear(bank, dst))
    }

    #[allow(clippy::too_many_arguments)]
    fn charge(
        &mut self,
        bank: Bank,
        dst: Slot,
        args: &[(Bank, Slot)],
        channels: u16,
        kind: Kind,
        trans: bool,
        update: Update,
    ) {
        let row = !dst.is_scalar();
        self.touch(bank, dst, 0);
        for &(b, s) in args {
            self.touch(b, s, 0)
        }
        // A neighbor read is accounted once by its enclosing stencil or scan.
        if !self.open || kind == Kind::Signal {
            self.terms.push(Term::Run(Box::default()));
        }
        self.open = kind != Kind::Signal;
        let Some(Term::Run(run)) = self.terms.last_mut() else {
            unreachable!()
        };
        run.words += 1;
        self.size += 1;
        run.updates.push(update);
        let r = &mut run.rate;
        r.fixed.dispatches += 1;
        if row {
            r.lanes.row_writes += u64::from(bank.width())
        } else {
            r.fixed.scalar_writes += u64::from(bank.width())
        }
        for &(b, s) in args {
            if s.is_none() {
                continue;
            }
            let width = u64::from(b.width());
            match s.kind() {
                SlotKind::Input(_) => r.lanes.input_reads += 1,
                SlotKind::Scalar(_) => r.fixed.scalar_reads += width,
                SlotKind::Row(_) => r.lanes.row_reads += width,
            }
        }
        if (kind == Kind::Lookup && !row) || kind == Kind::Broadcast {
            let n = if kind == Kind::Broadcast {
                1
            } else {
                u64::from(bank.width())
            };
            r.lanes.row_reads -= n;
            r.fixed.row_reads += n;
        }
        let channels = u64::from(channels);
        let w = if row || kind == Kind::Extent {
            r.lanes.lane_ops += channels;
            &mut r.lanes
        } else {
            r.fixed.scalar_ops += channels;
            &mut r.fixed
        };
        if trans {
            w.transcendentals += channels
        }
        if kind == Kind::Resource {
            w.resource_queries += 1
        }
        if kind == Kind::Signal {
            w.signal_reads += 1
        }
    }
}
