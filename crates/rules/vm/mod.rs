//! Strip bytecode. The query and target stages become scalar blocks and the
//! pixel region tree becomes the body: a branch is a `Branch` with its arms
//! inline, a switch a `Switch` with its cases and arms inline, a reduction a
//! `Reduce` with its parts inline. A value that varies
//! by pixel or signal is a row; every other value is a scalar. A color is
//! three float slots, and color arithmetic is float arithmetic on them.
mod structured;
use super::facts::{Axis, Facts, RegionId, Stage, is_leaf};
use super::kernel::Kernel;
use super::{LowerError, pointwise, slots};
use donder_language::ir::{self, Binary, Constant, Context, Graph, Node, Op, Unary, distinct};
use donder_runtime_types::bytecode::{
    Bank, BytecodeProgram, Colors, CompareOp, ContextRead, FloatBinary, Input, Instruction,
    IntBinary, MAX_DEPTH, MAX_ROW_BYTES, Reducer, Scratch, SignalPixel, Slot, param_bank,
};
use donder_runtime_types::{Color, Identifier, InstructionWord, Type, Value};
use std::collections::HashMap;

/// Slot allocation and limit checks finish before a candidate becomes
/// executable. Diagnostics, fusion probes and losing plans stop here.
pub(crate) struct Allocated {
    code: Vec<Instruction>,
    // Proven repetitions in outer-to-inner control order, never serialized.
    repetitions: Vec<crate::work::LoopCost>,
    words: u16,
    params: Vec<Type>,
    query_end: u16,
    target_end: u16,
    result: Slot,
    scalars: Scratch,
    rows: Scratch,
    depth: u16,
    resources: Vec<Value>,
    enums: Vec<Identifier>,
    scans: u16,
}

impl Allocated {
    pub(super) fn sections(&self) -> crate::work::Sections<'_> {
        crate::work::Sections::new(
            &self.code,
            self.query_end,
            self.target_end,
            &self.repetitions,
        )
    }

    pub(super) fn bytes(&self) -> usize {
        crate::PreparedShow::program_bytes(self.words.into(), self.resources.len())
    }
    pub(crate) fn storage(&self) -> crate::work::Storage {
        crate::work::Storage {
            arena_words: self.scalars.arena_words(self.rows),
            depth: self.depth,
            scans: self.scans,
        }
    }
    pub(super) fn compatible(&self, base: &Self) -> bool {
        self.storage().fits(base.storage())
            && self.resources == base.resources
            && self.enums == base.enums
            && self.code != base.code
    }
    pub(super) fn same(&self, other: &Self) -> bool {
        self.code == other.code
            && self.resources == other.resources
            && self.params == other.params
            && self.enums == other.enums
            && self.result == other.result
            && self.query_end == other.query_end
            && self.target_end == other.target_end
            && self.storage() == other.storage()
            && self.scalars == other.scalars
            && self.rows == other.rows
    }
    fn words(&self) -> Vec<InstructionWord> {
        let mut code = Vec::with_capacity(usize::from(self.words));
        for instruction in &self.code {
            InstructionWord::encode(instruction, &mut code);
        }
        debug_assert_eq!(code.len(), usize::from(self.words));
        code
    }

    pub(super) fn footprint(&self) -> usize {
        self.scalars.arena_words(self.rows) * 4
            + usize::from(self.words) * size_of::<InstructionWord>()
    }
    pub(super) fn encode(&self) -> BytecodeProgram {
        let code = self.words();
        BytecodeProgram {
            params: self.params.clone().into(),
            code: code.into(),
            query_end: self.query_end,
            target_end: self.target_end,
            result: self.result,
            scalars: self.scalars,
            rows: self.rows,
            depth: self.depth,
            resources: self.resources.clone().into(),
            enums: self.enums.clone().into(),
            scans: self.scans,
        }
    }
}

