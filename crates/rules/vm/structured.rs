//! Directed instruction rules for scheduled binders and control flow.
//! The facts has chosen a realization, masks and regions. Each rule writes
//! virtual instructions in execution order. Slot assignment happens later.
use super::super::facts::Fold;
use super::super::fields::{Binding, Field};
use super::{
    Axis, Bank, Color, Colors, CompareOp, Constant, Emitter, FloatBinary, Instruction, IntBinary,
    Kernel, LowerError, Node, Op, Reducer, SignalPixel, Slot, Stage, Type, Value, copy, distinct,
    ir, select, words,
};

impl Emitter<'_> {
    /// A multi-way branch: one case for each program index from the least
    /// option's to the greatest names the arm that runs. Arms are laid out
    /// in the order of their first case.
    pub(super) fn switch(
        &mut self,
        node: Node,
        index: Node,
        arms: &[Node],
        code: &mut Vec<Instruction>,
    ) {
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
        let children = self.facts[node].children.clone();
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

    pub(super) fn branch(&mut self, select: Node, code: &mut Vec<Instruction>) {
        let Op::Select(condition, yes, no) = *self.graph.op(select) else {
            unreachable!("branches are selects")
        };
        let children = self.facts[select].children.clone();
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
        let search = &self.facts.searches[&node];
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
        self.region(self.facts[node].children[0], &mut payload);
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

    pub(super) fn reduce(&mut self, node: Node, code: &mut Vec<Instruction>) {
        let Op::Reduce(id) = *self.graph.op(node) else {
            unreachable!("reductions are reduce nodes")
        };
        let data = self.graph.loop_(id).clone();
        if self.values.contains_key(&node) {
            return;
        } // Second projection of a product.
        let (combine, default) = match self.facts[node]
            .fold
            .unwrap_or_else(|| unreachable!("scheduled fold"))
        {
            Fold::Table(field) => return self.field(&self.facts.fields[field], &[], code),
            Fold::Stencil => return self.stencil(node, code),
            Fold::Interval { pixel, count } => return self.interval_sum(node, pixel, count, code),
            Fold::Search => (None, data.default),
            Fold::Ordered { combine, default } => (Some(combine), default),
        };
        let children = self.facts[node].children.clone();
        let bank = self.bank(node);
        let acc = self.destination(node);
        let initial = match default {
            Some(default) => self.operand(default),
            None => {
                let ty = self.graph.ty(node).clone();
                let value = super::super::seed::reduction_seed(data.reducer, &ty);
                self.constant(Constant { value, ty })
            }
        };
        let filter = self.facts[node]
            .guard
            .as_ref()
            .map(|g| g.rest)
            .or(data.filter);
        self.repetitions
            .push(crate::work::LoopCost::of(self.graph, &data, None, filter));
        copy(bank, acc, initial, code);
        let Some(combine) = combine else {
            return self.search(node, acc, code);
        };
        let (start, end) = (self.operand(data.start), self.operand(data.end));
        let index = self.fresh(Bank::Int, self.is_row(data.index));
        self.values.insert(data.index, index);
        let opened = u16::from(!acc.is_scalar());
        self.open(opened);
        let mut loop_code = Vec::new();
        let filter = if let Some(guard) = self.facts[node].guard.as_ref() {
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
        if let Some(product) = self.facts.products.get(&node) {
            let second = product.second;
            let Op::Reduce(other) = *self.graph.op(second) else {
                unreachable!()
            };
            let right = self.graph.loop_(other);
            let sum = self.destination(second);
            copy(Bank::Float, sum, initial, code);
            self.values.insert(right.index, index);
            for &n in &self.facts.regions[self.facts[second].children[0]].nodes {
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
        if let Kernel::Extremum { projection } = self.facts[node].kernel {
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
            reducer: combine,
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
        let children = self.facts[node].children.clone();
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
        let (mut weights, weight) = self.neighbor_block(input, weight, one);
        // A tabulated scale is read by offset from its table.
        let table =
            scale.and_then(|scale| self.tables.get(&scale).map(|&(table, _)| (scale, table)));
        let skip = table
            .filter(|&(scale, _)| self.facts.uses(scale) == 1)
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
    fn neighbor_block(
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
        let cone = self.facts.cone(weight, Stage::Neighbor);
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

    /// The contribution is a color block over the bound sample. In
    /// particular, selecting black must not evaluate as a zero weight.
    pub(super) fn scan(&mut self, node: Node, code: &mut Vec<Instruction>) {
        let Op::Scan {
            direction,
            input,
            decay,
            contribution,
        } = *self.graph.op(node)
        else {
            unreachable!("scan rule")
        };
        let decay = self.operand(decay);
        let (mut block, contribution) = self.neighbor_block(input, Some(contribution), Slot::NONE);
        // The instruction names its frame cache in one byte.
        let cache = u8::try_from(self.scan_count).unwrap_or_else(|_| {
            self.fail(LowerError::Scans);
            0
        });
        self.scan_count += 1;
        let body_len = self.length(&block);
        let dst = self.destination(node);
        code.push(Instruction::Scan {
            direction,
            dst,
            decay,
            contribution,
            cache,
            body_len,
        });
        code.append(&mut block);
    }

    /// Abstract the producer over its index, either one element at a time
    /// or as a single row whose last instruction writes the table directly.
    pub(super) fn field(&mut self, field: &Field, others: &[Field], code: &mut Vec<Instruction>) {
        let data = self.graph.loop_(field.index);
        self.repetitions
            .push(crate::work::LoopCost::of(self.graph, data, field.end, None));
        let start = self.operand(data.start);
        let end = match field.end {
            Some(i) => self.constant(Constant {
                value: Value::Int(i),
                ty: Type::Int,
            }),
            None => self.operand(data.end),
        };
        let batch = self.facts.execution.vector && field.batch;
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
        for field in self.facts.fields.iter().filter(|f| f.owner == reduction) {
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
}
