//! Strip bytecode. The query and target stages become scalar blocks and the
//! pixel region tree becomes the body: a branch is a `Branch` with its arms
//! inline, a switch a `Switch` with its cases and arms inline, a reduction a
//! `Reduce` with its parts inline. A value that varies
//! by pixel or signal is a row; every other value is a scalar. A color is
//! three float slots, and color arithmetic is float arithmetic on them.
use super::fields::{Binding, Field};
use super::kernel::Kernel;
use super::plan::{Axis, Plan, RegionId, Stage, is_leaf};
use super::{LowerError, slots};
use donder_language::ir::{
    self, Binary, Constant, Context, Graph, Node, Op, Ternary, Unary, distinct,
};
use donder_runtime_types::bytecode::{
    Bank, Banks, BytecodeProgram, ColorComponent, Colors, CompareOp, ContextRead, CurveOp,
    FloatBinary, FloatUnary, GlyphOp, ImageOp, Input, Instruction, IntBinary, IntUnary, MAX_DEPTH,
    MAX_ROW_BYTES, MarkOp, Reducer, SignalPixel, Slot, param_bank,
};
use donder_runtime_types::{Color, Identifier, InstructionWord, Type, Value};
use std::collections::HashMap;

/// Slot allocation and limit checks finish before a candidate becomes
/// executable. Diagnostics, fusion probes and losing plans stop here.
pub(super) struct Allocated {
    code: Vec<Instruction>,
    words: u16,
    params: Vec<Type>,
    query_end: u16,
    target_end: u16,
    result: Slot,
    scalars: Banks,
    rows: Banks,
    depth: u16,
    resources: Vec<Value>,
    enums: Vec<Identifier>,
    scans: u16,
}

impl Allocated {
    pub(super) fn encode(self) -> BytecodeProgram {
        let mut code = Vec::with_capacity(usize::from(self.words));
        for instruction in &self.code {
            InstructionWord::encode(instruction, &mut code);
        }
        debug_assert_eq!(code.len(), usize::from(self.words));
        BytecodeProgram {
            params: self.params.into(),
            code: code.into(),
            query_end: self.query_end,
            target_end: self.target_end,
            result: self.result,
            scalars: self.scalars,
            rows: self.rows,
            depth: self.depth,
            resources: self.resources.into(),
            enums: self.enums.into(),
            scans: self.scans,
        }
    }
}

