//! Two interpretations of the same implementation rules. The VM receives
//! instructions only when encoding a winner. The resource interpretation
//! combines rates in straight regions, facts for control, and uses of names.
//! The inverse adapter is for queries on existing encoded programs.
use super::domain::Update;
use Bank::*;
use donder_runtime_types::bytecode::{
    Bank, ColorComponent, Colors, CompareOp, ContextRead, CurveOp, Direction, Edges, FloatBinary,
    FloatUnary, GlyphOp, ImageOp, Input, Instruction, IntBinary, IntUnary, MarkOp, Reducer,
    SignalPixel, Slot, SlotKind,
};

macro_rules! algebra {
    ($($name:ident => $method:ident ($($field:ident: $ty:ty),* $(,)?) |$m:ident| $rule:block)*) => {
        #[allow(clippy::too_many_arguments)]
        pub(crate) trait Algebra: Default {
            fn append(&mut self, other: &mut Self);
            fn words(&self) -> usize;
            $(fn $method(&mut self, $($field: $ty),*);)*
        }

        impl Algebra for Vec<Instruction> {
            fn append(&mut self, other: &mut Self) { Vec::append(self, other) }
            fn words(&self) -> usize { self.iter().map(Instruction::width).sum() }
            $(fn $method(&mut self, $($field: $ty),*) {
                self.push(Instruction::$name { $($field),* })
            })*
        }

        impl Algebra for Measure {
            fn append(&mut self, other: &mut Self) { self.join(std::mem::take(other)) }
            fn words(&self) -> usize { self.size }
            $(#[allow(unused_variables)]
            fn $method(&mut self, $($field: $ty),*) {
                let $m = self;
                $rule
            })*
        }

        impl Measure {
            pub(super) fn decoded(&mut self, op: Instruction) {
                // A control edge in an existing image may target any word boundary.
                self.open = false;
                match op {
                    $(Instruction::$name { $($field),* } => self.$method($($field),*),)*
                }
            }
        }
    }
}

