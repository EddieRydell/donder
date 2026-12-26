//! Fold the scheduled IR into resource attributes or concrete bytecode.
//! Both interpretations visit exactly the same binders, aliases and covers.
use crate::vm::Name;
use crate::vm::Registers;
mod structured;
use super::facts::{Axis, Facts, RegionId, Stage, is_leaf};
use super::facts::{Indexing, Kernel};
use super::{LowerError, pointwise};
use crate::vm::VReg;
use donder_language::ir::{Binary, Constant, Context};
use donder_language::vm::InstructionSet;
use donder_language::{
    FloatBinary, IntBinary, SignalPixel, vm::Bank, vm::Colors, vm::CompareOp, vm::ContextRead,
    vm::Input, vm::Reducer, vm::Scratch, vm::Slot,
};
use donder_language::{values::Color, values::Identifier, values::Type, values::Value};
use std::collections::HashMap;

/// Structural elimination of a scheduled term. The primitive signatures
/// are shared with the strip machine. Neither choice of carrier is needed
/// to define this traversal. Only a cost derivation needs range proofs.
pub(crate) trait Algebra: InstructionSet + Default {
    type Bounds: Default;
    fn bind(
        _: &mut Self::Bounds,
        _: &Registers,
        _: &crate::vm::Loop,
        _: Option<i32>,
        _: Option<VReg>,
    );
    fn append(&mut self, other: &mut Self);
    fn words(&self) -> usize;
}

pub(crate) struct ResultOf<B: Algebra> {
    pub head: B,
    pub query: B,
    pub target: B,
    pub body: B,
    pub repetitions: B::Bounds,
    pub result: Slot,
    pub counts: [Scratch; 2],
    pub depth: u16,
    pub scans: u16,
    pub resources: Vec<Value>,
    pub enums: Vec<Identifier>,
}
pub(crate) fn fold<B: Algebra>(
    graph: &Registers,
    root: VReg,
    facts: &Facts,
) -> Result<ResultOf<B>, LowerError> {
    let mut fold = Interpret::new(graph, facts);
    let nodes = &facts.nodes;
    let mut query = B::default();
    let mut target = B::default();
    let mut body = B::default();
    for (stage, code) in [(Stage::Query, &mut query), (Stage::Target, &mut target)] {
        for &node in nodes {
            if facts[node].stage == stage && !is_leaf(graph, node) {
                fold.node(node, code);
            }
        }
        for range in &facts.producers {
            let group = &facts.fields[range.clone()];
            if group[0].at(stage) {
                fold.field(&group[0], &group[1..], code);
            }
        }
    }
    fold.region(0, &mut body);
    let result = fold.operand(root);
    fold.finish(query, target, body, result)
}

struct Interpret<'a, B: Algebra> {
    graph: &'a Registers<'a>,
    facts: &'a Facts,
    values: Vec<Slot>,
    axis: Axis,
    /// Hoisted constants and resource leaves, loaded once before the query stage.
    head: B,
    constants: HashMap<Constant, Slot>,
    leaves: HashMap<VReg, Slot>,
    /// Unplaced words and flags by scalar or row shape.
    next: [Scratch; 2],
    indices: Vec<u16>,
    resources: Vec<Value>,
    /// Each table output's table row and its index's start.
    tables: HashMap<VReg, (Slot, Slot)>,
    gathers: HashMap<VReg, (Slot, Slot)>,
    /// Frame caches so far, one per scan.
    scan_count: u16,
    repetitions: B::Bounds,
    /// Selections open at the current point, and the most at any point.
    depth: u16,
    deepest: u16,
    error: Option<LowerError>,
}

