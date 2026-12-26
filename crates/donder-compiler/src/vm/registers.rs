//! Give semantic IR terms virtual register numbers for scheduling. A term
//! local to a fold needs a different register in each instance of that fold.
//! Each [`Slots`] snapshot is completely self-contained and requires zero
//! `egglog` lookups during scheduling, cost estimation, or bytecode emission.
use crate::{
    ir::{Arena, Op, ReadMode, TermId, facts, stage, strip},
    optimize::native::{Band, Interval, Name},
};
use donder_language::{
    SignalPixel,
    ir::{Binary, Constant, Context, Domain, Param, Reducer, Ternary, Unary},
    scalar,
    values::{Type, Value},
    vm::STRIP,
};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct VReg(pub(crate) u32);

impl VReg {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct LoopId(pub(crate) u32);

impl LoopId {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

/// The reductions whose index a value depends on. Reductions nest by
/// creation order, so the innermost is the highest identifier.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct LoopSet(std::collections::BTreeSet<LoopId>);
impl FromIterator<LoopId> for LoopSet {
    fn from_iter<I: IntoIterator<Item = LoopId>>(ids: I) -> Self {
        Self(ids.into_iter().collect())
    }
}
impl LoopSet {
    pub(crate) fn contains(&self, id: LoopId) -> bool {
        self.0.contains(&id)
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn only(&self) -> Option<LoopId> {
        self.0.first().copied().filter(|_| self.0.len() == 1)
    }
    pub(crate) fn innermost(&self) -> Option<LoopId> {
        self.0.last().copied()
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Loop {
    pub(crate) reducer: Reducer,
    /// Upper bound on the union of iteration domains, including evidence
    /// from equivalent forms whose range information was more precise.
    pub(crate) max_span: u32,
    pub(crate) start: VReg,
    /// Exclusive.
    pub(crate) end: VReg,
    pub(crate) index: VReg,
    /// The contribution; a predicate for `any` and `all`.
    pub(crate) body: VReg,
    /// Iterations whose filter is false contribute nothing.
    pub(crate) filter: Option<VReg>,
    /// Result of `first` and `last` when no iteration matches.
    pub(crate) default: Option<VReg>,
    /// Every pixel shares the index: the loop runs the union of the pixels'
    /// ranges, each pixel taking part in its own, so work that depends only
    /// on the index runs once per iteration rather than once per pixel.
    pub(crate) shared: bool,
}

struct VRegNode {
    term: TermId,
    loops: LoopSet,
    form: Name,
    tag: Name,
    ty: Type,
    domain: Domain,
    bounds: Band,
    free_len: usize,
    slot: u32,
    literal: Option<Constant>,
    args: Box<[VReg]>,
    tap_args: Option<[Option<VReg>; 3]>,
    deps: Box<[VReg]>,
    extremum: Option<VReg>,
    guard_depth: u16,
    group_guard: bool,
    indicator_count: bool,
    prefer_mask: bool,
    coordinate: bool,
    point_map: bool,
    product_sum: bool,
    strip_reduction: bool,
    entries_needed: Option<i64>,
    around_interval: Option<[VReg; 2]>,
    window: Option<[VReg; 6]>,
}

/// Self-contained physical register layout for a single candidate execution.
pub(crate) struct Slots {
    nodes: Box<[VRegNode]>,
    owners: HashMap<VReg, LoopId>,
    loops: Vec<Loop>,
    pub(crate) root: VReg,
    pub(crate) params: Vec<Param>,
    pub(crate) inputs: u32,
    bindings: Box<[usize]>,
    pub(crate) score: u128,
}

pub(crate) struct Registers<'a> {
    pub(crate) slots: &'a Slots,
}

fn op_form_tag_slot(op: &Op) -> (Name, Name, u32) {
    match op {
        Op::Absent => (Name::Absent, Name::Absent, 0),
        Op::Const(_) => (Name::Const, Name::Const, 0),
        Op::Param(_, i) => (Name::Param, Name::Param, *i),
        Op::Integral(_, i) => (Name::Integral, Name::Integral, *i),
        Op::Context(k) => (Name::Context, (*k).into(), 0),
        Op::Unary(k, _) => (Name::Unary, (*k).into(), 0),
        Op::Binary(k, _, _) => (Name::Binary, (*k).into(), 0),
        Op::Ternary(k, _, _, _) => (Name::Ternary, (*k).into(), 0),
        Op::Quaternary(k, _, _, _, _) => (Name::Quaternary, (*k).into(), 0),
        Op::Choose(..) => (Name::Choose, Name::Choose, 0),
        Op::Switch(..) => (Name::Switch, Name::Switch, 0),
        Op::Items(_) => (Name::Items, Name::Items, 0),
        Op::Pick(..) => (Name::Pick, Name::Pick, 0),
        Op::Index { .. } => (Name::Binder, Name::Binder, 0),
        Op::Fold { reducer, .. } => (Name::Fold, (*reducer).into(), 0),
        Op::Read { port, mode, .. } => (
            Name::Read,
            match mode {
                ReadMode::Current => Name::Current,
                ReadMode::Local => Name::Local,
                ReadMode::Shifted(e) => (*e).into(),
            },
            *port,
        ),
        Op::Neighbor(_) => (Name::Neighbor, Name::Neighbor, 0),
        Op::Scan {
            port, direction, ..
        } => (Name::Scan, (*direction).into(), *port),
        Op::Tap { port, mode, .. } => (
            Name::Tap,
            match mode {
                ReadMode::Current => Name::Current,
                ReadMode::Local => Name::Local,
                ReadMode::Shifted(e) => (*e).into(),
            },
            *port,
        ),
    }
}

fn raw_operands(op: &Op) -> Vec<TermId> {
    match op {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => Vec::new(),
        Op::Unary(_, a) | Op::Read { index: a, .. } => vec![*a],
        Op::Binary(_, a, b)
        | Op::Index {
            start: a, end: b, ..
        }
        | Op::Scan {
            decay: a, body: b, ..
        } => vec![*a, *b],
        Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => vec![*a, *b, *c],
        Op::Quaternary(_, a, b, c, d)
        | Op::Fold {
            index: a,
            body: b,
            filter: c,
            default: d,
            ..
        }
        | Op::Tap {
            index: a,
            weight: b,
            shift: c,
            value: d,
            ..
        } => vec![*a, *b, *c, *d],
        Op::Switch(x, xs) | Op::Pick(x, xs) => {
            let mut v = Vec::with_capacity(1 + xs.len());
            v.push(*x);
            v.extend_from_slice(xs);
            v
        }
        Op::Items(xs) => xs.to_vec(),
    }
}

fn is_numeric(ty: &Type) -> bool {
    matches!(ty, Type::Int | Type::Float | Type::Color)
}

fn is_scalar(ty: &Type) -> bool {
    matches!(ty, Type::Int | Type::Float | Type::Color | Type::Bool)
}

fn is_channel_op(op: &Op) -> bool {
    matches!(
        op,
        Op::Binary(
            Binary::Add
                | Binary::Subtract
                | Binary::Multiply
                | Binary::Divide
                | Binary::ValueOr
                | Binary::Entry,
            _,
            _
        ) | Op::Ternary(Ternary::Mix, _, _, _)
    )
}

fn match_around_interval(arena: &Arena, id: TermId) -> Option<[TermId; 2]> {
    let Op::Fold {
        reducer: Reducer::Sum,
        index: j,
        body: x,
        filter: f,
        ..
    } = *arena.op(id)
    else {
        return None;
    };
    if !is_numeric(arena.ty(id)) || arena.free(x) != [j] {
        return None;
    }
    let Op::Index { start, end, .. } = *arena.op(j) else {
        return None;
    };
    let (a, b) = (
        scalar::as_int(&arena.as_const(start)?.value)?,
        scalar::as_int(&arena.as_const(end)?.value)?,
    );
    if i64::from(b) - i64::from(a) >= STRIP as i64 {
        return None;
    }
    let cm = arena.common;
    let Op::Choose(ge, lt, no) = *arena.op(f) else {
        return None;
    };
    if no != cm.no {
        return None;
    }
    let Op::Binary(Binary::GreaterEqual, at1, iz) = *arena.op(ge) else {
        return None;
    };
    if iz != cm.iz {
        return None;
    }
    let Op::Binary(Binary::Less, at2, count) = *arena.op(lt) else {
        return None;
    };
    if at1 != at2 || !matches!(arena.op(count), Op::Context(Context::TargetCount)) {
        return None;
    }
    let Op::Binary(Binary::Add, lhs, rhs) = *arena.op(at1) else {
        return None;
    };
    if lhs == j && matches!(arena.op(rhs), Op::Context(Context::PixelIndex)) {
        Some([rhs, count])
    } else if rhs == j && matches!(arena.op(lhs), Op::Context(Context::PixelIndex)) {
        Some([lhs, count])
    } else {
        None
    }
}

fn match_window_axis(arena: &Arena, j: TermId, t: TermId) -> Option<[TermId; 3]> {
    let Op::Binary(Binary::LessEqual, abs_term, radius) = *arena.op(t) else {
        return None;
    };
    let Op::Unary(Unary::Abs, delta) = *arena.op(abs_term) else {
        return None;
    };
    let Op::Binary(Binary::Subtract, a, b) = *arena.op(delta) else {
        return None;
    };
    if *arena.ty(delta) != Type::Float || arena.stage(radius) >= 4 || !arena.free(radius).is_empty()
    {
        return None;
    }
    let check = |p: TermId, x: TermId| -> Option<[TermId; 3]> {
        if arena.domain(x).per_pixel()
            && arena.free(x).is_empty()
            && arena.stage(p) < 4
            && arena.free(p) == [j]
        {
            Some([p, x, radius])
        } else {
            None
        }
    };
    check(a, b).or_else(|| check(b, a))
}

fn match_window(arena: &Arena, id: TermId) -> Option<[TermId; 6]> {
    let Op::Fold {
        reducer: Reducer::First,
        index: j,
        body: x,
        filter,
        ..
    } = *arena.op(id)
    else {
        return None;
    };
    if !is_scalar(arena.ty(id)) || !arena.free(id).is_empty() || arena.stage(x) >= 4 {
        return None;
    }
    let Op::Index { start, end, .. } = *arena.op(j) else {
        return None;
    };
    let (l, h) = (
        scalar::as_int(&arena.as_const(start)?.value)?,
        scalar::as_int(&arena.as_const(end)?.value)?,
    );
    if i64::from(h) - i64::from(l) <= STRIP as i64 {
        return None;
    }
    let Op::Choose(a, b, no) = *arena.op(filter) else {
        return None;
    };
    if no != arena.common.no {
        return None;
    }
    let [p1, x1, r1] = match_window_axis(arena, j, a)?;
    let [p2, x2, r2] = match_window_axis(arena, j, b)?;
    Some([p1, x1, r1, p2, x2, r2])
}

fn match_indicator_count(arena: &Arena, id: TermId) -> bool {
    let cm = arena.common;
    let Op::Unary(Unary::FloatToInt, entry) = *arena.op(id) else {
        return false;
    };
    let Op::Binary(Binary::Entry, fold, _) = *arena.op(entry) else {
        return false;
    };
    let Op::Fold {
        reducer: Reducer::RunningSum,
        body,
        ..
    } = *arena.op(fold)
    else {
        return false;
    };
    let Op::Choose(_, a, b) = *arena.op(body) else {
        return false;
    };
    (a == cm.one && b == cm.zero) || (a == cm.zero && b == cm.one)
}

fn match_entries_needed(arena: &Arena, id: TermId) -> Option<i64> {
    let Op::Binary(Binary::Entry, _, idx) = *arena.op(id) else {
        return None;
    };
    match *arena.op(idx) {
        Op::Index { end, .. } => scalar::as_int(&arena.as_const(end)?.value).map(i64::from),
        Op::Const(ref c) => scalar::as_int(&c.value).map(|i| i64::from(i) + 1),
        _ => None,
    }
}

impl Slots {
    pub(crate) fn view(&self) -> Registers<'_> {
        Registers { slots: self }
    }

    pub(crate) fn term(&self) -> TermId {
        self.nodes[self.root.index()].term
    }

    pub(crate) fn assign(
        arena: &Arena,
        root: TermId,
        params: &[Param],
        inputs: u32,
        bindings: &[usize],
    ) -> Self {
        let mut positions: Vec<(TermId, LoopSet)> = Vec::new();
        let mut numbers: HashMap<(TermId, Option<LoopId>), VReg> = HashMap::new();
        let mut owners: HashMap<VReg, LoopId> = HashMap::new();
        let mut loops: Vec<Option<Loop>> = Vec::new();
        let mut active: HashMap<TermId, LoopId> = HashMap::new();

        let scope = |t: TermId, active: &HashMap<TermId, LoopId>| -> LoopSet {
            arena.free(t).iter().map(|j| active[j]).collect()
        };

        let absent = arena.common.absent;
        let mut stack = vec![(root, false)];
        while let Some((t, emit)) = stack.pop() {
            if t == absent {
                continue;
            }
            let enclosing = scope(t, &active);
            let key = (t, enclosing.innermost());
            if numbers.contains_key(&key) {
                continue;
            }
            let args = raw_operands(arena.op(t));
            if !emit {
                if let Op::Fold { index, .. } = *arena.op(t) {
                    let id = LoopId(loops.len() as u32);
                    loops.push(None);
                    assert!(active.insert(index, id).is_none(), "captured loop index");
                }
                stack.push((t, true));
                stack.extend(args.into_iter().rev().map(|a| (a, false)));
                continue;
            }
            let n = VReg(positions.len() as u32);
            if let Op::Fold {
                reducer,
                index,
                body,
                filter,
                default,
            } = *arena.op(t)
            {
                let id = active[&index];
                let reg = |a: TermId| numbers[&(a, scope(a, &active).innermost())];
                let opt = |a: TermId| (a != absent).then(|| reg(a));
                let Op::Index {
                    start, end, shared, ..
                } = *arena.op(index)
                else {
                    unreachable!("fold index must be Index")
                };
                loops[id.index()] = Some(Loop {
                    reducer,
                    start: reg(start),
                    end: reg(end),
                    index: reg(index),
                    body: reg(body),
                    filter: opt(filter),
                    default: opt(default),
                    max_span: arena.index_capacity(index),
                    shared,
                });
                owners.insert(n, id);
                active.remove(&index);
            }
            numbers.insert(key, n);
            positions.push((t, enclosing));
        }
        assert!(active.is_empty(), "unbalanced selected binders");

        let resolve_operand = |n: VReg, loops_of: &LoopSet, t: TermId| -> VReg {
            owners
                .get(&n)
                .copied()
                .into_iter()
                .chain(loops_of.0.iter().rev().copied())
                .find_map(|id| numbers.get(&(t, Some(id))).copied())
                .unwrap_or_else(|| numbers[&(t, None)])
        };

        let mut nodes: Vec<VRegNode> = Vec::with_capacity(positions.len());
        let mut guard_depths: Vec<u16> = vec![0; positions.len()];

        for (i, (t, loops_of)) in positions.into_iter().enumerate() {
            let n = VReg(i as u32);
            let op = arena.op(t);
            let (form, tag, slot) = op_form_tag_slot(op);
            let ty = arena.ty(t).clone();
            let domain = arena.domain(t);
            let bounds = arena.bounds(t);
            let free_len = arena.free(t).len();
            let literal = match op {
                Op::Const(c) => Some(c.clone()),
                _ => None,
            };
            let args: Box<[VReg]> = raw_operands(op)
                .into_iter()
                .filter(|&a| a != absent)
                .map(|a| resolve_operand(n, &loops_of, a))
                .collect();
            let tap_args = match *op {
                Op::Tap {
                    weight,
                    shift,
                    value,
                    ..
                } => Some(
                    [weight, shift, value]
                        .map(|a| (a != absent).then(|| resolve_operand(n, &loops_of, a))),
                ),
                _ => None,
            };
            let deps: Box<[VReg]> = facts::cost_operands(arena, t)
                .into_iter()
                .filter(|&a| a != absent)
                .map(|a| resolve_operand(n, &loops_of, a))
                .collect();

            let extremum =
                facts::extremum_for(arena, t).map(|best| resolve_operand(n, &loops_of, best));

            let gd = if ty == Type::Bool {
                match *op {
                    Op::Const(_) => 0,
                    Op::Choose(_, a, b) => {
                        let mut d = 1u16;
                        if b == arena.common.no {
                            let xr = resolve_operand(n, &loops_of, a);
                            d = d.max((1 + guard_depths[xr.index()]).min(32));
                        }
                        if a == arena.common.no {
                            let xr = resolve_operand(n, &loops_of, b);
                            d = d.max((1 + guard_depths[xr.index()]).min(32));
                        }
                        d
                    }
                    _ => 1,
                }
            } else {
                0
            };
            guard_depths[i] = gd;

            let group_guard =
                matches!(op, Op::Choose(c, _, _) if arena.domain(*c).intersects(Domain::GROUP));
            let indicator_count = match_indicator_count(arena, t);
            let prefer_mask = strip::is_barrier(op)
                || strip::is_costly(op)
                || (domain.per_pixel()
                    && ty == Type::Color
                    && (is_channel_op(op) || matches!(op, Op::Choose(..))));
            let coordinate = matches!(
                op,
                Op::Unary(
                    Unary::Floor | Unary::Ceil | Unary::Round | Unary::IntToFloat,
                    _
                )
            ) && domain.per_pixel()
                && free_len == 0;
            let point_map = is_scalar(&ty)
                && domain.per_pixel()
                && free_len == 1
                && match op {
                    Op::Unary(k, _) => !matches!(k, Unary::GroupMax | Unary::GroupMin),
                    Op::Binary(..) | Op::Ternary(..) | Op::Choose(..) => true,
                    _ => false,
                };
            let product_sum = match *op {
                Op::Fold {
                    reducer: Reducer::Sum,
                    index,
                    body,
                    filter,
                    ..
                } => {
                    filter == absent
                        && ty == Type::Float
                        && domain.per_pixel()
                        && arena.stage(index) < 4
                        && !matches!(arena.op(body), Op::Tap { .. })
                }
                _ => false,
            };
            let strip_reduction = match *op {
                Op::Fold { reducer, index, .. }
                    if matches!(reducer, Reducer::Sum | Reducer::Min | Reducer::Max)
                        && free_len == 0
                        && arena.stage(index) < 4 =>
                {
                    let Op::Index { start, end, .. } = *arena.op(index) else {
                        unreachable!("fold index")
                    };
                    arena.stage(start) < 4 && arena.stage(end) < 4
                }
                _ => false,
            };
            let entries_needed = match_entries_needed(arena, t);
            let around_interval = match_around_interval(arena, t).map(|[p, c]| {
                [
                    resolve_operand(n, &loops_of, p),
                    resolve_operand(n, &loops_of, c),
                ]
            });
            let window =
                match_window(arena, t).map(|xs| xs.map(|a| resolve_operand(n, &loops_of, a)));

            nodes.push(VRegNode {
                term: t,
                loops: loops_of,
                form,
                tag,
                ty,
                domain,
                bounds,
                free_len,
                slot,
                literal,
                args,
                tap_args,
                deps,
                extremum,
                guard_depth: gd,
                group_guard,
                indicator_count,
                prefer_mask,
                coordinate,
                point_map,
                product_sum,
                strip_reduction,
                entries_needed,
                around_interval,
                window,
            });
        }

        let score = facts::score_root(arena, root);
        Self {
            root: numbers[&(root, None)],
            nodes: nodes.into_boxed_slice(),
            owners,
            loops: loops
                .into_iter()
                .map(|v| v.unwrap_or_else(|| unreachable!("unfinished fold")))
                .collect(),
            params: bindings.iter().map(|&i| params[i].clone()).collect(),
            bindings: bindings.into(),
            inputs,
            score,
        }
    }
}

impl Registers<'_> {
    fn info(&self, n: VReg) -> &VRegNode {
        &self.slots.nodes[n.index()]
    }

