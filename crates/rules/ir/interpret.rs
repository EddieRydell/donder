//! Fold the scheduled IR into resource attributes or concrete bytecode.
//! Both interpretations visit exactly the same binders, aliases and covers.
#[path = "structured.rs"]
mod structured;
use super::facts::{Axis, Facts, RegionId, Stage, is_leaf};
use super::kernel::Kernel;
use super::{LowerError, pointwise};
use crate::work::Algebra;
use donder_language::ir::{self, Binary, Constant, Context, Graph, Node, Op, Unary, distinct};
use donder_runtime_types::bytecode::{
    Bank, Colors, CompareOp, ContextRead, FloatBinary, Input, IntBinary, Reducer, Scratch,
    SignalPixel, Slot,
};
use donder_runtime_types::{Color, Identifier, Type, Value};
use std::collections::HashMap;

pub(super) struct ResultOf<B> {
    pub head: B,
    pub query: B,
    pub target: B,
    pub body: B,
    pub repetitions: Vec<crate::work::LoopCost>,
    pub result: Slot,
    pub counts: [Scratch; 2],
    pub depth: u16,
    pub scans: u16,
    pub resources: Vec<Value>,
    pub enums: Vec<Identifier>,
}
pub(super) fn fold<B: Algebra>(
    graph: &Graph,
    root: Node,
    facts: &Facts,
) -> Result<ResultOf<B>, LowerError> {
    let mut fold = Interpret::new(graph, facts);
    let nodes = &facts.nodes;
    // Every bound enum value, read or automated, has an option index.
    for param in graph.params() {
        fold.enum_options(&param.ty);
    }
    for &node in nodes {
        fold.enum_options(graph.ty(node));
    }
    let mut query = B::default();
    let mut target = B::default();
    let mut body = B::default();
    for (stage, code) in [(Stage::Query, &mut query), (Stage::Target, &mut target)] {
        for &node in nodes {
            if facts[node].stage == stage && !is_leaf(graph, node) {
                fold.node(node, code);
            }
        }
        // Inferred outputs of one binder are adjacent and share bounds.
        for group in facts.fields.chunk_by(|a, b| a.index == b.index) {
            if !group[0].at(stage) {
                continue;
            }
            if facts.products.values().any(|p| {
                p.second == group[0].owner && group.iter().all(|f| p.aliases.contains_key(&f.value))
            }) {
                continue;
            }
            if facts.execution.vector && group.len() > 1 && group.iter().all(|f| f.batch) {
                fold.field(&group[0], &group[1..], code);
            } else {
                for field in group {
                    fold.field(field, &[], code);
                }
            }
        }
    }
    fold.region(0, &mut body);
    let result = fold.operand(root);
    fold.finish(query, target, body, result)
}

fn words(b: &impl Algebra) -> usize {
    b.words()
}

struct Interpret<'a, B> {
    graph: &'a Graph,
    facts: &'a Facts,
    values: Vec<Slot>,
    /// Requested destinations: a branch arm's value written in place.
    targets: Vec<Slot>,
    axis: Axis,
    /// Constants and resource leaves, loaded once before the query stage.
    head: B,
    constants: HashMap<Constant, Slot>,
    leaves: HashMap<Node, Slot>,
    /// Unplaced words and flags by scalar or row shape.
    next: [Scratch; 2],
    indices: Vec<u16>,
    resources: Vec<Value>,
    enums: Vec<Identifier>,
    /// Each table output's table row and its index's start.
    tables: HashMap<Node, (Slot, Slot)>,
    /// Frame caches so far, one per scan.
    scan_count: u16,
    repetitions: Vec<crate::work::LoopCost>,
    /// Selections open at the current point, and the most at any point.
    depth: u16,
    deepest: u16,
    error: Option<LowerError>,
}

impl<'a, B: Algebra> Interpret<'a, B> {
    fn new(graph: &'a Graph, facts: &'a Facts) -> Self {
        Self {
            graph,
            facts,
            values: vec![Slot::NONE; graph.nodes().len()],
            targets: vec![Slot::NONE; graph.nodes().len()],
            axis: Axis::Pixel,
            head: B::default(),
            constants: HashMap::new(),
            leaves: HashMap::new(),
            next: [Scratch::default(); 2],
            indices: {
                use donder_runtime_types::bytecode::{ParamStorage, ParameterKind};
                let mut sizes = [0u16; 3];
                graph
                    .params()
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
            enums: Vec::new(),
            tables: HashMap::new(),
            scan_count: 0,
            repetitions: Vec::new(),
            depth: 0,
            deepest: 0,
            error: None,
        }
    }

    /// Every option of an enum type, so each bound value has an index.
    fn enum_options(&mut self, ty: &Type) {
        match ty {
            Type::Enum(options) => {
                for option in options {
                    self.enum_index(option);
                }
            }
            Type::Array(item) => self.enum_options(item),
            _ => {}
        }
    }

    fn enum_index(&mut self, name: &Identifier) -> u16 {
        let index = match self.enums.iter().position(|existing| existing == name) {
            Some(index) => index,
            None => {
                self.enums.push(name.clone());
                self.enums.len() - 1
            }
        };
        index as u16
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
            self.fail(LowerError::Slots);
        }
        if row {
            Slot::row(index)
        } else {
            Slot::scalar(index)
        }
    }