impl<'a, B: Algebra> Interpret<'a, B> {
    fn new(graph: &'a Registers<'a>, facts: &'a Facts) -> Self {
        Self {
            graph,
            facts,
            values: vec![Slot::NONE; graph.nodes().len()],
            axis: Axis::Pixel,
            head: B::default(),
            constants: HashMap::new(),
            leaves: HashMap::new(),
            next: [Scratch::default(); 2],
            indices: {
                use donder_language::vm::{ParamStorage, ParameterKind};
                let mut sizes = [0u16; 3];
                graph
                    .slots
                    .params
                    .iter()
                    .map(|p| {
                        let i = match ParameterKind::for_type(&p.ty).storage() {
                            Some(ParamStorage::Word) => 0,
                            Some(ParamStorage::Resource) => 1,
                            None => 2,
                        };
                        let id = sizes[i];
                        sizes[i] = id.saturating_add(1);
                        id
                    })
                    .collect()
            },
            resources: Vec::new(),
            tables: HashMap::new(),
            gathers: HashMap::new(),
            scan_count: 0,
            repetitions: B::Bounds::default(),
            depth: 0,
            deepest: 0,
            error: None,
        }
    }

    fn fail(&mut self, error: LowerError) {
        self.error.get_or_insert(error);
    }

    /// A new virtual slot; a color's is the first of three floats.
    fn fresh(&mut self, bank: Bank, row: bool) -> Slot {
        let next = self.next[usize::from(row)].get_mut(bank);
        let index = *next;
        *next = next.saturating_add(bank.width());
        if u32::from(index) + u32::from(bank.width()) > u32::from(Slot::VIRTUAL) {
            self.fail(LowerError::VirtualSlots);
        }
        if row {
            Slot::row(index)
        } else {
            Slot::scalar(index)
        }
    }

    fn is_row(&self, node: VReg) -> bool {
        self.axis.varies(self.graph, node)
    }

    fn bank(&self, node: VReg) -> Bank {
        Bank::for_type(&self.graph.ty(node))
    }

    /// The slot `node` writes: a requested target or a new one.
    fn destination(&mut self, node: VReg) -> Slot {
        let slot = match self.facts[node].destination {
            Some(parent) => {
                let result = self.values[parent.index()];
                assert!(
                    !result.is_none(),
                    "the branch binds its result before its arms"
                );
                result
            }
            None => self.fresh(self.bank(node), self.is_row(node)),
        };
        self.values[node.index()] = slot;
        slot
    }

    /// The slot holding an operand's value.
    fn operand(&mut self, node: VReg) -> Slot {
        let slot = self.values[node.index()];
        if !slot.is_none() {
            return slot;
        }
        match self.graph.form(node) {
            Name::Const => self.constant(self.graph.literal(node)),
            Name::Param => self.leaf(node),
            op => unreachable!("operand {node:?} ({op:?}) is used before it is computed"),
        }
    }

    fn float_constant(&mut self, value: f32) -> Slot {
        self.constant(Constant {
            value: Value::Float(value),
            ty: Type::Float,
        })
    }

    fn constant(&mut self, constant: Constant) -> Slot {
        if let Some(&slot) = self.constants.get(&constant) {
            return slot;
        }
        let bank = Bank::for_type(&constant.ty);
        let dst = self.fresh(bank, false);

        match &constant.value {
            Value::Float(_) | Value::Int(_) | Value::Color(_) => {
                Self::literal(&mut self.head, dst, &constant.value);
            }
            Value::Bool(value) => self.head.constant(Bank::Bool, dst, u32::from(*value)),
            Value::Enum(name) => {
                let index = self.facts.enum_index(name);
                self.head.constant(Bank::Int, dst, u32::from(index));
            }
            Value::Curve(_)
            | Value::Gradient(_)
            | Value::Marks(_)
            | Value::Track(_)
            | Value::Font(_)
            | Value::Image(_)
            | Value::Array(_) => {
                self.resources.push(constant.value.clone());
                let index = self.resources.len() as u32 - 1;
                self.head.constant(Bank::Resource, dst, index);
            }
            Value::Void => unreachable!("checked constants have values"),
        }
        self.constants.insert(constant, dst);
        dst
    }