    pub(crate) fn nodes(
        &self,
    ) -> impl DoubleEndedIterator<Item = VReg> + ExactSizeIterator + use<> {
        (0..self.slots.nodes.len() as u32).map(VReg)
    }
    pub(crate) fn term(&self, n: VReg) -> TermId {
        self.info(n).term
    }
    pub(crate) fn loops_of(&self, n: VReg) -> &LoopSet {
        &self.info(n).loops
    }
    pub(crate) fn loop_(&self, id: LoopId) -> &Loop {
        &self.slots.loops[id.index()]
    }
    pub(crate) fn loop_count(&self) -> usize {
        self.slots.loops.len()
    }
    pub(crate) fn fold(&self, n: VReg) -> Option<LoopId> {
        self.slots.owners.get(&n).copied()
    }
    pub(crate) fn form(&self, n: VReg) -> Name {
        self.info(n).form
    }
    pub(crate) fn tag(&self, n: VReg) -> Name {
        self.info(n).tag
    }
    pub(crate) fn interval(&self, n: VReg) -> Interval {
        self.info(n).bounds.whole()
    }
    pub(crate) fn domain(&self, n: VReg) -> Domain {
        self.info(n).domain
    }
    pub(crate) fn ty(&self, n: VReg) -> Type {
        self.info(n).ty.clone()
    }
    pub(crate) fn slot(&self, n: VReg) -> u32 {
        self.info(n).slot
    }
    pub(crate) fn param(&self, n: VReg) -> u32 {
        let i = self.slot(n) as usize;
        self.slots
            .bindings
            .binary_search(&i)
            .unwrap_or_else(|_| unreachable!("unbound argument")) as u32
    }
    pub(crate) fn literal(&self, n: VReg) -> Constant {
        self.info(n)
            .literal
            .clone()
            .unwrap_or_else(|| unreachable!("expected Const node"))
    }
    pub(crate) fn constant_value(&self, n: VReg) -> Option<Value> {
        self.info(n).literal.as_ref().map(|c| c.value.clone())
    }
    pub(crate) fn args(&self, n: VReg) -> Vec<VReg> {
        self.info(n).args.to_vec()
    }
    pub(crate) fn inputs<const N: usize>(&self, n: VReg) -> [VReg; N] {
        self.info(n)
            .args
            .as_ref()
            .try_into()
            .unwrap_or_else(|_| unreachable!("wrong arity for {:?}", self.form(n)))
    }
    pub(crate) fn unary(&self, n: VReg) -> Option<(Unary, VReg)> {
        (self.form(n) == Name::Unary).then(|| {
            let [a] = self.inputs(n);
            (self.tag(n).into(), a)
        })
    }
    pub(crate) fn binary(&self, n: VReg) -> Option<(Binary, VReg, VReg)> {
        (self.form(n) == Name::Binary).then(|| {
            let [a, b] = self.inputs(n);
            (self.tag(n).into(), a, b)
        })
    }
    pub(crate) fn ternary(&self, n: VReg) -> Option<(Ternary, VReg, VReg, VReg)> {
        (self.form(n) == Name::Ternary).then(|| {
            let [a, b, c] = self.inputs(n);
            (self.tag(n).into(), a, b, c)
        })
    }
    pub(crate) fn select(&self, n: VReg) -> Option<[VReg; 3]> {
        (self.form(n) == Name::Choose).then(|| self.inputs(n))
    }
    pub(crate) fn tap(&self, n: VReg) -> Option<[Option<VReg>; 3]> {
        self.info(n).tap_args
    }
    pub(crate) fn pixel(&self, n: VReg) -> SignalPixel<VReg> {
        match self.tag(n) {
            Name::Current => SignalPixel::Current,
            Name::Local => SignalPixel::Local(self.inputs::<1>(n)[0]),
            k => SignalPixel::Shifted(self.inputs::<1>(n)[0], k.into()),
        }
    }
    pub(crate) fn dependencies(&self, n: VReg) -> Vec<VReg> {
        self.info(n).deps.to_vec()
    }