pub(super) fn compile(graph: &Graph, root: Node, facts: &Facts) -> Result<Allocated, LowerError> {
    let mut emitter = Emitter::new(graph, facts);
    let nodes = &facts.nodes;
    // Every bound enum value, read or automated, has an option index.
    for param in graph.params() {
        emitter.enum_options(&param.ty);
    }
    for &node in nodes {
        emitter.enum_options(graph.ty(node));
    }
    let mut query = Vec::new();
    let mut target = Vec::new();
    let mut body = Vec::new();
    for (stage, code) in [(Stage::Query, &mut query), (Stage::Target, &mut target)] {
        for &node in nodes {
            if facts[node].stage == stage && !is_leaf(graph, node) {
                emitter.node(node, code);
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
                emitter.field(&group[0], &group[1..], code);
            } else {
                for field in group {
                    emitter.field(field, &[], code);
                }
            }
        }
    }
    emitter.region(0, &mut body);
    let result = emitter.operand(root);
    emitter.finish(query, target, body, result)
}

/// Words of code `code` takes.
fn words(code: &[Instruction]) -> usize {
    code.iter().map(Instruction::width).sum()
}

struct Emitter<'a> {
    graph: &'a Graph,
    facts: &'a Facts,
    values: HashMap<Node, Slot>,
    /// Requested destinations: a branch arm's value written in place.
    targets: HashMap<Node, Slot>,
    axis: Axis,
    /// Constants and resource leaves, loaded once before the query stage.
    head: Vec<Instruction>,
    constants: HashMap<Constant, Slot>,
    leaves: HashMap<Node, Slot>,
    /// Unplaced words and flags by scalar or row shape.
    next: [Scratch; 2],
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