    fn literal(code: &mut B, dst: Slot, value: &Value) {
        match value {
            Value::Float(x) => code.constant(Bank::Float, dst, x.to_bits()),
            Value::Int(x) => code.constant(Bank::Int, dst, *x as u32),
            Value::Color(c) => {
                for (channel, x) in [c.red, c.green, c.blue].into_iter().enumerate() {
                    code.constant(Bank::Float, dst.channel(channel as u16), x.to_bits());
                }
            }
            _ => unreachable!("only numeric and color literals are placed locally"),
        }
    }

    /// A resource or enum parameter, loaded once before the query stage.
    fn leaf(&mut self, node: VReg) -> Slot {
        if let Some(&slot) = self.leaves.get(&node) {
            return slot;
        }
        debug_assert_eq!(self.graph.form(node), Name::Param);
        let index = self.graph.param(node);
        let ty = self.graph.ty(node).clone();
        let bank = Bank::for_type(&ty);
        debug_assert!(
            bank == Bank::Resource || matches!(ty, Type::Enum(_)),
            "primitive parameters are scheduled"
        );
        let dst = self.fresh(bank, false);
        let index = self.bank_index(index as usize);
        self.head.param(bank, dst, index);
        self.leaves.insert(node, dst);
        dst
    }

    /// A parameter's bank within its storage.
    fn bank_index(&self, param: usize) -> u16 {
        self.indices[param]
    }

    /// Interpret the nodes of a region in order.
    fn region(&mut self, region: RegionId, code: &mut B) {
        for &node in &self.facts.regions[region].nodes {
            if let Some(&(map, zero)) = self.gathers.get(&node) {
                let table = self.operand(node);
                let dst = self.destination(node);
                code.lookup(self.bank(node), dst, table, map, zero);
            } else {
                self.node(node, code);
            }
        }
    }