    // --- Typed instruction-selection & region facts (replaces covers/regions/sharing.egg) ---

    pub(crate) fn uniform_index(&self, n: VReg) -> bool {
        stage(self.domain(n)) < 4
    }
    pub(crate) fn product_sum(&self, n: VReg) -> bool {
        self.info(n).product_sum
    }
    pub(crate) fn extremum(&self, n: VReg) -> Option<VReg> {
        self.info(n).extremum
    }
    pub(crate) fn guard_depth(&self, n: VReg) -> u16 {
        self.info(n).guard_depth
    }
    pub(crate) fn group_guard(&self, n: VReg) -> bool {
        self.info(n).group_guard
    }
    pub(crate) fn indicator_count(&self, n: VReg) -> bool {
        self.info(n).indicator_count
    }
    pub(crate) fn prefer_mask(&self, n: VReg) -> bool {
        self.info(n).prefer_mask
    }
    pub(crate) fn coordinate(&self, n: VReg) -> bool {
        self.info(n).coordinate
    }
    pub(crate) fn point_map(&self, n: VReg) -> bool {
        self.info(n).point_map
    }
    pub(crate) fn strip_reduction(&self, n: VReg) -> bool {
        self.info(n).strip_reduction
    }
    pub(crate) fn entries_needed(&self, n: VReg) -> Option<i64> {
        self.info(n).entries_needed
    }
    pub(crate) fn around_interval(&self, n: VReg) -> Option<[VReg; 2]> {
        self.info(n).around_interval
    }
    pub(crate) fn window(&self, n: VReg) -> Option<[VReg; 6]> {
        self.info(n).window
    }