    fn is_row(&self, node: Node) -> bool {
        self.axis.varies(self.graph, node)
    }

    fn bank(&self, node: Node) -> Bank {
        Bank::for_type(self.graph.ty(node))
    }

    /// The slot `node` writes: a requested target or a new one.
    fn destination(&mut self, node: Node) -> Slot {
        let target = std::mem::replace(&mut self.targets[node.index()], Slot::NONE);
        let slot = if target.is_none() {
            self.fresh(self.bank(node), self.is_row(node))
        } else {
            target
        };
        self.values[node.index()] = slot;
        slot
    }

    /// The slot holding an operand's value.
    fn operand(&mut self, node: Node) -> Slot {
        let slot = self.values[node.index()];
        if !slot.is_none() {
            return slot;
        }
        match self.graph.op(node) {
            Op::Constant(constant) => self.constant(constant.clone()),
            Op::Param(_) => self.leaf(node),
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
            Value::Float(value) => self.head.constant(Bank::Float, dst, value.to_bits()),
            Value::Int(value) => self.head.constant(Bank::Int, dst, *value as u32),
            Value::Bool(value) => self.head.constant(Bank::Bool, dst, u32::from(*value)),
            Value::Enum(name) => {
                let index = self.enum_index(name);
                self.head.constant(Bank::Int, dst, u32::from(index));
            }
            Value::Color(color) => {
                for (channel, value) in [color.red, color.green, color.blue].into_iter().enumerate()
                {
                    self.head
                        .constant(Bank::Float, dst.channel(channel as u16), value.to_bits());
                }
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

    /// A resource or enum parameter, loaded once before the query stage.
    fn leaf(&mut self, node: Node) -> Slot {
        if let Some(&slot) = self.leaves.get(&node) {
            return slot;
        }
        let Op::Param(index) = *self.graph.op(node) else {
            unreachable!("only parameters are leaves besides constants")
        };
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
            self.node(node, code);
        }
    }

    fn node(&mut self, node: Node, code: &mut B) {
        let graph = self.graph;
        // A stored field is produced once and consumed at a separate use site.
        if self.facts.execution.fuse
            && self.facts[node].consumed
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
        match graph.op(node).clone() {
            Op::Call { .. } => unreachable!("call in residual body"),
            // Constants and resource parameters load on first use.
            Op::Constant(_) => {}
            Op::ParamIntegral(_) => unreachable!("instantiation replaces parameter integrals"),
            Op::Param(_) if is_leaf(graph, node) => {}
            Op::Param(index) => {
                let index = self.bank_index(index as usize);
                let bank = self.bank(node);
                let dst = self.destination(node);
                code.param(bank, dst, index);
            }
            Op::Context(context) => match pixel_input(context) {
                Some(input) => {
                    self.values[node.index()] = Slot::input(input);
                }
                None => code.context(self.destination(node), context_read(context), Slot::NONE),
            },
            // A reduction writes its own index.
            Op::LoopIndex(_) => {}
            Op::Unary(op, a) => {
                let src = self.operand(a);
                if let Some(alias) = pointwise::projection(op, src) {
                    self.values[node.index()] = alias;
                } else {
                    let dst = self.destination(node);
                    pointwise::unary(code, op, graph.ty(a), dst, src, |c| self.constant(c));
                }
            }
            Op::Binary(op, a, b) => self.binary(node, op, a, b, code),
            Op::Ternary(op, a, b, c) => {
                let args = [a, b, c].map(|n| self.operand(n));
                pointwise::ternary(op, self.bank(node), self.destination(node), args, code);
            }
            Op::Quaternary(op, a, b, c, d) => {
                let args = [a, b, c, d].map(|n| self.operand(n));
                pointwise::quaternary(code, op, self.destination(node), args);
            }
            Op::Select(condition, yes, no) => {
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
            Op::Switch { index, arms } => {
                if !self.facts[node].children.is_empty() {
                    self.switch(node, index, &arms, code);
                } else {
                    self.choice(node, index, &arms, code);
                }
            }
            Op::Reduce(_) => self.reduce(node, code),
            // A stencil emits its tap and its neighbor.
            Op::Tap { .. } => {}
            Op::Neighbor => unreachable!("a stencil or scan places its neighbor"),
            Op::Scan { .. } => self.scan(node, code),
            Op::Items(_) => unreachable!("array literals are folded into picks"),
            Op::Pick { index, items } => self.pick(node, index, &items, code),
            Op::Read { input, pixel } => {
                let pixel = pixel.map(|index| self.operand(index));
                code.signal(self.destination(node), input as u16, pixel);
            }
        }
    }

    /// One of `items` at a clamped index: an item of the array of constant
    /// items, or else the last, unless the index is below an earlier one's
    /// successor.
    fn pick(&mut self, node: Node, index: Node, items: &[Node], code: &mut B) {
        let index = self.operand(index);
        if let Some(values) = self.constants_of(items) {
            self.constant_item(node, index, values, code);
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

    /// The values of `nodes`, when every one is a constant.
    fn constants_of(&self, nodes: &[Node]) -> Option<Vec<Value>> {
        nodes
            .iter()
            .map(|&node| self.graph.constant_value(node).cloned())
            .collect()
    }

    /// Item `index` (clamped) of an array of constant `items`.
    fn constant_item(&mut self, node: Node, index: Slot, items: Vec<Value>, code: &mut B) {
        let ty = self.graph.ty(node).clone();
        let array = self.constant(Constant {
            value: Value::Array(items.into()),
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

    /// The program's index of each option of the enum `index` reads.
    fn option_indices(&mut self, index: Node) -> Vec<u16> {
        let Type::Enum(options) = self.graph.ty(index).clone() else {
            unreachable!("switches choose by an enum")
        };
        options
            .iter()
            .map(|option| self.enum_index(option))
            .collect()
    }

    /// A switch without branching. Constant arms are an array indexed by the
    /// option; otherwise every arm is computed, and each but the one most
    /// options take is chosen where the index is one of its options.
    fn choice(&mut self, node: Node, index: Node, arms: &[Node], code: &mut B) {
        let options = self.option_indices(index);
        let slot = self.operand(index);
        if let Some(values) = self.constants_of(arms) {
            // Indexed by the option's program index; other indices never occur.
            let last = options.iter().copied().max().unwrap_or(0);
            let mut items = vec![values[0].clone(); usize::from(last) + 1];
            for (value, &option) in values.into_iter().zip(&options) {
                items[usize::from(option)] = value;
            }
            self.constant_item(node, slot, items, code);
            return;
        }
        let shared = distinct(arms);
        let taking = |arm: Node| arms.iter().filter(|&&other| other == arm).count();
        let Some(&fallback) = shared.iter().max_by_key(|&&arm| taking(arm)) else {
            unreachable!("a switch has arms")
        };
        let chosen: Vec<Node> = shared.into_iter().filter(|&arm| arm != fallback).collect();
        let (bank, row, index_row) = (self.bank(node), self.is_row(node), self.is_row(index));
        let mut result = self.operand(fallback);
        if chosen.is_empty() {
            self.values[node.index()] = result;
            return;
        }
        for (at, &arm) in chosen.iter().enumerate() {
            let mut condition: Option<Slot> = None;
            for (&other, &option) in arms.iter().zip(&options) {
                if other != arm {
                    continue;
                }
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
            let value = self.operand(arm);
            let dst = if at + 1 == chosen.len() {
                self.destination(node)
            } else {
                self.fresh(bank, row)
            };
            select(bank, dst, condition, value, result, code);
            result = dst;
        }
    }

    fn binary(&mut self, node: Node, op: Binary, a: Node, rhs: Node, code: &mut B) {
        let graph = self.graph;
        if self.facts.execution.fuse
            && let Some(selected) = self.facts[node].operand
        {
            use super::kernel::Operand;
            let a = self.operand(a);
            let dst = self.destination(node);
            match selected {
                Operand::Fraction => {
                    code.float_unary(donder_runtime_types::bytecode::FloatUnary::Fract, dst, a)
                }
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
            graph.ty(node),
            self.destination(node),
            args,
            |c| self.constant(c),
        );
    }

    /// Write `value` into `result`, unless it was computed there.
    fn assign(&mut self, result: Slot, value: Node, code: &mut B) {
        let src = self.operand(value);
        if src != result {
            copy(self.bank(value), result, src, code);
        }
    }

    /// Compute `value` directly into `result` when its arm computes it alone.
    fn target(&mut self, value: Node, result: Slot, region: RegionId) {
        if self.facts.uses(value) == 1
            && self.facts[value].region == Some(region)
            && !is_leaf(self.graph, value)
            && !matches!(
                self.graph.op(value),
                Op::Reduce(_)
                    | Op::LoopIndex(_)
                    | Op::Context(_)
                    | Op::Unary(Unary::Red | Unary::Green | Unary::Blue, _)
            )
            && self.is_row(value) == !result.is_scalar()
        {
            self.targets[value.index()] = result;
        }
    }

    fn length(&mut self, code: &B) -> u16 {
        self.length_of(words(code) as u32)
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
            enums: self.enums,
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

pub(super) fn pixel_input(context: Context) -> Option<Input> {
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