    fn node(&mut self, node: VReg, code: &mut B) {
        let graph = self.graph;
        // A stored field is produced once and consumed at a separate use site.
        if self.facts[node].consumed
            && (!self.facts[node].lookup || self.tables.contains_key(&node))
        {
            return;
        }
        // A filled table's output is read from it.
        if self.facts[node].lookup && self.tables.contains_key(&node) {
            let id = graph
                .loops_of(node)
                .innermost()
                .unwrap_or_else(|| unreachable!("a table output varies with its loop"));
            let index = self.values[graph.loop_(id).index.index()];
            let (table, start) = self.tables[&node];
            let bank = self.bank(node);
            let dst = self.fresh(bank, !index.is_scalar());
            code.lookup(bank, dst, table, index, start);
            self.values[node.index()] = dst;
            return;
        }
        match self.facts[node].kernel {
            Kernel::Direct | Kernel::Extremum { .. } => {}
            Kernel::Winner { best, default } => {
                let pick = self.values[node.index()];
                let best = self.operand(best);
                let valid = self.fresh(Bank::Bool, !best.is_scalar());
                code.compare(CompareOp::Equal, Bank::Float, valid, best, best);
                let dst = self.destination(node);
                select(Bank::Int, dst, valid, pick, self.operand(default), code);
                return;
            }
            Kernel::Covered => return,
            kernel => {
                let dst = self.destination(node);
                match kernel {
                    Kernel::ScaledSum { x, a, y, subtract } => {
                        let b = self.float_constant(if subtract { -1. } else { 1. });
                        code.pair(
                            false,
                            dst,
                            self.operand(x),
                            self.operand(a),
                            self.operand(y),
                            b,
                        );
                    }
                    Kernel::Pair { distance, args } => {
                        let [x, a, y, b] = args.map(|v| self.operand(v));
                        code.pair(distance, dst, x, a, y, b);
                    }
                    Kernel::Gradient {
                        gradient,
                        position,
                        scale,
                    } => code.gradient(
                        dst,
                        self.operand(gradient),
                        self.operand(position),
                        self.operand(scale),
                    ),
                    Kernel::Recolor { color, hue, shift } => {
                        code.recolor(shift, dst, self.operand(color), self.operand(hue))
                    }
                    Kernel::Mix {
                        a,
                        b,
                        amount,
                        colors,
                    } => code.mix(
                        colors,
                        dst,
                        self.operand(a),
                        self.operand(b),
                        self.operand(amount),
                    ),
                    _ => unreachable!(),
                };
                return;
            }
        }
        match graph.form(node) {
            // Only the scheduled graph node can use a local binding. A
            // synthesized literal of equal value can occur outside its arm.
            Name::Const if self.facts[node].region.is_some() => {
                let dst = self.destination(node);
                Self::literal(code, dst, &graph.literal(node).value);
            }
            Name::Const => {}
            Name::Integral => unreachable!("instantiation replaces parameter integrals"),
            Name::Param if is_leaf(graph, node) => {}
            Name::Param => {
                let index = graph.param(node);
                let index = self.bank_index(index as usize);
                let bank = self.bank(node);
                let dst = self.destination(node);
                code.param(bank, dst, index);
            }
            Name::Context => {
                let context = graph.tag(node).into();
                match pixel_input(context) {
                    Some(input) => {
                        self.values[node.index()] = Slot::input(input);
                    }
                    None => code.context(self.destination(node), context_read(context), Slot::NONE),
                }
            }
            // A reduction writes its own index.
            Name::Binder => {}
            Name::Unary => {
                let [a] = graph.inputs(node);
                let op = graph.tag(node).into();
                let src = self.operand(a);
                if let Some(alias) = pointwise::projection(op, src) {
                    self.values[node.index()] = alias;
                } else {
                    let dst = self.destination(node);
                    pointwise::unary(code, op, &graph.ty(a), dst, src, |c| self.constant(c));
                }
            }
            Name::Binary => {
                let [a, b] = graph.inputs(node);
                self.binary(node, graph.tag(node).into(), a, b, code)
            }
            Name::Ternary => {
                let [a, b, c] = graph.inputs(node);
                let op = graph.tag(node).into();
                let args = [a, b, c].map(|n| self.operand(n));
                pointwise::ternary(op, self.bank(node), self.destination(node), args, code);
            }
            Name::Quaternary => {
                let [a, b, c, d] = graph.inputs(node);
                let op = graph.tag(node).into();
                let args = [a, b, c, d].map(|n| self.operand(n));
                pointwise::quaternary(code, op, self.destination(node), args);
            }
            Name::Choose => {
                let [condition, yes, no] = graph.inputs(node);
                if !self.facts[node].children.is_empty() {
                    self.branch(node, code);
                    return;
                }
                let condition = self.operand(condition);
                let (yes, no) = (self.operand(yes), self.operand(no));
                let bank = self.bank(node);
                let dst = self.destination(node);
                select(bank, dst, condition, yes, no, code);
            }
            Name::Switch => {
                let index = graph.args(node)[0];
                if !self.facts[node].children.is_empty() {
                    self.switch(node, index, code);
                } else {
                    self.choice(node, index, code);
                }
            }
            Name::Fold => self.reduce(node, code),
            // A stencil emits its tap and its neighbor.
            Name::Tap => {}
            Name::Neighbor => unreachable!("a stencil or scan places its neighbor"),
            Name::Scan => self.scan(node, code),
            Name::Items => unreachable!("array literals are folded into picks"),
            Name::Pick => {
                let xs = graph.args(node);
                self.pick(node, xs[0], &xs[1..], code)
            }
            Name::Read => {
                let input = graph.slot(node);
                let pixel = graph.pixel(node);
                let pixel = pixel.map(|index| self.operand(index));
                code.signal(self.destination(node), input as u16, pixel);
            }
            k => unreachable!("invalid instruction form {k:?}"),
        }
    }