    pub(crate) fn pair_products(&self, n: VReg) -> Option<[VReg; 6]> {
        if self.info(n).ty != Type::Float || !self.domain(n).per_pixel() {
            return None;
        }
        let (Binary::Add, l, r) = self.binary(n)? else {
            return None;
        };
        let (Binary::Multiply, x, a) = self.binary(l)? else {
            return None;
        };
        let (Binary::Multiply, y, b) = self.binary(r)? else {
            return None;
        };
        Some([l, r, x, a, y, b])
    }

    pub(crate) fn square_distance(&self, n: VReg) -> Option<[VReg; 4]> {
        let [_, _, x, a, y, b] = self.pair_products(n)?;
        if x != a || y != b {
            return None;
        }
        let (Binary::Subtract, px, cx) = self.binary(x)? else {
            return None;
        };
        let (Binary::Subtract, py, cy) = self.binary(y)? else {
            return None;
        };
        Some([px, cx, py, cy])
    }

    fn uniform_product(&self, p: VReg) -> Option<[VReg; 2]> {
        let (Binary::Multiply, a, b) = self.binary(p)? else {
            return None;
        };
        if self.domain(a).per_pixel() && stage(self.domain(b)) < 4 {
            Some([a, b])
        } else if self.domain(b).per_pixel() && stage(self.domain(a)) < 4 {
            Some([b, a])
        } else {
            None
        }
    }