algebra! {
    Const => constant(bank: Bank, dst: Slot, bits: u32) |m| {
        m.charge(bank, dst, &[], 1, Kind::Normal, false, Update::Const { bank, dst, bits });
    }
    Param => param(bank: Bank, dst: Slot, index: u16) |m| {
        m.charge(bank, dst, &[], 1, Kind::Normal, false, Update::Param { bank, dst, index });
    }
    Context => context(dst: Slot, read: ContextRead, word: Slot) |m| {
        m.spatial |= read.reads_geometry();
        m.charge(read.bank(), dst, &[(Int, word)], 1, Kind::Normal, false, Update::Context { dst, read });
    }
    FloatUnary => float_unary(op: FloatUnary, dst: Slot, a: Slot) |m| {
        m.charge(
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
    }
    FloatBinary => float_binary(op: FloatBinary, colors: Colors, dst: Slot, a: Slot, b: Slot) |m| {
        m.charge(
            colors.bank(None),
            dst,
            &[(colors.bank(Some(0)), a), (colors.bank(Some(1)), b)],
            colors.channels(),
            Kind::Normal,
            matches!(op, FloatBinary::Power | FloatBinary::Atan2),
            Update::FloatBinary { op, colors, dst, a, b },
        );
    }
    FloatTable => float_table(op: FloatBinary, dst: Slot, a: Slot, table: Slot, index: Slot, start: Slot) |m| {
        m.charge(
            Float,
            dst,
            &[(Float, a), (Float, table), (Int, index), (Int, start)],
            1,
            Kind::Broadcast,
            matches!(op, FloatBinary::Power | FloatBinary::Atan2),
            Update::Clear(Float, dst),
        );
    }
    Clamp => clamp(dst: Slot, value: Slot, min: Slot, max: Slot) |m| {
        m.simple(Float, dst, &[(Float, value), (Float, min), (Float, max)], Kind::Normal);
    }
    Mix => mix(colors: Colors, dst: Slot, a: Slot, b: Slot, amount: Slot) |m| {
        m.charge(
            colors.bank(None),
            dst,
            &[(colors.bank(Some(0)), a), (colors.bank(Some(1)), b), (colors.bank(Some(2)), amount)],
            colors.channels(),
            Kind::Normal,
            false,
            Update::Clear(colors.bank(None), dst),
        );
    }
    IntUnary => int_unary(op: IntUnary, dst: Slot, a: Slot) |m| {
        m.simple(Int, dst, &[(Int, a)], Kind::Normal);
    }
    IntBinary => int_binary(op: IntBinary, dst: Slot, a: Slot, b: Slot) |m| {
        m.charge(
            Int,
            dst,
            &[(Int, a), (Int, b)],
            1,
            Kind::Normal,
            false,
            Update::IntBinary { op, dst, a, b },
        );
    }
    IntToFloat => int_to_float(dst: Slot, a: Slot) |m| {
        m.charge(Float, dst, &[(Int, a)], 1, Kind::Normal, false, Update::IntToFloat { dst, a });
    }
    FloatToInt => float_to_int(dst: Slot, a: Slot) |m| {
        m.charge(Int, dst, &[(Float, a)], 1, Kind::Normal, false, Update::FloatToInt { dst, a });
    }
    Extent => extent(high: bool, bank: Bank, dst: Slot, src: Slot) |m| {
        m.simple(bank, dst, &[(bank, src)], Kind::Extent);
    }
    Compare => compare(op: CompareOp, bank: Bank, dst: Slot, a: Slot, b: Slot) |m| {
        m.charge(
            Bool,
            dst,
            &[(bank, a), (bank, b)],
            1,
            Kind::Normal,
            false,
            Update::Compare { op, bank, dst, a, b },
        );
    }
    ColorComponent => color_component(op: ColorComponent, dst: Slot, color: Slot) |m| {
        m.simple(Float, dst, &[(Color, color)], Kind::Normal);
    }
    Hsv => hsv(dst: Slot, hue: Slot, saturation: Slot, value: Slot) |m| {
        m.simple(Color, dst, &[(Float, hue), (Float, saturation), (Float, value)], Kind::Normal);
    }
    Recolor => recolor(shift: bool, dst: Slot, color: Slot, hue: Slot) |m| {
        m.simple(Color, dst, &[(Color, color), (Float, hue)], Kind::Normal);
    }
    Curve => curve(op: CurveOp, dst: Slot, curve: Slot, value: Slot, before: Slot) |m| {
        m.simple(Float, dst, &[(Resource, curve), (Float, value), (Float, before)], Kind::Resource);
    }
    Gradient => gradient(dst: Slot, gradient: Slot, position: Slot, scale: Slot) |m| {
        m.charge(
            Color,
            dst,
            &[(Resource, gradient), (Float, position), (Float, scale)],
            1,
            Kind::Resource,
            false,
            Update::Gradient { dst, position, scale },
        );
    }
    Mark => mark(op: MarkOp, dst: Slot, marks: Slot, operand: Slot) |m| {
        let (bank, arg) = if op == MarkOp::LastIndex { (Int, Float) } else { (Float, Int) };
        m.simple(bank, dst, &[(Resource, marks), (arg, operand)], Kind::Resource);
    }
    Track => track(dst: Slot, track: Slot, channel: Slot, time: Slot) |m| {
        m.simple(Float, dst, &[(Resource, track), (Int, channel), (Float, time)], Kind::Resource);
    }
    MarkText => mark_text(dst: Slot, marks: Slot, index: Slot, char: Slot) |m| {
        m.simple(Int, dst, &[(Resource, marks), (Int, index), (Int, char)], Kind::Resource);
    }
    Partition => partition(dst: Slot, table: Slot, len: Slot, value: Slot) |m| {
        m.simple(Int, dst, &[(Float, table), (Int, len), (Float, value)], Kind::Normal);
    }
    Glyph => glyph(op: GlyphOp, dst: Slot, font: Slot, code: Slot, x: Slot, y: Slot) |m| {
        m.simple(Float, dst, &[(Resource, font), (Int, code), (Float, x), (Float, y)], Kind::Resource);
    }
    Image => image(op: ImageOp, dst: Slot, image: Slot, frame: Slot, x: Slot, y: Slot) |m| {
        let bank = match op {
            ImageOp::Color => Color,
            ImageOp::Frames => Int,
            _ => Float,
        };
        m.simple(bank, dst, &[(Resource, image), (Int, frame), (Float, x), (Float, y)], Kind::Resource);
    }
    Length => resource_length(marks: bool, dst: Slot, resource: Slot) |m| {
        m.simple(Int, dst, &[(Resource, resource)], Kind::Resource);
    }
    Index => index(bank: Bank, dst: Slot, array: Slot, index: Slot, default: Slot) |m| {
        m.simple(bank, dst, &[(Resource, array), (Int, index), (bank, default)], Kind::Resource);
    }
    Select => select(bank: Bank, dst: Slot, condition: Slot, yes: Slot, no: Slot) |m| {
        m.charge(
            bank,
            dst,
            &[(Bool, condition), (bank, yes), (bank, no)],
            bank.width(),
            Kind::Normal,
            false,
            Update::Select { bank, dst, condition, yes, no },
        );
    }
    Move => copy(bank: Bank, dst: Slot, src: Slot) |m| {
        m.charge(
            bank,
            dst,
            &[(bank, src)],
            bank.width(),
            Kind::Normal,
            false,
            Update::Move { bank, dst, src },
        );
    }
    Read => signal(dst: Slot, input: u16, pixel: SignalPixel<Slot>) |m| {
        m.simple(Color, dst, &[(Int, pixel.index().copied().unwrap_or(Slot::NONE))], Kind::Signal);
    }
    Search => search(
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
    ) |m| {
        let split = 2 + u32::from(producer_len);
        let last = split + u32::from(payload_len);
        m.repeat(last, start, end);
        m.touch(Int, indices, 0);
        m.touch(Int, index, split);
        for v in [x, y, dx, dy, xs, ys] {
            m.touch(Float, v, last)
        }
        m.touch(bank, value, last);
        m.touch(bank, acc, last);
        m.control(Term::Search { start, end, producer_len, payload_len, index, indices, acc, bank })
    }
    Tabulate => tabulate(
        bank: Bank,
        prefix: bool,
        dst: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        value: Slot,
        len: u8,
    ) |m| {
        m.repeat(len.into(), start, end);
        m.touch(Int, index, 0);
        m.touch(bank, value, len.into());
        m.touch(bank, dst, len.into());
        m.control(Term::Tabulate { index, start, end, prefix, len, bank, dst })
    }
    Lookup => lookup(bank: Bank, dst: Slot, table: Slot, index: Slot, start: Slot) |m| {
        m.charge(
            bank,
            dst,
            &[(bank, table), (Int, index), (Int, start)],
            bank.width(),
            Kind::Lookup,
            false,
            Update::Clear(bank, dst),
        );
    }
    Guard => guard(condition: Slot, holds: bool, len: u16) |m| {
        m.touch(Bool, condition, len.into());
        m.control(Term::Guard { condition, holds, len })
    }
    Branch => branch(condition: Slot, then_len: u16, else_len: u16) |m| {
        m.touch(Bool, condition, 0);
        m.control(Term::Branch { condition, then_len, else_len })
    }
    Switch => switch(index: Slot, base: u16, cases: u8, len: u16) |m| {
        m.touch(Int, index, 0);
        m.touch(Int, index, len.into());
        m.control(Term::Switch { index, base, cases, len })
    }
    Case => case(start: u16, len: u16) |m| {
        m.control(Term::Case { start, len })
    }
    Reduce => reduce(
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
    ) |m| {
        let last = 1 + u32::from(loop_len) + u32::from(contribute_len);
        m.repeat(last, start, end);
        m.touch(Int, index, 0);
        m.touch(Bool, filter, 1 + u32::from(loop_len));
        m.touch(bank, value, last);
        m.touch(bank, acc, last);
        m.control(Term::Reduce { index, start, end, reducer, filter, acc, bank, loop_len, contribute_len })
    }
    Stencil => stencil(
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
    ) |m| {
        let split = 1 + u32::from(weight_len);
        let last = split + u32::from(tap_len);
        m.repeat(last, start, end);
        m.touch(Int, index, 0);
        m.touch(Float, weight, split);
        m.touch(Float, scale, last);
        m.touch(Float, pixel, last);
        m.touch(Color, acc, last);
        m.stencil = true;
        m.control(Term::Stencil { start, end, edges, weight_len, tap_len, index, acc })
    }
    Scan => scan(direction: Direction, dst: Slot, decay: Slot, contribution: Slot, cache: u8, body_len: u16) |m| {
        let last = u32::from(body_len);
        m.loops.push((m.size, m.size + usize::from(body_len)));
        m.touch(Float, decay, last);
        m.touch(Color, contribution, last);
        m.touch(Color, dst, last);
        m.control(Term::Scan { body_len, cache, dst })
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
    Guard {
        condition: Slot,
        holds: bool,
        len: u16,
    },
    Tabulate {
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
            Self::Reduce { .. } | Self::Stencil { .. } => 2,
            Self::Search { .. } => 3,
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
                    if let Term::Reduce { filter, .. } = *term {
                        need(&mut live, Bool, filter)
                    }
                }
                Term::Run(_) | Term::Scan { .. } | Term::Case { .. } => {}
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
        self.uses
            .extend(other.uses.into_iter().map(|(at, b, s)| (at + base, b, s)));
        self.loops
            .extend(other.loops.into_iter().map(|(a, b)| (a + base, b + base)));
        self.terms.extend(other.terms);
        self.indexed |= other.indexed;
        self.spatial |= other.spatial;
        self.structure |= other.structure;
        self.stencil |= other.stencil;
        self.size += other.size;
        self.open = false;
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