    /// One of `items` at a clamped index: an item of the array of constant
    /// items, or else the last, unless the index is below an earlier one's
    /// successor.
    fn pick(&mut self, node: VReg, index: VReg, items: &[VReg], code: &mut B) {
        let index = self.operand(index);
        if let Indexing::Table(values) = &self.facts.indexing[&node] {
            self.constant_item(node, index, values.clone(), code);
            return;
        }
        let sources: Vec<Slot> = items.iter().map(|&item| self.operand(item)).collect();
        let (bank, row) = (self.bank(node), self.is_row(node));
        let Some((&last, rest)) = sources.split_last() else {
            unreachable!("checked picks have items")
        };
        let mut chosen = last;
        for (at, &item) in rest.iter().enumerate().rev() {
            let bound = self.constant(Constant {
                value: Value::Int(at as i32 + 1),
                ty: Type::Int,
            });
            let below = self.fresh(Bank::Bool, row);
            code.compare(CompareOp::Less, Bank::Int, below, index, bound);
            let dst = if at == 0 {
                self.destination(node)
            } else {
                self.fresh(bank, row)
            };
            select(bank, dst, below, item, chosen, code);
            chosen = dst;
        }
        if rest.is_empty() {
            self.values[node.index()] = last;
        }
    }

    /// Item `index` (clamped) of an array of constant `items`.
    fn constant_item(&mut self, node: VReg, index: Slot, items: Value, code: &mut B) {
        let ty = self.graph.ty(node).clone();
        let array = self.constant(Constant {
            value: items,
            ty: Type::array(ty.clone()),
        });
        let default = self.constant(Constant {
            value: ty.default_value(),
            ty: ty.clone(),
        });
        code.index(
            Bank::for_type(&ty),
            self.destination(node),
            array,
            index,
            default,
        );
    }

    /// A switch without branching. Constant arms are an array indexed by the
    /// option; otherwise every arm is computed, and each but the one most
    /// options take is chosen where the index is one of its options.
    fn choice(&mut self, node: VReg, index: VReg, code: &mut B) {
        let slot = self.operand(index);
        let (fallback, chosen) = match &self.facts.indexing[&node] {
            Indexing::Table(values) => return self.constant_item(node, slot, values.clone(), code),
            Indexing::Tests { fallback, cases } => (*fallback, cases),
            Indexing::Clamped | Indexing::Branch { .. } => unreachable!("non-branching switch"),
        };
        let (bank, row, index_row) = (self.bank(node), self.is_row(node), self.is_row(index));
        let mut result = self.operand(fallback);
        if chosen.is_empty() {
            self.values[node.index()] = result;
            return;
        }
        for (at, (arm, options)) in chosen.iter().enumerate() {
            let mut condition: Option<Slot> = None;
            for &option in options {
                let constant = self.constant(Constant {
                    value: Value::Int(i32::from(option)),
                    ty: Type::Int,
                });
                let equal = self.fresh(Bank::Bool, index_row);
                code.compare(CompareOp::Equal, Bank::Int, equal, slot, constant);
                condition = Some(match condition {
                    None => equal,
                    Some(previous) => {
                        let yes = self.constant(Constant {
                            value: Value::Bool(true),
                            ty: Type::Bool,
                        });
                        let either = self.fresh(Bank::Bool, index_row);
                        select(Bank::Bool, either, previous, yes, equal, code);
                        either
                    }
                });
            }
            let Some(condition) = condition else {
                unreachable!("every arm has an option")
            };
            let value = self.operand(*arm);
            let dst = if at + 1 == chosen.len() {
                self.destination(node)
            } else {
                self.fresh(bank, row)
            };
            select(bank, dst, condition, value, result, code);
            result = dst;
        }
    }