    pub(crate) fn scaled_left(&self, n: VReg) -> Option<[VReg; 4]> {
        if !self.domain(n).per_pixel()
            || self.info(n).ty != Type::Float
            || self.info(n).free_len == 0
        {
            return None;
        }
        let (Binary::Add | Binary::Subtract, p, y) = self.binary(n)? else {
            return None;
        };
        let [x, a] = self.uniform_product(p)?;
        Some([p, y, x, a])
    }

    pub(crate) fn scaled_right(&self, n: VReg) -> Option<[VReg; 4]> {
        if !self.domain(n).per_pixel()
            || self.info(n).ty != Type::Float
            || self.info(n).free_len == 0
        {
            return None;
        }
        let (Binary::Add, y, p) = self.binary(n)? else {
            return None;
        };
        let [x, a] = self.uniform_product(p)?;
        Some([p, y, x, a])
    }

    pub(crate) fn gradient_args(&self, n: VReg) -> Option<[VReg; 5]> {
        let (Binary::Multiply, sample, w) = self.binary(n)? else {
            return None;
        };
        if self.info(w).ty != Type::Float {
            return None;
        }
        let (Binary::GradientSample, g, p) = self.binary(sample)? else {
            return None;
        };
        if let Some((Ternary::Clamp, v, l, h)) = self.ternary(w)
            && matches!(self.constant_value(l), Some(Value::Float(lv)) if lv == 0.0)
            && matches!(self.constant_value(h), Some(Value::Float(hv)) if hv == 1.0)
        {
            return Some([sample, w, g, p, v]);
        }
        if self.form(w) == Name::Choose && self.info(w).bounds.present_only().covers(0.0, 1.0) {
            return Some([sample, w, g, p, w]);
        }
        None
    }

