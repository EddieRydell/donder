//! Interpret scheduled binders and control in either algebra.
use super::super::facts::Fold;
use super::super::facts::{Binding, Field};
use super::{
    Algebra, Axis, Bank, Color, Colors, CompareOp, Constant, FloatBinary, Indexing, IntBinary,
    Interpret, Kernel, LowerError, Name, Reducer, SignalPixel, Slot, Type, VReg, Value, copy,
    select,
};
use donder_language::ir;

impl<B: Algebra> Interpret<'_, B> {
    pub(super) fn switch(&mut self, node: VReg, index: VReg, code: &mut B) {
        let Indexing::Branch { base, arms, cases } = &self.facts.indexing[&node] else {
            unreachable!("scheduled multi-way branch")
        };
        let slot = self.operand(index);
        let result = self.destination(node);
        let opened = u16::from(!slot.is_scalar());
        self.open(opened);
        let mut bodies = B::default();
        let mut positions = Vec::with_capacity(arms.len());
        let mut at = 0;
        for &(arm, region) in arms {
            let mut body = B::default();
            self.region(region, &mut body);
            self.assign(result, arm, &mut body);
            let len = self.length(&body);
            positions.push((self.length_of(at), len));
            at += u32::from(len);
            bodies.append(&mut body);
        }
        self.depth -= opened;
        let count = u8::try_from(cases.len()).unwrap_or_else(|_| {
            self.fail(LowerError::Code);
            0
        });
        let len = self.length_of(cases.len() as u32 + at);
        code.switch(slot, *base, count, len);
        for &arm in cases {
            let (start, len) = positions[arm];
            code.case(start, len);
        }
        code.append(&mut bodies);
    }

    pub(super) fn branch(&mut self, select: VReg, code: &mut B) {
        let Some([condition, yes, no]) = self.graph.select(select) else {
            unreachable!("branches are selects")
        };
        let children = self.facts[select].children.clone();
        let (then_region, else_region) = (children[0], children[1]);
        let condition = self.operand(condition);
        let result = self.destination(select);
        let opened = u16::from(!condition.is_scalar());
        self.open(opened);
        let mut then_code = B::default();
        self.region(then_region, &mut then_code);
        self.assign(result, yes, &mut then_code);
        let mut else_code = B::default();
        self.region(else_region, &mut else_code);
        self.assign(result, no, &mut else_code);
        self.depth -= opened;
        let (then_len, else_len) = (self.length(&then_code), self.length(&else_code));
        code.branch(condition, then_len, else_len);
        code.append(&mut then_code);
        code.append(&mut else_code);
    }

    fn search(&mut self, node: VReg, acc: Slot, code: &mut B) {
        let Some(id) = self.graph.fold(node) else {
            unreachable!()
        };
        let data = self.graph.loop_(id);
        let search = &self.facts.searches[&node];
        let [x, y] = search.pixels.map(|v| self.operand(v));
        let [dx, dy] = search.radii.map(|v| self.operand(v));
        let indices = self.fresh(Bank::Int, true);
        self.values[data.index.index()] = indices;
        let mut producer = B::default();
        self.axis = Axis::Index(id);
        for &n in &search.terms {
            self.node(n, &mut producer);
        }
        let [xs, ys] = search.points.map(|v| self.operand(v));
        for n in &search.terms {
            self.values[n.index()] = Slot::NONE;
        }
        self.axis = Axis::Pixel;
        // The continuation runs only for a winning point. Recompute any
        // shared expressions there so no other producer rows escape.
        let index = self.fresh(Bank::Int, false);
        self.values[data.index.index()] = index;
        let mut payload = B::default();
        self.region(self.facts[node].children[0], &mut payload);
        let value = self.operand(data.body);
        code.search(
            self.bank(node),
            acc,
            index,
            self.operand(data.start),
            self.operand(data.end),
            indices,
            xs,
            ys,
            value,
            x,
            y,
            dx,
            dy,
            self.length(&producer),
            self.length(&payload),
        );
        code.append(&mut producer);
        code.append(&mut payload);
    }

    pub(super) fn reduce(&mut self, node: VReg, code: &mut B) {
        let Some(id) = self.graph.fold(node) else {
            unreachable!("reductions are reduce nodes")
        };
        let data = self.graph.loop_(id).clone();
        if !self.values[node.index()].is_none() {
            return;
        } // Second projection of a product.
        let (combine, default) = match self.facts[node]
            .fold
            .unwrap_or_else(|| unreachable!("scheduled fold"))
        {
            Fold::Table(field) => return self.field(&self.facts.fields[field], &[], code),
            Fold::Stencil { direct } => return self.stencil(node, direct, code),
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
        B::bind(&mut self.repetitions, self.graph, &data, None, filter);
        copy(bank, acc, initial, code);
        let Some(combine) = combine else {
            return self.search(node, acc, code);
        };
        let (start, end) = (self.operand(data.start), self.operand(data.end));
        let index = self.fresh(Bank::Int, self.is_row(data.index));
        self.values[data.index.index()] = index;
        let opened = u16::from(!acc.is_scalar());
        self.open(opened);
        let mut loop_code = B::default();
        if let Some(projection) = self.facts.projections.get(&node) {
            let [x, y] = projection.keys;
            let keys = [self.operand(x), self.operand(y)];
            let xs = self.fresh(Bank::Float, true);
            let ys = self.fresh(Bank::Float, true);
            let map = self.fresh(Bank::Int, true);
            let count = self.fresh(Bank::Int, false);
            let zero = self.constant(Constant {
                ty: Type::Int,
                value: Value::Int(0),
            });
            code.distinct(keys[0], keys[1], map, xs, ys, count);
            let mut producer = B::default();
            let map = if let Some([(sx, dx), (sy, dy)]) = projection.shifts {
                let tx = self.fresh(Bank::Float, true);
                let ty = self.fresh(Bank::Float, true);
                self.values[sx.index()] = tx;
                self.values[sy.index()] = ty;
                for &n in &projection.terms {
                    if n != sx && n != sy {
                        self.node(n, &mut producer)
                    }
                }
                let inverse = self.fresh(Bank::Int, true);
                let mapped = self.fresh(Bank::Int, true);
                loop_code.tile(
                    count,
                    index,
                    start,
                    end,
                    xs,
                    ys,
                    self.tables[&dx].0,
                    self.tables[&dy].0,
                    map,
                    inverse,
                    tx,
                    ty,
                    mapped,
                    self.length(&producer),
                );
                mapped
            } else {
                self.values[x.index()] = xs;
                self.values[y.index()] = ys;
                for &n in &projection.terms {
                    self.node(n, &mut producer);
                }
                self.values[x.index()] = keys[0];
                self.values[y.index()] = keys[1];
                loop_code.batch(count, self.length(&producer));
                map
            };
            loop_code.append(&mut producer);
            for &n in &projection.outputs {
                self.gathers.insert(n, (map, zero));
            }
        }
        let mut region = children[0];
        if let Some(guard) = self.facts[node].guard.as_ref() {
            for (&(condition, holds), &next) in guard.conditions.iter().zip(&children[2..]) {
                let mut prefix = B::default();
                self.region(region, &mut prefix);
                let condition = self.operand(condition);
                debug_assert!(condition.is_scalar() && index.is_scalar());
                loop_code.guard(condition, holds, self.length(&prefix));
                loop_code.append(&mut prefix);
                region = next;
            }
        }
        let filter = if let Some(disk) = self.facts.disks.get(&node) {
            let mut inputs = B::default();
            self.region(region, &mut inputs);
            let [x, y] = disk.pixels.map(|v| self.operand(v));
            let bounds = self.fresh(Bank::Float, true);
            code.tile_bounds(bounds, x, y);
            let [cx, cy] = disk.center.map(|v| self.operand(v));
            let cutoff = self.operand(disk.cutoff);
            let enabled = match disk.enabled {
                Some(n) => self.operand(n),
                None => self.constant(Constant {
                    ty: Type::Bool,
                    value: Value::Bool(true),
                }),
            };
            let distance = self.destination(disk.distance);
            loop_code.disk(
                disk.inclusive,
                self.length(&inputs),
                distance,
                bounds,
                x,
                y,
                cx,
                cy,
                cutoff,
                enabled,
            );
            loop_code.append(&mut inputs);
            if let Some((arm, rest)) = disk.trailing {
                self.region(arm, &mut loop_code);
                self.operand(rest)
            } else {
                Slot::NONE
            }
        } else {
            self.region(region, &mut loop_code);
            filter.map_or(Slot::NONE, |n| self.operand(n))
        };
        let mut contribute = B::default();
        if data.filter.is_some() {
            self.region(children[1], &mut contribute);
        }
        let value = self.operand(data.body);
        if let Some(product) = self.facts.products.get(&node) {
            let second = product.second;
            let Some(other) = self.graph.fold(second) else {
                unreachable!()
            };
            let right = self.graph.loop_(other);
            let sum = self.destination(second);
            copy(Bank::Float, sum, initial, code);
            self.values[right.index.index()] = index;
            for &n in &self.facts.regions[self.facts[second].children[0]].nodes {
                if let Some(a) = product.aliases.get(&n) {
                    self.values[n.index()] = self.values[a.index()];
                } else {
                    self.node(n, &mut loop_code);
                }
            }
            let term = self.operand(right.body);
            loop_code.float_binary(FloatBinary::Add, Colors::NONE, sum, sum, term);
        }
        if let Kernel::Extremum { projection } = self.facts[node].kernel {
            // The VM combines the score after the loop body, so compare
            // against the previous score here. The winner is live across
            // iterations just like any other input defined before the loop.
            let pick = self.fresh(Bank::Int, !acc.is_scalar());
            self.values[projection.index()] = pick;
            copy(Bank::Int, pick, start, code);
            let improves = self.fresh(Bank::Bool, !acc.is_scalar());
            let op = if data.reducer == ir::Reducer::Min {
                CompareOp::Less
            } else {
                CompareOp::Greater
            };
            loop_code.compare(op, bank, improves, value, acc);
            select(Bank::Int, pick, improves, index, pick, &mut loop_code);
        }
        self.depth -= opened;
        let (loop_len, contribute_len) = (self.length(&loop_code), self.length(&contribute));
        code.reduce(
            combine,
            bank,
            acc,
            index,
            start,
            end,
            filter,
            value,
            loop_len,
            contribute_len,
        );
        code.append(&mut loop_code);
        code.append(&mut contribute);
    }

    /// A sum over the offsets whose neighbor is in the target, as the
    /// difference of the prefix sums at the ends of the pixel's range of them:
    /// `max(start, -pixel)` to `min(end, count - pixel)`, empty past its start.
    fn interval_sum(&mut self, node: VReg, pixel: VReg, count: VReg, code: &mut B) {
        let Some(id) = self.graph.fold(node) else {
            unreachable!("interval sums are reductions")
        };
        let data = self.graph.loop_(id).clone();
        let (start, end) = (self.operand(data.start), self.operand(data.end));
        let (pixel, count) = (self.operand(pixel), self.operand(count));
        let (table, _) = self.tables[&data.body];
        let row = self.is_row(node);
        let mut int = |emitter: &mut Self, op, a, b| {
            let dst = emitter.fresh(Bank::Int, row);
            code.int_binary(op, dst, a, b);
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
            code.lookup(bank, dst, table, index, start);
            dst
        };
        let (upper, lower) = (lookup(self, past), lookup(self, first));
        let dst = self.destination(node);
        match bank {
            Bank::Int => code.int_binary(IntBinary::Subtract, dst, upper, lower),
            _ => code.float_binary(FloatBinary::Subtract, Colors::NONE, dst, upper, lower),
        };
    }

    /// A neighborhood reduction: its header, the weight block sampling the
    /// input and computing the neighbor weight, and the offset block.
    fn stencil(&mut self, node: VReg, direct: Option<VReg>, code: &mut B) {
        let graph = self.graph;
        let Some(id) = graph.fold(node) else {
            unreachable!("stencils are reduce nodes")
        };
        let data = graph.loop_(id).clone();
        let Some([weight, scale, pixel]) = graph.tap(data.body) else {
            unreachable!("a stencil's body is its tap")
        };
        let input = graph.slot(data.body);
        let edges = graph.tag(data.body).into();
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
        self.values[data.index.index()] = index;
        let (mut weights, weight) = self.neighbor_block(input, weight, one);
        // A tabulated scale is read by offset from its table.
        let table = scale.and_then(|scale| self.tables.get(&scale).map(|&(table, _)| table));
        let mut taps = B::default();
        self.lookups(node, index, direct, &mut taps);
        self.region(children[0], &mut taps);
        let scale = match table {
            Some(table) => table,
            None => scale.map_or(one, |scale| self.operand(scale)),
        };
        let (weight_len, tap_len) = (self.length(&weights), self.length(&taps));
        code.stencil(
            match data.reducer {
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
        );
        code.append(&mut weights);
        code.append(&mut taps);
    }

    /// A weight block: a sample of `input` at the current pixel, then the
    /// code computing `weight` (or `one`) from it.
    fn neighbor_block(&mut self, input: u32, weight: Option<VReg>, one: Slot) -> (B, Slot) {
        let sample = self.fresh(Bank::Color, true);
        let mut weights = B::default();
        weights.signal(sample, input as u16, SignalPixel::Current);
        let Some(weight) = weight else {
            return (weights, one);
        };
        // The weight block runs over other pixels than the strip's, so its values
        // are this block's alone.
        let cone = &self.facts.neighbors[&weight];
        for &node in cone {
            if matches!(self.graph.form(node), Name::Neighbor) {
                self.values[node.index()] = sample;
            } else {
                self.node(node, &mut weights);
            }
        }
        let slot = self.operand(weight);
        for node in cone {
            self.values[node.index()] = Slot::NONE;
        }
        (weights, slot)
    }

    /// The contribution is a color block over the bound sample. In
    /// particular, selecting black must not evaluate as a zero weight.
    pub(super) fn scan(&mut self, node: VReg, code: &mut B) {
        let [decay, contribution] = self.graph.inputs(node);
        let direction = self.graph.tag(node).into();
        let input = self.graph.slot(node);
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
        code.scan(direction, dst, decay, contribution, cache, body_len);
        code.append(&mut block);
    }

    /// Abstract the producer over its index, either one element at a time
    /// or as a single row whose last instruction writes the table directly.
    pub(super) fn field(&mut self, field: &Field, others: &[Field], code: &mut B) {
        let data = self.graph.loop_(field.index);
        B::bind(&mut self.repetitions, self.graph, data, field.end, None);
        let start = self.operand(data.start);
        let end = match field.end {
            Some(i) => self.constant(Constant {
                value: Value::Int(i),
                ty: Type::Int,
            }),
            None => self.operand(data.end),
        };
        let batch = field.batch;
        if batch {
            self.axis = Axis::Index(field.index);
        }
        let index = self.fresh(Bank::Int, batch);
        self.values[data.index.index()] = index;
        let mut body = B::default();
        let terms = &field.terms;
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
            self.values[n.index()] = Slot::NONE;
        }
        let bank = self.bank(field.value);
        let dst = if batch { value } else { self.fresh(bank, true) };
        let len = u8::try_from(body.words()).unwrap_or_else(|_| {
            self.fail(LowerError::Code);
            0
        });
        code.tabulate(bank, field.prefix, dst, index, start, end, value, len);
        code.append(&mut body);
        match field.binding {
            Binding::Value => {
                self.values[field.owner.index()] = dst;
            }
            _ => {
                self.tables.insert(field.value, (dst, start));
            }
        }
    }

    /// Read `reduction`'s table outputs at `index`, but `skip`.
    fn lookups(&mut self, reduction: VReg, index: Slot, skip: Option<VReg>, code: &mut B) {
        for field in self.facts.fields.iter().filter(|f| f.owner == reduction) {
            let output = field.value;
            if Some(output) == skip {
                continue;
            }
            let (table, start) = self.tables[&output];
            let bank = self.bank(output);
            let dst = self.fresh(bank, !index.is_scalar());
            code.lookup(bank, dst, table, index, start);
            self.values[output.index()] = dst;
        }
    }
}