    fn binary(&mut self, node: VReg, op: Binary, a: VReg, rhs: VReg, code: &mut B) {
        let graph = self.graph;
        if let Some(selected) = self.facts[node].operand {
            use super::facts::Operand;
            let a = self.operand(a);
            let dst = self.destination(node);
            match selected {
                Operand::Fraction => code.float_unary(donder_language::FloatUnary::Fract, dst, a),
                Operand::Field { op, index } => {
                    let (table, start) = self.tables[&rhs];
                    code.float_table(op, dst, a, table, self.operand(index), start)
                }
                Operand::Entry { op, table, index } => code.float_table(
                    op,
                    dst,
                    a,
                    self.operand(table),
                    self.operand(index),
                    self.constant(Constant {
                        value: Value::Int(0),
                        ty: Type::Int,
                    }),
                ),
            };
            return;
        }
        let args = [a, rhs].map(|n| self.operand(n));
        let banks = [a, rhs].map(|n| self.bank(n));
        pointwise::binary(
            code,
            op,
            banks,
            &graph.ty(node),
            self.destination(node),
            args,
            |c| self.constant(c),
        );
    }

    /// Write `value` into `result`, unless it was computed there.
    fn assign(&mut self, result: Slot, value: VReg, code: &mut B) {
        let src = self.operand(value);
        if src != result {
            copy(self.bank(value), result, src, code);
        }
    }

    fn length(&mut self, code: &B) -> u16 {
        self.length_of(code.words() as u32)
    }

    /// A count of words, as code lengths hold it.
    fn length_of(&mut self, words: u32) -> u16 {
        u16::try_from(words).unwrap_or_else(|_| {
            self.fail(LowerError::Code);
            0
        })
    }

    /// Open `count` selections for nested code.
    fn open(&mut self, count: u16) {
        self.depth += count;
        self.deepest = self.deepest.max(self.depth);
    }

    fn finish(self, query: B, target: B, body: B, result: Slot) -> Result<ResultOf<B>, LowerError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        Ok(ResultOf {
            head: self.head,
            query,
            target,
            body,
            result,
            counts: self.next,
            depth: self.deepest,
            scans: self.scan_count,
            resources: self.resources,
            enums: self.facts.enums.clone(),
            repetitions: self.repetitions,
        })
    }
}
/// `dst = src` of `bank`.
fn copy<B: Algebra>(bank: Bank, dst: Slot, src: Slot, code: &mut B) {
    code.copy(bank, dst, src);
}

/// A choice of `bank`.
fn select<B: Algebra>(bank: Bank, dst: Slot, condition: Slot, yes: Slot, no: Slot, code: &mut B) {
    code.select(bank, dst, condition, yes, no);
}

pub(crate) fn pixel_input(context: Context) -> Option<Input> {
    match context {
        Context::PixelIndex => Some(Input::PixelIndex),
        Context::PixelX => Some(Input::PixelX),
        Context::PixelY => Some(Input::PixelY),
        Context::PixelZ => Some(Input::PixelZ),
        Context::PixelMember => Some(Input::PixelMember),
        Context::PixelStrand => Some(Input::PixelStrand),
        Context::PixelAlong => Some(Input::PixelAlong),
        _ => None,
    }
}

fn context_read(context: Context) -> ContextRead {
    match context {
        Context::Time => ContextRead::Seconds,
        Context::Origin => ContextRead::Origin,
        Context::Duration => ContextRead::Duration,
        Context::FrameRate => ContextRead::FrameRate,
        Context::TargetCount => ContextRead::PixelCount,
        Context::TargetMinX => ContextRead::TargetMinX,
        Context::TargetMinY => ContextRead::TargetMinY,
        Context::TargetMaxX => ContextRead::TargetMaxX,
        Context::TargetMaxY => ContextRead::TargetMaxY,
        Context::TargetMinZ => ContextRead::TargetMinZ,
        Context::TargetMaxZ => ContextRead::TargetMaxZ,
        Context::TargetMembers => ContextRead::TargetMembers,
        Context::TargetStrands => ContextRead::TargetStrands,
        Context::TargetStrandLength => ContextRead::TargetStrandLength,
        _ => unreachable!("pixel context is a strip input"),
    }
}