    pub(crate) fn recolor(&self, n: VReg) -> Option<[VReg; 4]> {
        let (Ternary::Hsv, h, s, v) = self.ternary(n)? else {
            return None;
        };
        let (Unary::Saturation, c1) = self.unary(s)? else {
            return None;
        };
        let (Unary::Intensity, c2) = self.unary(v)? else {
            return None;
        };
        (c1 == c2).then_some([c1, h, s, v])
    }

    pub(crate) fn hue_shift(&self, n: VReg) -> Option<[VReg; 2]> {
        let [c, h, _, _] = self.recolor(n)?;
        let (Binary::Add, a, b) = self.binary(h)? else {
            return None;
        };
        if matches!(self.unary(a), Some((Unary::Hue, c2)) if c2 == c) {
            Some([a, b])
        } else if matches!(self.unary(b), Some((Unary::Hue, c2)) if c2 == c) {
            Some([b, a])
        } else {
            None
        }
    }

    pub(crate) fn broadcast(&self, n: VReg) -> Option<[VReg; 1]> {
        let (Ternary::Rgb, a, b, c) = self.ternary(n)? else {
            return None;
        };
        (a == b && b == c).then_some([a])
    }

    pub(crate) fn fraction_part(&self, n: VReg) -> bool {
        let Some((Binary::Subtract, x, f)) = self.binary(n) else {
            return false;
        };
        matches!(self.unary(f), Some((Unary::Floor, inner)) if inner == x)
    }