pub(super) fn emit(graph: &Graph, root: Node, plan: &Plan) -> Result<Allocated, LowerError> {
    let scalar = compile(graph, root, plan, false)?;
    if plan.fields.iter().any(|f| f.batch) {
        // Grouped fields may also eliminate repeated instructions.
        // Compare allocated peaks, including sharing with the pixel body.
        match compile(graph, root, plan, true) {
            Ok(rows) if footprint(&rows) <= footprint(&scalar) => {
                return Ok(rows);
            }
            Ok(_) | Err(LowerError::Rows(_) | LowerError::Slots | LowerError::Code) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(scalar)
}

fn footprint(p: &Allocated) -> usize {
    p.rows.row_bytes() as usize * donder_runtime_types::bytecode::STRIP
        + p.scalars.row_bytes() as usize
        + usize::from(p.words) * size_of::<InstructionWord>()
}

fn compile(graph: &Graph, root: Node, plan: &Plan, batch: bool) -> Result<Allocated, LowerError> {
    let mut emitter = Emitter::new(graph, plan);
    emitter.batch = batch;
    let nodes = &plan.nodes;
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
            if plan[node].stage == stage && !is_leaf(graph, node) {
                emitter.node(node, code);
            }
        }
        // Inferred outputs of one binder are adjacent and share bounds.
        for group in plan.fields.chunk_by(|a, b| a.index == b.index) {
            if !group[0].at(stage) {
                continue;
            }
            if plan.products.values().any(|p| {
                p.second == group[0].owner && group.iter().all(|f| p.aliases.contains_key(&f.value))
            }) {
                continue;
            }
            if batch && group.len() > 1 && group.iter().all(|f| f.batch) {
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
    plan: &'a Plan,
    values: HashMap<Node, Slot>,
    /// Requested destinations: a branch arm's value written in place.
    targets: HashMap<Node, Slot>,
    axis: Axis,
    batch: bool,
    /// Constants and resource leaves, loaded once before the query stage.
    head: Vec<Instruction>,
    constants: HashMap<Constant, Slot>,
    leaves: HashMap<Node, Slot>,
    /// Virtual slots allocated so far, by storage bank and kind.
    next: HashMap<(Bank, bool), u16>,
    resources: Vec<Value>,
    enums: Vec<Identifier>,
    /// Each table output's table row and its index's start.
    tables: HashMap<Node, (Slot, Slot)>,
    /// Frame caches so far, one per scan.
    scan_count: u16,
    /// Selections open at the current point, and the most at any point.
    depth: u16,
    deepest: u16,
    error: Option<LowerError>,
}

impl<'a> Emitter<'a> {
    fn new(graph: &'a Graph, plan: &'a Plan) -> Self {
        Self {
            graph,
            plan,
            values: HashMap::new(),
            targets: HashMap::new(),
            axis: Axis::Pixel,
            batch: false,
            head: Vec::new(),
            constants: HashMap::new(),
            leaves: HashMap::new(),
            next: HashMap::new(),
            resources: Vec::new(),
            enums: Vec::new(),
            tables: HashMap::new(),
            scan_count: 0,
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
        let next = self.next.entry((bank.storage(), row)).or_insert(0);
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
        for &node in &self.plan.regions[region].nodes {
            self.node(node, code);
        }
    }

    fn node(&mut self, node: Node, code: &mut Vec<Instruction>) {
        let graph = self.graph;
        // A filled table's output is read from it.
        if self.plan[node].lookup && self.tables.contains_key(&node) {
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
        match self.plan[node].kernel {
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
            Op::Unary(op, a) => self.unary(node, op, a, code),
            Op::Binary(op, a, b) => self.binary(node, op, a, b, code),
            Op::Ternary(op, a, b, c) => self.ternary(node, op, a, b, c, code),
            Op::Quaternary(ir::Quaternary::ImageColor, image, frame, x, y) => {
                let (image, frame) = (self.operand(image), self.operand(frame));
                let (x, y) = (self.operand(x), self.operand(y));
                code.push(Instruction::Image {
                    op: ImageOp::Color,
                    dst: self.destination(node),
                    image,
                    frame,
                    x,
                    y,
                });
            }
            Op::Quaternary(ir::Quaternary::GlyphCoverage, font, character, x, y) => {
                let (font, character) = (self.operand(font), self.operand(character));
                let (x, y) = (self.operand(x), self.operand(y));
                code.push(Instruction::Glyph {
                    op: GlyphOp::Coverage,
                    dst: self.destination(node),
                    font,
                    code: character,
                    x,
                    y,
                });
            }
            Op::Select(condition, yes, no) => {
                if !self.plan[node].children.is_empty() {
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
                if !self.plan[node].children.is_empty() {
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

    /// A multi-way branch: one case for each program index from the least
    /// option's to the greatest names the arm that runs. Arms are laid out
    /// in the order of their first case.
    fn switch(&mut self, node: Node, index: Node, arms: &[Node], code: &mut Vec<Instruction>) {
        let options = self.option_indices(index);
        let shared = distinct(arms);
        let arm_of = |arm: Node| {
            shared
                .iter()
                .position(|&other| other == arm)
                .unwrap_or_else(|| unreachable!("every arm is distinct once"))
        };
        let Some((base, least)) = options
            .iter()
            .copied()
            .zip(arms)
            .min_by_key(|(option, _)| *option)
        else {
            unreachable!("a switch has arms")
        };
        let last = options.iter().copied().max().unwrap_or(base);
        // Each case's arm; an index no option has takes the least option's.
        let mut case_arms = vec![arm_of(*least); usize::from(last - base) + 1];
        for (&arm, &option) in arms.iter().zip(&options) {
            case_arms[usize::from(option - base)] = arm_of(arm);
        }
        let mut order: Vec<usize> = Vec::new();
        for &arm in &case_arms {
            if !order.contains(&arm) {
                order.push(arm);
            }
        }
        let children = self.plan[node].children.clone();
        let slot = self.operand(index);
        let result = self.destination(node);
        for (&arm, &region) in shared.iter().zip(&children) {
            self.target(arm, result, region);
        }
        let opened = u16::from(!slot.is_scalar());
        self.open(opened);
        let mut bodies = vec![Vec::new(); shared.len()];
        for &arm in &order {
            let mut body = Vec::new();
            self.region(children[arm], &mut body);
            self.assign(result, shared[arm], &mut body);
            bodies[arm] = body;
        }
        self.depth -= opened;
        let mut placed = vec![(0, 0); shared.len()];
        let mut at = 0;
        for &arm in &order {
            let len = self.length(&bodies[arm]);
            placed[arm] = (self.length_of(at), len);
            at += u32::from(len);
        }
        // The switch counts its cases in a byte.
        let cases = u8::try_from(case_arms.len()).unwrap_or_else(|_| {
            self.fail(LowerError::Code);
            0
        });
        let len = self.length_of(case_arms.len() as u32 + at);
        code.push(Instruction::Switch {
            index: slot,
            base,
            cases,
            len,
        });
        for &arm in &case_arms {
            let (start, len) = placed[arm];
            code.push(Instruction::Case { start, len });
        }
        for &arm in &order {
            code.append(&mut bodies[arm]);
        }
    }

    fn unary(&mut self, node: Node, op: Unary, a: Node, code: &mut Vec<Instruction>) {
        let color = self.graph.ty(a) == &Type::Color;
        let marks = self.graph.ty(a) == &Type::Marks;
        let int = self.graph.ty(a) == &Type::Int;
        let a = self.operand(a);
        // A channel is the color's own slot.
        let channel = match op {
            Unary::Red => Some(0),
            Unary::Green => Some(1),
            Unary::Blue => Some(2),
            _ => None,
        };
        if let Some(channel) = channel {
            debug_assert!(color, "channels are of colors");
            self.values.insert(node, a.channel(channel));
            return;
        }
        let float = |op| Some(op);
        let float_op = match op {
            Unary::Negate if !int => float(FloatUnary::Negate),
            Unary::Sin => float(FloatUnary::Sin),
            Unary::Cos => float(FloatUnary::Cos),
            Unary::Tan => float(FloatUnary::Tan),
            Unary::Exp => float(FloatUnary::Exp),
            Unary::Log => float(FloatUnary::Log),
            Unary::Abs if !int => float(FloatUnary::Abs),
            Unary::Floor => float(FloatUnary::Floor),
            Unary::Ceil => float(FloatUnary::Ceil),
            Unary::Round => float(FloatUnary::Round),
            Unary::Sqrt => float(FloatUnary::Sqrt),
            Unary::Smoothstep => float(FloatUnary::Smoothstep),
            Unary::Rand => float(FloatUnary::Rand),
            _ => None,
        };
        if let Some(op) = float_op {
            let dst = self.destination(node);
            code.push(Instruction::FloatUnary { op, dst, a });
            return;
        }
        if op == Unary::Invert {
            let one = self.float_constant(1.0);
            let dst = self.destination(node);
            code.push(Instruction::FloatBinary {
                op: FloatBinary::Subtract,
                colors: Colors::NONE.with(1),
                dst,
                a: one,
                b: a,
            });
            return;
        }
        if op == Unary::Not {
            let no = self.constant(Constant {
                value: Value::Bool(false),
                ty: Type::Bool,
            });
            let dst = self.destination(node);
            code.push(Instruction::Compare {
                op: CompareOp::Equal,
                bank: Bank::Bool,
                dst,
                a,
                b: no,
            });
            return;
        }
        let dst = self.destination(node);
        code.push(match op {
            Unary::Negate => Instruction::IntUnary {
                op: IntUnary::Negate,
                dst,
                a,
            },
            Unary::Abs => Instruction::IntUnary {
                op: IntUnary::Abs,
                dst,
                a,
            },
            Unary::IntToFloat => Instruction::IntToFloat { dst, a },
            Unary::FloatToInt => Instruction::FloatToInt { dst, a },
            Unary::Hue | Unary::Saturation | Unary::Intensity => Instruction::ColorComponent {
                op: match op {
                    Unary::Hue => ColorComponent::Hue,
                    Unary::Saturation => ColorComponent::Saturation,
                    _ => ColorComponent::Intensity,
                },
                dst,
                color: a,
            },
            Unary::Len => Instruction::Length {
                marks,
                dst,
                resource: a,
            },
            Unary::ImageWidth | Unary::ImageHeight | Unary::ImageRate | Unary::ImageFrames => {
                Instruction::Image {
                    op: match op {
                        Unary::ImageWidth => ImageOp::Width,
                        Unary::ImageHeight => ImageOp::Height,
                        Unary::ImageRate => ImageOp::Rate,
                        _ => ImageOp::Frames,
                    },
                    dst,
                    image: a,
                    frame: Slot::NONE,
                    x: Slot::NONE,
                    y: Slot::NONE,
                }
            }
            Unary::Live => Instruction::Context {
                dst,
                read: ContextRead::Live,
                word: a,
            },
            Unary::StripLow | Unary::StripHigh => Instruction::Extent {
                high: op == Unary::StripHigh,
                bank: if int { Bank::Int } else { Bank::Float },
                dst,
                src: a,
            },
            Unary::FontHeight => Instruction::Glyph {
                op: GlyphOp::Height,
                dst,
                font: a,
                code: Slot::NONE,
                x: Slot::NONE,
                y: Slot::NONE,
            },
            _ => unreachable!("other unaries are handled above"),
        });
    }

    fn binary(&mut self, node: Node, op: Binary, a: Node, b: Node, code: &mut Vec<Instruction>) {
        use Binary::*;
        let graph = self.graph;
        let left = Bank::for_type(graph.ty(a));
        let right = Bank::for_type(graph.ty(b));
        let (a, b) = (self.operand(a), self.operand(b));
        if matches!(op, Equal | NotEqual) && left == Bank::Color {
            self.color_equal(node, op == NotEqual, a, b, code);
            return;
        }
        let dst = self.destination(node);
        let float = |op| Instruction::FloatBinary {
            op,
            colors: Colors::NONE,
            dst,
            a,
            b,
        };
        let int = |op| Instruction::IntBinary { op, dst, a, b };
        let compare = |op, bank| Instruction::Compare {
            op,
            bank,
            dst,
            a,
            b,
        };
        let curve = |op| Instruction::Curve {
            op,
            dst,
            curve: a,
            value: b,
            before: Slot::NONE,
        };
        let mark = |op| Instruction::Mark {
            op,
            dst,
            marks: a,
            operand: b,
        };
        // Color arithmetic: a color, and a color or a float.
        let color = |op, b_is_color: bool| Instruction::FloatBinary {
            op,
            colors: if b_is_color {
                Colors::NONE.with(0).with(1)
            } else {
                Colors::NONE.with(0)
            },
            dst,
            a,
            b,
        };
        let instruction = match op {
            Add | Subtract | Multiply | Divide | Remainder | Min | Max if left == Bank::Int => {
                int(match op {
                    Add => IntBinary::Add,
                    Subtract => IntBinary::Subtract,
                    Multiply => IntBinary::Multiply,
                    Divide => IntBinary::FloorDivide,
                    Remainder => IntBinary::Remainder,
                    Min => IntBinary::Min,
                    _ => IntBinary::Max,
                })
            }
            Add | Subtract | Multiply | Divide | Min | Max if left == Bank::Color => color(
                match op {
                    Add => FloatBinary::Add,
                    Subtract => FloatBinary::Subtract,
                    Multiply => FloatBinary::Multiply,
                    Divide => FloatBinary::Divide,
                    Min => FloatBinary::Min,
                    _ => FloatBinary::Max,
                },
                right == Bank::Color,
            ),
            Add => float(FloatBinary::Add),
            Subtract => float(FloatBinary::Subtract),
            Multiply => float(FloatBinary::Multiply),
            Divide => float(FloatBinary::Divide),
            Remainder => float(FloatBinary::Remainder),
            Min => float(FloatBinary::Min),
            Max => float(FloatBinary::Max),
            ValueOr => float(FloatBinary::ValueOr),
            Atan2 => float(FloatBinary::Atan2),
            Less => compare(CompareOp::Less, left),
            LessEqual => compare(CompareOp::LessEqual, left),
            Greater => compare(CompareOp::Greater, left),
            GreaterEqual => compare(CompareOp::GreaterEqual, left),
            Equal => compare(CompareOp::Equal, left),
            NotEqual => compare(CompareOp::NotEqual, left),
            CurveSample => curve(CurveOp::Sample),
            CurveIntegral => curve(CurveOp::Integral),
            GradientSample => Instruction::Gradient {
                dst,
                gradient: a,
                position: b,
                scale: Slot::NONE,
            },
            Index => {
                let ty = graph.ty(node).clone();
                let bank = Bank::for_type(&ty);
                let default = self.constant(Constant {
                    value: ty.default_value(),
                    ty,
                });
                Instruction::Index {
                    bank,
                    dst,
                    array: a,
                    index: b,
                    default,
                }
            }
            Entry => {
                let start = self.constant(Constant {
                    value: Value::Int(0),
                    ty: Type::Int,
                });
                Instruction::Lookup {
                    bank: Bank::for_type(graph.ty(node)),
                    dst,
                    table: a,
                    index: b,
                    start,
                }
            }
            GlyphAdvance => Instruction::Glyph {
                op: GlyphOp::Advance,
                dst,
                font: a,
                code: b,
                x: Slot::NONE,
                y: Slot::NONE,
            },
            MarkAt => mark(MarkOp::At),
            MarkDuration => mark(MarkOp::Duration),
            MarkLastIndex => mark(MarkOp::LastIndex),
            Power => float(FloatBinary::Power),
        };
        code.push(instruction);
    }

    /// Bool: whether two colors are equal in every channel, or with `negate`
    /// differ in one.
    fn color_equal(
        &mut self,
        node: Node,
        negate: bool,
        a: Slot,
        b: Slot,
        code: &mut Vec<Instruction>,
    ) {
        let row = self.is_row(node);
        let op = if negate {
            CompareOp::NotEqual
        } else {
            CompareOp::Equal
        };
        // Equal: each channel equal, else false; not equal: any differs.
        let decided = self.constant(Constant {
            value: Value::Bool(negate),
            ty: Type::Bool,
        });
        let mut combined: Option<Slot> = None;
        for channel in 0..3 {
            let compared = self.fresh(Bank::Bool, row);
            code.push(Instruction::Compare {
                op,
                bank: Bank::Float,
                dst: compared,
                a: a.channel(channel),
                b: b.channel(channel),
            });
            combined = Some(match combined {
                None => compared,
                Some(previous) => {
                    let joined = if channel == 2 {
                        self.destination(node)
                    } else {
                        self.fresh(Bank::Bool, row)
                    };
                    let (yes, no) = if negate {
                        (decided, compared)
                    } else {
                        (compared, decided)
                    };
                    code.push(Instruction::Select {
                        bank: Bank::Bool,
                        dst: joined,
                        condition: previous,
                        yes,
                        no,
                    });
                    joined
                }
            });
        }
    }

    fn ternary(
        &mut self,
        node: Node,
        op: Ternary,
        a: Node,
        b: Node,
        c: Node,
        code: &mut Vec<Instruction>,
    ) {
        let (a, b, c) = (self.operand(a), self.operand(b), self.operand(c));
        let dst = self.destination(node);
        match op {
            Ternary::Clamp => code.push(Instruction::Clamp {
                dst,
                value: a,
                min: b,
                max: c,
            }),
            Ternary::Mix => code.push(Instruction::Mix {
                colors: Colors::NONE,
                dst,
                a,
                b,
                amount: c,
            }),
            Ternary::Rgb => {
                for (channel, src) in [a, b, c].into_iter().enumerate() {
                    code.push(Instruction::Move {
                        bank: Bank::Float,
                        dst: dst.channel(channel as u16),
                        src,
                    });
                }
            }
            Ternary::Hsv => code.push(Instruction::Hsv {
                dst,
                hue: a,
                saturation: b,
                value: c,
            }),
            Ternary::MarkText => code.push(Instruction::MarkText {
                dst,
                marks: a,
                index: b,
                char: c,
            }),
            Ternary::Partition => code.push(Instruction::Partition {
                dst,
                table: a,
                len: b,
                value: c,
            }),
            Ternary::TrackAt => code.push(Instruction::Track {
                dst,
                track: a,
                channel: b,
                time: c,
            }),
            Ternary::CurveFirstCrossing => code.push(Instruction::Curve {
                op: CurveOp::Crossing,
                dst,
                curve: a,
                value: b,
                before: c,
            }),
            Ternary::CurveLastCrossing => code.push(Instruction::Curve {
                op: CurveOp::LastCrossing,
                dst,
                curve: a,
                value: b,
                before: c,
            }),
        }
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
        if self.plan.uses(value) == 1
            && self.plan[value].region == Some(region)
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

    fn branch(&mut self, select: Node, code: &mut Vec<Instruction>) {
        let Op::Select(condition, yes, no) = *self.graph.op(select) else {
            unreachable!("branches are selects")
        };
        let children = self.plan[select].children.clone();
        let (then_region, else_region) = (children[0], children[1]);
        let condition = self.operand(condition);
        let result = self.destination(select);
        self.target(yes, result, then_region);
        self.target(no, result, else_region);
        let opened = u16::from(!condition.is_scalar());
        self.open(opened);
        let mut then_code = Vec::new();
        self.region(then_region, &mut then_code);
        self.assign(result, yes, &mut then_code);
        let mut else_code = Vec::new();
        self.region(else_region, &mut else_code);
        self.assign(result, no, &mut else_code);
        self.depth -= opened;
        let (then_len, else_len) = (self.length(&then_code), self.length(&else_code));
        code.push(Instruction::Branch {
            condition,
            then_len,
            else_len,
        });
        code.append(&mut then_code);
        code.append(&mut else_code);
    }

    fn search(&mut self, node: Node, acc: Slot, code: &mut Vec<Instruction>) {
        let Op::Reduce(id) = *self.graph.op(node) else {
            unreachable!()
        };
        let data = self.graph.loop_(id);
        let search = &self.plan.searches[&node];
        let [x, y] = search.pixels.map(|v| self.operand(v));
        let [dx, dy] = search.radii.map(|v| self.operand(v));
        let indices = self.fresh(Bank::Int, true);
        self.values.insert(data.index, indices);
        let mut producer = Vec::new();
        self.axis = Axis::Index(id);
        for &n in &search.terms {
            self.node(n, &mut producer);
        }
        let [xs, ys] = search.points.map(|v| self.operand(v));
        for n in &search.terms {
            self.values.remove(n);
        }
        self.axis = Axis::Pixel;
        // The continuation runs only for a winning point. Recompute any
        // shared expressions there so no other producer rows escape.
        let index = self.fresh(Bank::Int, false);
        self.values.insert(data.index, index);
        let mut payload = Vec::new();
        self.region(self.plan[node].children[0], &mut payload);
        let value = self.operand(data.body);
        code.push(Instruction::Search {
            bank: self.bank(node),
            acc,
            index,
            start: self.operand(data.start),
            end: self.operand(data.end),
            indices,
            xs,
            ys,
            x,
            y,
            dx,
            dy,
            value,
            producer_len: self.length(&producer),
            payload_len: self.length(&payload),
        });
        code.extend(producer);
        code.extend(payload);
    }

    fn reduce(&mut self, node: Node, code: &mut Vec<Instruction>) {
        let Op::Reduce(id) = *self.graph.op(node) else {
            unreachable!("reductions are reduce nodes")
        };
        let data = self.graph.loop_(id).clone();
        if self.values.contains_key(&node) {
            return;
        } // Second projection of a product.
        if data.reducer.tabulates() {
            let field = self
                .plan
                .fields
                .iter()
                .find(|f| f.owner == node)
                .unwrap_or_else(|| unreachable!("authored tables have fields"));
            self.field(field, &[], code);
            return;
        }
        if matches!(self.graph.op(data.body), Op::Tap { .. }) {
            self.stencil(node, code);
            return;
        }
        if let Some((pixel, count)) = self.plan.interval(node) {
            self.interval_sum(node, pixel, count, code);
            return;
        }
        let children = self.plan[node].children.clone();
        let bank = self.bank(node);
        let acc = self.destination(node);
        let initial = match data.reducer {
            ir::Reducer::First | ir::Reducer::Last => self.operand(
                data.default
                    .unwrap_or_else(|| unreachable!("checked default")),
            ),
            reducer => {
                let ty = self.graph.ty(node).clone();
                let value = ir::reduce_identity(reducer, &ty)
                    .unwrap_or_else(|| unreachable!("checked reduction type"));
                self.constant(Constant { value, ty })
            }
        };
        copy(bank, acc, initial, code);
        if self.plan.searches.contains_key(&node) {
            self.search(node, acc, code);
            return;
        }
        let (start, end) = (self.operand(data.start), self.operand(data.end));
        let index = self.fresh(Bank::Int, self.is_row(data.index));
        self.values.insert(data.index, index);
        let opened = u16::from(!acc.is_scalar());
        self.open(opened);
        let mut loop_code = Vec::new();
        let filter = if let Some(guard) = self.plan[node].guard.as_ref() {
            let mut region = children[0];
            for (&(condition, holds), &next) in guard.conditions.iter().zip(&children[2..]) {
                let mut prefix = Vec::new();
                self.region(region, &mut prefix);
                let condition = self.operand(condition);
                debug_assert!(condition.is_scalar() && index.is_scalar());
                loop_code.push(Instruction::Guard {
                    condition,
                    holds,
                    len: self.length(&prefix),
                });
                loop_code.append(&mut prefix);
                region = next;
            }
            self.region(region, &mut loop_code);
            self.operand(guard.rest)
        } else {
            self.region(children[0], &mut loop_code);
            data.filter.map_or(Slot::NONE, |n| self.operand(n))
        };
        let mut contribute = Vec::new();
        if data.filter.is_some() {
            self.region(children[1], &mut contribute);
        }
        let value = self.operand(data.body);
        if self.plan.pack
            && !filter.is_none()
            && !filter.is_scalar()
            && let Some(pack) = super::cost::pack(&contribute, bank, value)
        {
            contribute.insert(0, pack);
        }
        if let Some(product) = self.plan.products.get(&node) {
            let second = product.second;
            let Op::Reduce(other) = *self.graph.op(second) else {
                unreachable!()
            };
            let right = self.graph.loop_(other);
            let sum = self.destination(second);
            copy(Bank::Float, sum, initial, code);
            self.values.insert(right.index, index);
            for &n in &self.plan.regions[self.plan[second].children[0]].nodes {
                if let Some(a) = product.aliases.get(&n) {
                    self.values.insert(n, self.values[a]);
                } else {
                    self.node(n, &mut loop_code);
                }
            }
            let term = self.operand(right.body);
            loop_code.push(Instruction::FloatBinary {
                op: FloatBinary::Add,
                colors: Colors::NONE,
                dst: sum,
                a: sum,
                b: term,
            });
        }
        if let Kernel::Extremum { projection } = self.plan[node].kernel {
            // The VM combines the score after the loop body, so compare
            // against the previous score here. The winner is live across
            // iterations just like any other input defined before the loop.
            let pick = self.fresh(Bank::Int, !acc.is_scalar());
            self.values.insert(projection, pick);
            copy(Bank::Int, pick, start, code);
            let improves = self.fresh(Bank::Bool, !acc.is_scalar());
            let op = if data.reducer == ir::Reducer::Min {
                CompareOp::Less
            } else {
                CompareOp::Greater
            };
            loop_code.push(Instruction::Compare {
                op,
                bank,
                dst: improves,
                a: value,
                b: acc,
            });
            select(Bank::Int, pick, improves, index, pick, &mut loop_code);
        }
        self.depth -= opened;
        let (loop_len, contribute_len) = (self.length(&loop_code), self.length(&contribute));
        code.push(Instruction::Reduce {
            reducer: match data.reducer {
                ir::Reducer::Max => Reducer::Max,
                ir::Reducer::Min => Reducer::Min,
                ir::Reducer::Sum => Reducer::Sum,
                ir::Reducer::Any => Reducer::Any,
                ir::Reducer::All => Reducer::All,
                ir::Reducer::First => Reducer::First,
                ir::Reducer::Last => Reducer::Last,
                ir::Reducer::Table | ir::Reducer::RunningSum => {
                    unreachable!("tables are tabulated")
                }
            },
            bank,
            acc,
            index,
            start,
            end,
            filter,
            value,
            loop_len,
            contribute_len,
        });
        code.append(&mut loop_code);
        code.append(&mut contribute);
    }

    /// A sum over the offsets whose neighbor is in the target, as the
    /// difference of the prefix sums at the ends of the pixel's range of them:
    /// `max(start, -pixel)` to `min(end, count - pixel)`, empty past its start.
    fn interval_sum(&mut self, node: Node, pixel: Node, count: Node, code: &mut Vec<Instruction>) {
        let Op::Reduce(id) = *self.graph.op(node) else {
            unreachable!("interval sums are reductions")
        };
        let data = self.graph.loop_(id).clone();
        let (start, end) = (self.operand(data.start), self.operand(data.end));
        let (pixel, count) = (self.operand(pixel), self.operand(count));
        let (table, _) = self.tables[&data.body];
        let row = self.is_row(node);
        let mut int = |emitter: &mut Self, op, a, b| {
            let dst = emitter.fresh(Bank::Int, row);
            code.push(Instruction::IntBinary { op, dst, a, b });
            dst
        };
        let zero = self.constant(Constant {
            value: Value::Int(0),
            ty: Type::Int,
        });
        let below = int(self, IntBinary::Subtract, zero, pixel);
        let first = int(self, IntBinary::Max, start, below);
        let room = int(self, IntBinary::Subtract, count, pixel);
        let past = int(self, IntBinary::Min, end, room);
        let past = int(self, IntBinary::Max, past, first);
        let bank = self.bank(node);
        let mut lookup = |emitter: &mut Self, index| {
            let dst = emitter.fresh(bank, row);
            code.push(Instruction::Lookup {
                bank,
                dst,
                table,
                index,
                start,
            });
            dst
        };
        let (upper, lower) = (lookup(self, past), lookup(self, first));
        let dst = self.destination(node);
        code.push(match bank {
            Bank::Int => Instruction::IntBinary {
                op: IntBinary::Subtract,
                dst,
                a: upper,
                b: lower,
            },
            _ => Instruction::FloatBinary {
                op: FloatBinary::Subtract,
                colors: Colors::NONE,
                dst,
                a: upper,
                b: lower,
            },
        });
    }

    /// A neighborhood reduction: its header, the weight block sampling the
    /// input and computing the neighbor weight, and the offset block.
    fn stencil(&mut self, node: Node, code: &mut Vec<Instruction>) {
        let graph = self.graph;
        let Op::Reduce(id) = *graph.op(node) else {
            unreachable!("stencils are reduce nodes")
        };
        let data = graph.loop_(id).clone();
        let Op::Tap {
            input,
            edges,
            weight,
            scale,
            pixel,
            ..
        } = *graph.op(data.body)
        else {
            unreachable!("a stencil's body is its tap")
        };
        let children = self.plan[node].children.clone();
        let acc = self.destination(node);
        let black = self.constant(Constant {
            value: Value::Color(Color::BLACK),
            ty: Type::Color,
        });
        copy(Bank::Color, acc, black, code);
        let (start, end) = (self.operand(data.start), self.operand(data.end));
        let one = self.float_constant(1.0);
        let pixel = pixel.map_or(one, |pixel| self.operand(pixel));
        let index = self.fresh(Bank::Int, false);
        self.values.insert(data.index, index);
        let (mut weights, weight) = self.weight_block(input, weight, one);
        // A tabulated scale is read by offset from its table.
        let table =
            scale.and_then(|scale| self.tables.get(&scale).map(|&(table, _)| (scale, table)));
        let skip = table
            .filter(|&(scale, _)| self.plan.uses(scale) == 1)
            .map(|(scale, _)| scale);
        let mut taps = Vec::new();
        self.lookups(node, index, skip, &mut taps);
        self.region(children[0], &mut taps);
        let scale = match table {
            Some((_, table)) => table,
            None => scale.map_or(one, |scale| self.operand(scale)),
        };
        let (weight_len, tap_len) = (self.length(&weights), self.length(&taps));
        code.push(Instruction::Stencil {
            reducer: match data.reducer {
                ir::Reducer::Max => Reducer::Max,
                _ => Reducer::Sum,
            },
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
        });
        code.append(&mut weights);
        code.append(&mut taps);
    }

    /// A weight block: a sample of `input` at the current pixel, then the
    /// code computing `weight` (or `one`) from it.
    fn weight_block(
        &mut self,
        input: u32,
        weight: Option<Node>,
        one: Slot,
    ) -> (Vec<Instruction>, Slot) {
        let sample = self.fresh(Bank::Color, true);
        let mut weights = vec![Instruction::Read {
            dst: sample,
            input: input as u16,
            pixel: SignalPixel::Current,
        }];
        let Some(weight) = weight else {
            return (weights, one);
        };
        // The weight block runs over other pixels than the strip's, so its values
        // are this block's alone.
        let cone = self.plan.cone(weight, Stage::Neighbor);
        for &node in &cone {
            if matches!(self.graph.op(node), Op::Neighbor) {
                self.values.insert(node, sample);
            } else {
                self.node(node, &mut weights);
            }
        }
        let slot = self.operand(weight);
        for node in cone {
            self.values.remove(&node);
        }
        (weights, slot)
    }

    /// A scan: its instruction, then its weight block.
    fn scan(&mut self, node: Node, code: &mut Vec<Instruction>) {
        let Op::Scan {
            direction,
            input,
            decay,
            weight,
        } = *self.graph.op(node)
        else {
            unreachable!("scans are scan nodes")
        };
        let one = self.float_constant(1.0);
        let decay = self.operand(decay);
        let (mut weights, weight) = self.weight_block(input, weight, one);
        // The instruction names its frame cache in one byte.
        let cache = u8::try_from(self.scan_count).unwrap_or_else(|_| {
            self.fail(LowerError::Scans);
            0
        });
        self.scan_count += 1;
        let weight_len = self.length(&weights);
        let dst = self.destination(node);
        code.push(Instruction::Scan {
            direction,
            dst,
            decay,
            weight,
            cache,
            weight_len,
        });
        code.append(&mut weights);
    }

    /// Abstract the producer over its index, either one element at a time
    /// or as a single row whose last instruction writes the table directly.
    fn field(&mut self, field: &Field, others: &[Field], code: &mut Vec<Instruction>) {
        let data = self.graph.loop_(field.index);
        let start = self.operand(data.start);
        let end = match field.end {
            Some(i) => self.constant(Constant {
                value: Value::Int(i),
                ty: Type::Int,
            }),
            None => self.operand(data.end),
        };
        let batch = self.batch && field.batch;
        if batch {
            self.axis = Axis::Index(field.index);
        }
        let index = self.fresh(Bank::Int, batch);
        self.values.insert(data.index, index);
        let mut body = Vec::new();
        let mut union = Vec::new();
        let terms = if others.is_empty() {
            &field.terms
        } else {
            union.extend_from_slice(&field.terms);
            for output in others {
                union.extend_from_slice(&output.terms);
            }
            union.sort_unstable();
            union.dedup();
            &union
        };
        for &n in terms {
            self.node(n, &mut body);
        }
        // In a batched tabulation every output is already a table row.
        for output in others {
            let row = self.operand(output.value);
            self.tables.insert(output.value, (row, start));
        }
        let value = self.operand(field.value);
        self.axis = Axis::Pixel;
        for n in terms.iter().chain([&data.index]) {
            self.values.remove(n);
        }
        let bank = self.bank(field.value);
        let dst = if batch { value } else { self.fresh(bank, true) };
        let len = u8::try_from(words(&body)).unwrap_or_else(|_| {
            self.fail(LowerError::Code);
            0
        });
        code.push(Instruction::Tabulate {
            bank,
            prefix: field.prefix,
            dst,
            index,
            start,
            end,
            value,
            len,
        });
        code.append(&mut body);
        match field.binding {
            Binding::Value => {
                self.values.insert(field.owner, dst);
            }
            _ => {
                self.tables.insert(field.value, (dst, start));
            }
        }
    }

    /// Read `reduction`'s table outputs at `index`, but `skip`.
    fn lookups(
        &mut self,
        reduction: Node,
        index: Slot,
        skip: Option<Node>,
        code: &mut Vec<Instruction>,
    ) {
        for field in self.plan.fields.iter().filter(|f| f.owner == reduction) {
            let output = field.value;
            if Some(output) == skip {
                continue;
            }
            let (table, start) = self.tables[&output];
            let bank = self.bank(output);
            let dst = self.fresh(bank, !index.is_scalar());
            code.push(Instruction::Lookup {
                bank,
                dst,
                table,
                index,
                start,
            });
            self.values.insert(output, dst);
        }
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

/// Whether every bank's count is below `limit`.
fn fits(banks: Banks, limit: u16) -> bool {
    [banks.floats, banks.ints, banks.bools, banks.resources]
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

fn pixel_input(context: Context) -> Option<Input> {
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