impl<'a> Emitter<'a> {
    fn new(graph: &'a Graph, facts: &'a Facts) -> Self {
        Self {
            graph,
            facts,
            values: HashMap::new(),
            targets: HashMap::new(),
            axis: Axis::Pixel,
            head: Vec::new(),
            constants: HashMap::new(),
            leaves: HashMap::new(),
            next: [Scratch::default(); 2],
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
        let slot = match self.targets.remove(&node) {
            Some(slot) => slot,
            None => self.fresh(self.bank(node), self.is_row(node)),
        };
        self.values.insert(node, slot);
        slot
    }

    /// The slot holding an operand's value.
    fn operand(&mut self, node: Node) -> Slot {
        if let Some(&slot) = self.values.get(&node) {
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
        let scalar = |bank, bits| Instruction::Const { bank, dst, bits };
        match &constant.value {
            Value::Float(value) => self.head.push(scalar(Bank::Float, value.to_bits())),
            Value::Int(value) => self.head.push(scalar(Bank::Int, *value as u32)),
            Value::Bool(value) => self.head.push(scalar(Bank::Bool, u32::from(*value))),
            Value::Enum(name) => {
                let index = self.enum_index(name);
                self.head.push(scalar(Bank::Int, u32::from(index)));
            }
            Value::Color(color) => {
                for (channel, value) in [color.red, color.green, color.blue].into_iter().enumerate()
                {
                    self.head.push(Instruction::Const {
                        bank: Bank::Float,
                        dst: dst.channel(channel as u16),
                        bits: value.to_bits(),
                    });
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
                self.head.push(scalar(Bank::Resource, index));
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
        self.head.push(Instruction::Param { bank, dst, index });
        self.leaves.insert(node, dst);
        dst
    }

    /// A parameter's bank within its storage.
    fn bank_index(&self, param: usize) -> u16 {
        param_bank(&self.param_types(), param)
    }

    fn param_types(&self) -> Vec<Type> {
        self.graph
            .params()
            .iter()
            .map(|param| param.ty.clone())
            .collect()
    }

    /// Emit the nodes of a region in order.
    fn region(&mut self, region: RegionId, code: &mut Vec<Instruction>) {
        for &node in &self.facts.regions[region].nodes {
            self.node(node, code);
        }
    }

    fn node(&mut self, node: Node, code: &mut Vec<Instruction>) {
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
            let index = self.values[&graph.loop_(id).index];
            let (table, start) = self.tables[&node];
            let bank = self.bank(node);
            let dst = self.fresh(bank, !index.is_scalar());
            code.push(Instruction::Lookup {
                bank,
                dst,
                table,
                index,
                start,
            });
            self.values.insert(node, dst);
            return;
        }
        match self.facts[node].kernel {
            Kernel::Direct | Kernel::Extremum { .. } => {}
            Kernel::Winner { best, default } => {
                let pick = self.values[&node];
                let best = self.operand(best);
                let valid = self.fresh(Bank::Bool, !best.is_scalar());
                code.push(Instruction::Compare {
                    op: CompareOp::Equal,
                    bank: Bank::Float,
                    dst: valid,
                    a: best,
                    b: best,
                });
                let dst = self.destination(node);
                select(Bank::Int, dst, valid, pick, self.operand(default), code);
                return;
            }
            Kernel::Covered => return,
            kernel => {
                let dst = self.destination(node);
                code.push(match kernel {
                    Kernel::Gradient {
                        gradient,
                        position,
                        scale,
                    } => Instruction::Gradient {
                        dst,
                        gradient: self.operand(gradient),
                        position: self.operand(position),
                        scale: self.operand(scale),
                    },
                    Kernel::Recolor { color, hue, shift } => Instruction::Recolor {
                        dst,
                        color: self.operand(color),
                        hue: self.operand(hue),
                        shift,
                    },
                    Kernel::Mix {
                        a,
                        b,
                        amount,
                        colors,
                    } => Instruction::Mix {
                        dst,
                        a: self.operand(a),
                        b: self.operand(b),
                        amount: self.operand(amount),
                        colors,
                    },
                    _ => unreachable!(),
                });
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
                code.push(Instruction::Param { bank, dst, index });
            }
            Op::Context(context) => match pixel_input(context) {
                Some(input) => {
                    self.values.insert(node, Slot::input(input));
                }
                None => code.push(Instruction::Context {
                    dst: self.destination(node),
                    read: context_read(context),
                    word: Slot::NONE,
                }),
            },
            // A reduction writes its own index.
            Op::LoopIndex(_) => {}
            Op::Unary(op, a) => {
                let src = self.operand(a);
                if let Some(alias) = pointwise::projection(op, src) {
                    self.values.insert(node, alias);
                } else {
                    let dst = self.destination(node);
                    code.push(pointwise::unary(op, graph.ty(a), dst, src, |c| {
                        self.constant(c)
                    }));
                }
            }
            Op::Binary(op, a, b) => self.binary(node, op, a, b, code),
            Op::Ternary(op, a, b, c) => {
                let args = [a, b, c].map(|n| self.operand(n));
                pointwise::ternary(op, self.bank(node), self.destination(node), args, code);
            }
            Op::Quaternary(op, a, b, c, d) => {
                let args = [a, b, c, d].map(|n| self.operand(n));
                code.push(pointwise::quaternary(op, self.destination(node), args));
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
                code.push(Instruction::Read {
                    dst: self.destination(node),
                    input: input as u16,
                    pixel,
                });
            }
        }
    }

    /// One of `items` at a clamped index: an item of the array of constant
    /// items, or else the last, unless the index is below an earlier one's
    /// successor.
    fn pick(&mut self, node: Node, index: Node, items: &[Node], code: &mut Vec<Instruction>) {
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
            code.push(Instruction::Compare {
                op: CompareOp::Less,
                bank: Bank::Int,
                dst: below,
                a: index,
                b: bound,
            });
            let dst = if at == 0 {
                self.destination(node)
            } else {
                self.fresh(bank, row)
            };
            select(bank, dst, below, item, chosen, code);
            chosen = dst;
        }
        if rest.is_empty() {
            self.values.insert(node, last);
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
    fn constant_item(
        &mut self,
        node: Node,
        index: Slot,
        items: Vec<Value>,
        code: &mut Vec<Instruction>,
    ) {
        let ty = self.graph.ty(node).clone();
        let array = self.constant(Constant {
            value: Value::Array(items.into()),
            ty: Type::array(ty.clone()),
        });
        let default = self.constant(Constant {
            value: ty.default_value(),
            ty: ty.clone(),
        });
        code.push(Instruction::Index {
            bank: Bank::for_type(&ty),
            dst: self.destination(node),
            array,
            index,
            default,
        });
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
    fn choice(&mut self, node: Node, index: Node, arms: &[Node], code: &mut Vec<Instruction>) {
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
            self.values.insert(node, result);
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
                code.push(Instruction::Compare {
                    op: CompareOp::Equal,
                    bank: Bank::Int,
                    dst: equal,
                    a: slot,
                    b: constant,
                });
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

    fn binary(&mut self, node: Node, op: Binary, a: Node, rhs: Node, code: &mut Vec<Instruction>) {
        let graph = self.graph;
        if self.facts.execution.fuse
            && let Some(selected) = self.facts[node].operand
        {
            use super::kernel::Operand;
            let a = self.operand(a);
            let dst = self.destination(node);
            code.push(match selected {
                Operand::Fraction => Instruction::FloatUnary {
                    op: donder_runtime_types::bytecode::FloatUnary::Fract,
                    dst,
                    a,
                },
                Operand::Field { op, index } => {
                    let (table, start) = self.tables[&rhs];
                    Instruction::FloatTable {
                        op,
                        dst,
                        a,
                        table,
                        start,
                        index: self.operand(index),
                    }
                }
                Operand::Entry { op, table, index } => Instruction::FloatTable {
                    op,
                    dst,
                    a,
                    table: self.operand(table),
                    index: self.operand(index),
                    start: self.constant(Constant {
                        value: Value::Int(0),
                        ty: Type::Int,
                    }),
                },
            });
            return;
        }
        let args = [a, rhs].map(|n| self.operand(n));
        let banks = [a, rhs].map(|n| self.bank(n));
        let instruction = pointwise::binary(
            op,
            banks,
            graph.ty(node),
            self.destination(node),
            args,
            |c| self.constant(c),
        );
        code.push(instruction);
    }

    /// Write `value` into `result`, unless it was computed there.
    fn assign(&mut self, result: Slot, value: Node, code: &mut Vec<Instruction>) {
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
            self.targets.insert(value, result);
        }
    }

    fn length(&mut self, code: &[Instruction]) -> u16 {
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

    fn finish(
        mut self,
        query: Vec<Instruction>,
        target: Vec<Instruction>,
        body: Vec<Instruction>,
        mut result: Slot,
    ) -> Result<Allocated, LowerError> {
        let mut code = core::mem::take(&mut self.head);
        code.extend(query);
        let query_end = words(&code);
        code.extend(target);
        let target_end = words(&code);
        code.extend(body);
        if let Some(error) = self.error {
            return Err(error);
        }
        let (Ok(query_end), Ok(target_end), Ok(words)) = (
            u16::try_from(query_end),
            u16::try_from(target_end),
            u16::try_from(words(&code)),
        ) else {
            return Err(LowerError::Code);
        };
        let params = self.param_types();
        let (scalars, rows) = slots::allocate(
            &mut code,
            &mut result,
            [usize::from(query_end), usize::from(target_end)],
            self.next,
        );
        if !fits(scalars, Slot::SCALARS) || !fits(rows, Slot::ROWS) {
            return Err(LowerError::Slots);
        }
        if rows.row_bytes() > MAX_ROW_BYTES {
            return Err(LowerError::Rows(rows.row_bytes()));
        }
        if self.deepest > MAX_DEPTH {
            return Err(LowerError::Depth(self.deepest));
        }
        Ok(Allocated {
            repetitions: self.repetitions,
            params,
            code,
            words,
            query_end,
            target_end,
            result,
            scalars,
            rows,
            depth: self.deepest,
            resources: self.resources,
            enums: self.enums,
            scans: self.scan_count,
        })
    }
}

/// Both views must fit the operand's address field.
fn fits(layout: Scratch, limit: u16) -> bool {
    [layout.words, layout.flags]
        .iter()
        .all(|&count| count <= limit)
}

/// `dst = src` of `bank`.
fn copy(bank: Bank, dst: Slot, src: Slot, code: &mut Vec<Instruction>) {
    code.push(Instruction::Move { bank, dst, src });
}

/// A choice of `bank`.
fn select(
    bank: Bank,
    dst: Slot,
    condition: Slot,
    yes: Slot,
    no: Slot,
    code: &mut Vec<Instruction>,
) {
    code.push(Instruction::Select {
        bank,
        dst,
        condition,
        yes,
        no,
    });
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