    pub(crate) fn uniform_guard(&self, n: VReg) -> Option<(VReg, VReg, bool)> {
        let [c, a, b] = self.select(n)?;
        if stage(self.domain(c)) >= 4 {
            return None;
        }
        if matches!(self.constant_value(b), Some(Value::Bool(false))) && self.domain(a).per_pixel()
        {
            Some((c, a, true))
        } else if matches!(self.constant_value(a), Some(Value::Bool(false)))
            && self.domain(b).per_pixel()
        {
            Some((c, b, false))
        } else {
            None
        }
    }

    pub(crate) fn disk_test(&self, n: VReg) -> Option<([VReg; 4], bool)> {
        let (test, flag) = if let Some([fl, t, yes]) = self.select(n)
            && matches!(self.constant_value(yes), Some(Value::Bool(true)))
            && stage(self.domain(fl)) < 4
        {
            (t, fl)
        } else {
            (n, n)
        };
        let (d, r, inclusive) = match self.binary(test)? {
            (Binary::Less, d, r) => (d, r, false),
            (Binary::LessEqual, d, r) => (d, r, true),
            (Binary::Greater, r, d) => (d, r, false),
            (Binary::GreaterEqual, r, d) => (d, r, true),
            _ => return None,
        };
        let [x, cx, y, cy] = self.square_distance(d)?;
        if self.domain(x).per_pixel()
            && self.domain(y).per_pixel()
            && self.info(x).free_len == 0
            && self.info(y).free_len == 0
            && stage(self.domain(r)) < 4
            && stage(self.domain(cx)) < 4
            && stage(self.domain(cy)) < 4
        {
            Some(([test, flag, d, r], inclusive))
        } else {
            None
        }
    }

    pub(crate) fn same_at(&self, j: VReg, k: VReg, a: VReg, b: VReg) -> bool {
        let mut memo = HashMap::new();
        self.same_at_rec(j, k, a, b, &mut memo)
    }

    fn same_at_rec(
        &self,
        j: VReg,
        k: VReg,
        t: VReg,
        u: VReg,
        memo: &mut HashMap<(VReg, VReg), bool>,
    ) -> bool {
        if t == u || self.term(t) == self.term(u) || (t == j && u == k) {
            return true;
        }
        if let Some(&res) = memo.get(&(t, u)) {
            return res;
        }
        let res = if self.form(t) == self.form(u) && self.tag(t) == self.tag(u) {
            match self.form(t) {
                Name::Unary => {
                    let [a] = self.inputs(t);
                    let [b] = self.inputs(u);
                    self.same_at_rec(j, k, a, b, memo)
                }
                Name::Binary => {
                    let [a, b] = self.inputs(t);
                    let [c, d] = self.inputs(u);
                    let direct =
                        self.same_at_rec(j, k, a, c, memo) && self.same_at_rec(j, k, b, d, memo);
                    let comm = matches!(
                        self.tag(t),
                        Name::Add
                            | Name::Multiply
                            | Name::Min
                            | Name::Max
                            | Name::Equal
                            | Name::NotEqual
                    ) && self.info(a).ty == self.info(b).ty
                        && self.same_at_rec(j, k, a, d, memo)
                        && self.same_at_rec(j, k, b, c, memo);
                    direct || comm
                }
                Name::Ternary | Name::Choose => {
                    let [a, b, c] = self.inputs(t);
                    let [x, y, z] = self.inputs(u);
                    self.same_at_rec(j, k, a, x, memo)
                        && self.same_at_rec(j, k, b, y, memo)
                        && self.same_at_rec(j, k, c, z, memo)
                }
                Name::Quaternary => {
                    let [a, b, c, d] = self.inputs(t);
                    let [w, x, y, z] = self.inputs(u);
                    self.same_at_rec(j, k, a, w, memo)
                        && self.same_at_rec(j, k, b, x, memo)
                        && self.same_at_rec(j, k, c, y, memo)
                        && self.same_at_rec(j, k, d, z, memo)
                }
                _ => false,
            }
        } else {
            false
        };
        memo.insert((t, u), res);
        res
    }
}
