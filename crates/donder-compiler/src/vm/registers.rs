//! Give semantic IR terms virtual register numbers for scheduling. A term
//! local to a fold needs a different register in each instance of that fold.
//! Each [`Slots`] snapshot is self-contained for scheduling, cost estimation,
//! and bytecode emission.
use crate::{
    ir::{Arena, Op, ReadMode, TermId, stage},
    optimize::{Band, Interval, Name},
};
use donder_esat::engine::{Env, SearchInterner, Signal, Term, TermEnode, TermMeta, Theory};
use donder_language::{
    SignalPixel,
    ir::{Binary, Constant, Context, Domain, Param, Quaternary, Reducer, Ternary, Unary},
    scalar::{self, ScalarOutput},
    values::{Type, Value},
    vm::STRIP,
};
use indexmap::{IndexMap, IndexSet};
use std::{
    collections::{BTreeSet, HashMap},
    hash::{Hash, Hasher},
};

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

const SYNTHETIC_TERM_KEY: u32 = u32::MAX;

struct VRegNode {
    term_key: u32,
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
    pub(crate) fingerprint: u128,
}

/// Read-only view over a saturated `donder-esat` [`Theory`] used to build
/// [`Slots`] directly without reconstructing back into `ir::Arena`.
pub(crate) struct TheoryExtractView<'a> {
    pub(crate) theory: &'a Theory,
    pub(crate) interner: &'a SearchInterner,
    pub(crate) best: &'a [Option<(u128, TermEnode)>],
    pub(crate) meta: &'a [TermMeta],
}

/// Optional pre-explore stage-1 conditional specialization prefix (`g == val ? fast : base`).
pub(crate) struct Stage1Guard<'a> {
    pub(crate) guard: Term,
    pub(crate) val: Term,
    pub(crate) fast: Term,
    pub(crate) fast_overrides: &'a HashMap<Term, TermEnode>,
}

/// Self-contained operator [`Slots`] extracted directly from a unified `Signal` + `Term`
/// [`Theory`], together with its surviving positional input signals and flat bound arguments.
pub(crate) struct SignalSlots {
    pub(crate) slots: Slots,
    pub(crate) inputs: Vec<Signal>,
    pub(crate) values: Vec<Constant>,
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

fn is_channel_op(form: Name, tag: Name) -> bool {
    (form == Name::Binary
        && matches!(
            tag,
            Name::Add
                | Name::Subtract
                | Name::Multiply
                | Name::Divide
                | Name::ValueOr
                | Name::Entry
        ))
        || (form == Name::Ternary && tag == Name::Mix)
}

fn is_barrier_node(form: Name) -> bool {
    matches!(form, Name::Fold | Name::Read | Name::Scan | Name::Tap)
}

fn is_costly_node(form: Name, tag: Name) -> bool {
    match form {
        Name::Unary => matches!(tag, Name::Exp | Name::Log | Name::Tan),
        Name::Binary => matches!(
            tag,
            Name::Atan2 | Name::Power | Name::GradientSample | Name::CurveIntegral
        ),
        Name::Ternary => matches!(
            tag,
            Name::Hsv | Name::CurveFirstCrossing | Name::CurveLastCrossing | Name::TrackAt
        ),
        Name::Quaternary => matches!(tag, Name::GlyphCoverage | Name::ImageColor),
        _ => false,
    }
}

fn node_const_int(nodes: &[VRegNode], v: VReg) -> Option<i32> {
    nodes[v.index()]
        .literal
        .as_ref()
        .and_then(|c| scalar::as_int(&c.value))
}

fn node_const_float(nodes: &[VRegNode], v: VReg) -> Option<f32> {
    nodes[v.index()]
        .literal
        .as_ref()
        .and_then(|c| scalar::as_float(&c.value))
}

fn node_is_const_bool(nodes: &[VRegNode], v: VReg, expected: bool) -> bool {
    matches!(
        nodes[v.index()].literal.as_ref().map(|c| &c.value),
        Some(Value::Bool(b)) if *b == expected
    )
}

fn match_around_interval_vreg(
    nodes: &[VRegNode],
    loops: &[Loop],
    owners: &HashMap<VReg, LoopId>,
    v: VReg,
) -> Option<[VReg; 2]> {
    let node = &nodes[v.index()];
    if node.form != Name::Fold || node.tag != Name::Sum || !is_numeric(&node.ty) {
        return None;
    }
    let lp_id = *owners.get(&v)?;
    let lp = &loops[lp_id.index()];
    if nodes[lp.body.index()].loops.only() != Some(lp_id) {
        return None;
    }
    let a = node_const_int(nodes, lp.start)?;
    let b = node_const_int(nodes, lp.end)?;
    if i64::from(b) - i64::from(a) >= STRIP as i64 {
        return None;
    }
    let f = lp.filter?;
    let fnode = &nodes[f.index()];
    if fnode.form != Name::Choose || fnode.args.len() != 3 {
        return None;
    }
    let [ge, lt, no] = [fnode.args[0], fnode.args[1], fnode.args[2]];
    if !node_is_const_bool(nodes, no, false) {
        return None;
    }
    let ge_node = &nodes[ge.index()];
    if ge_node.form != Name::Binary || ge_node.tag != Name::GreaterEqual {
        return None;
    }
    let [at1, iz] = [ge_node.args[0], ge_node.args[1]];
    if node_const_int(nodes, iz) != Some(0) {
        return None;
    }
    let lt_node = &nodes[lt.index()];
    if lt_node.form != Name::Binary || lt_node.tag != Name::Less {
        return None;
    }
    let [at2, count] = [lt_node.args[0], lt_node.args[1]];
    let count_node = &nodes[count.index()];
    if at1 != at2 || count_node.form != Name::Context || count_node.tag != Name::TargetCount {
        return None;
    }
    let at_node = &nodes[at1.index()];
    if at_node.form != Name::Binary || at_node.tag != Name::Add {
        return None;
    }
    let [lhs, rhs] = [at_node.args[0], at_node.args[1]];
    let is_px = |u: VReg| {
        let un = &nodes[u.index()];
        un.form == Name::Context && un.tag == Name::PixelIndex
    };
    if lhs == lp.index && is_px(rhs) {
        Some([rhs, count])
    } else if rhs == lp.index && is_px(lhs) {
        Some([lhs, count])
    } else {
        None
    }
}

fn match_window_axis_vreg(nodes: &[VRegNode], lp_id: LoopId, t: VReg) -> Option<[VReg; 3]> {
    let tn = &nodes[t.index()];
    if tn.form != Name::Binary || tn.tag != Name::LessEqual {
        return None;
    }
    let [abs_v, radius] = [tn.args[0], tn.args[1]];
    let abs_n = &nodes[abs_v.index()];
    if abs_n.form != Name::Unary || abs_n.tag != Name::Abs {
        return None;
    }
    let delta = abs_n.args[0];
    let delta_n = &nodes[delta.index()];
    if delta_n.form != Name::Binary || delta_n.tag != Name::Subtract || delta_n.ty != Type::Float {
        return None;
    }
    let rad_n = &nodes[radius.index()];
    if stage(rad_n.domain) >= 4 || !rad_n.loops.is_empty() {
        return None;
    }
    let [a, b] = [delta_n.args[0], delta_n.args[1]];
    let check = |p: VReg, x: VReg| -> Option<[VReg; 3]> {
        let pn = &nodes[p.index()];
        let xn = &nodes[x.index()];
        if xn.domain.per_pixel()
            && xn.loops.is_empty()
            && stage(pn.domain) < 4
            && pn.loops.only() == Some(lp_id)
        {
            Some([p, x, radius])
        } else {
            None
        }
    };
    check(a, b).or_else(|| check(b, a))
}

fn match_window_vreg(
    nodes: &[VRegNode],
    loops: &[Loop],
    owners: &HashMap<VReg, LoopId>,
    v: VReg,
) -> Option<[VReg; 6]> {
    let node = &nodes[v.index()];
    if node.form != Name::Fold
        || node.tag != Name::First
        || !is_scalar(&node.ty)
        || !node.loops.is_empty()
    {
        return None;
    }
    let lp_id = *owners.get(&v)?;
    let lp = &loops[lp_id.index()];
    if stage(nodes[lp.body.index()].domain) >= 4 {
        return None;
    }
    let l = node_const_int(nodes, lp.start)?;
    let h = node_const_int(nodes, lp.end)?;
    if i64::from(h) - i64::from(l) <= STRIP as i64 {
        return None;
    }
    let f = lp.filter?;
    let fn_ = &nodes[f.index()];
    if fn_.form != Name::Choose
        || fn_.args.len() != 3
        || !node_is_const_bool(nodes, fn_.args[2], false)
    {
        return None;
    }
    let [p1, x1, r1] = match_window_axis_vreg(nodes, lp_id, fn_.args[0])?;
    let [p2, x2, r2] = match_window_axis_vreg(nodes, lp_id, fn_.args[1])?;
    Some([p1, x1, r1, p2, x2, r2])
}

fn match_indicator_count_vreg(
    nodes: &[VRegNode],
    loops: &[Loop],
    owners: &HashMap<VReg, LoopId>,
    v: VReg,
) -> bool {
    let node = &nodes[v.index()];
    if node.form != Name::Unary || node.tag != Name::FloatToInt {
        return false;
    }
    let entry = &nodes[node.args[0].index()];
    if entry.form != Name::Binary || entry.tag != Name::Entry {
        return false;
    }
    let fold_v = entry.args[0];
    let fold_n = &nodes[fold_v.index()];
    if fold_n.form != Name::Fold || fold_n.tag != Name::RunningSum {
        return false;
    }
    let Some(&lp_id) = owners.get(&fold_v) else {
        return false;
    };
    let body = &nodes[loops[lp_id.index()].body.index()];
    if body.form != Name::Choose || body.args.len() != 3 {
        return false;
    }
    let a = node_const_float(nodes, body.args[1]);
    let b = node_const_float(nodes, body.args[2]);
    (a == Some(1.0) && b == Some(0.0)) || (a == Some(0.0) && b == Some(1.0))
}

fn match_entries_needed_vreg(nodes: &[VRegNode], v: VReg) -> Option<i64> {
    let node = &nodes[v.index()];
    if node.form != Name::Binary || node.tag != Name::Entry {
        return None;
    }
    let idx = &nodes[node.args[1].index()];
    match idx.form {
        Name::Binder => node_const_int(nodes, idx.args[1]).map(i64::from),
        Name::Const => idx
            .literal
            .as_ref()
            .and_then(|c| scalar::as_int(&c.value))
            .map(|i| i64::from(i) + 1),
        _ => None,
    }
}

fn cost_deps_vreg(
    nodes: &[VRegNode],
    loops: &[Loop],
    owners: &HashMap<VReg, LoopId>,
    v: VReg,
) -> Box<[VReg]> {
    let node = &nodes[v.index()];
    match node.form {
        Name::Fold => {
            let lp = &loops[owners[&v].index()];
            let mut out = Vec::with_capacity(5);
            out.push(lp.start);
            out.push(lp.end);
            out.push(lp.body);
            if let Some(f) = lp.filter {
                out.push(f);
            }
            if let Some(d) = lp.default {
                out.push(d);
            }
            out.into_boxed_slice()
        }
        Name::Tap => node
            .tap_args
            .unwrap_or([None; 3])
            .into_iter()
            .flatten()
            .collect(),
        Name::Switch => {
            let mut out = Vec::with_capacity(node.args.len());
            if let Some((&head, arms)) = node.args.split_first() {
                out.push(head);
                for &arm in arms {
                    if !out[1..].contains(&arm) {
                        out.push(arm);
                    }
                }
            }
            out.into_boxed_slice()
        }
        _ => node.args.clone(),
    }
}

fn vreg_weight(node: &VRegNode) -> u128 {
    if node.form == Name::Absent {
        return 0;
    }
    let mult = match node.form {
        Name::Unary | Name::Binary | Name::Ternary => donder_esat::op_weight(node.tag),
        _ => 1,
    };
    donder_esat::stage_weight(stage(node.domain)) * mult
}

fn score_vreg_root(nodes: &[VRegNode], root: VReg) -> u128 {
    let mut seen = vec![false; nodes.len()];
    let mut stack = vec![root];
    let mut total = 0u128;
    while let Some(v) = stack.pop() {
        let vi = v.index();
        if seen[vi] {
            continue;
        }
        seen[vi] = true;
        let node = &nodes[vi];
        total += vreg_weight(node);
        for &child in node.deps.iter() {
            if !seen[child.index()] {
                stack.push(child);
            }
        }
    }
    total
}

struct Fnv64(u64);

impl Fnv64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
}

impl Hasher for Fnv64 {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

fn hash_slots(
    nodes: &[VRegNode],
    loops: &[Loop],
    root: VReg,
    params: &[Param],
    inputs: u32,
    bindings: &[usize],
    seed: u64,
) -> u64 {
    let mut h = Fnv64::new(seed);
    root.hash(&mut h);
    inputs.hash(&mut h);
    bindings.hash(&mut h);
    params.len().hash(&mut h);
    for p in params {
        p.ty.hash(&mut h);
        p.domain.hash(&mut h);
        p.range
            .map(|(lo, hi)| (lo.to_bits(), hi.to_bits()))
            .hash(&mut h);
    }
    loops.hash(&mut h);
    nodes.len().hash(&mut h);
    for node in nodes {
        node.form.hash(&mut h);
        node.tag.hash(&mut h);
        node.ty.hash(&mut h);
        node.domain.hash(&mut h);
        node.bounds.hash(&mut h);
        node.slot.hash(&mut h);
        node.literal.hash(&mut h);
        node.args.hash(&mut h);
        node.loops.hash(&mut h);
    }
    h.finish()
}

fn compute_fingerprint(
    nodes: &[VRegNode],
    loops: &[Loop],
    root: VReg,
    params: &[Param],
    inputs: u32,
    bindings: &[usize],
) -> u128 {
    let lo = hash_slots(
        nodes,
        loops,
        root,
        params,
        inputs,
        bindings,
        0xcbf2_9ce4_8422_2325,
    );
    let hi = hash_slots(
        nodes,
        loops,
        root,
        params,
        inputs,
        bindings,
        0x9e37_79b9_7f4a_7c15,
    );
    u128::from(lo) | (u128::from(hi) << 64)
}

fn same_at_nodes(nodes: &[VRegNode], j: VReg, k: VReg, a: VReg, b: VReg) -> bool {
    let mut memo = HashMap::new();
    same_at_nodes_rec(nodes, j, k, a, b, &mut memo)
}

fn same_at_nodes_rec(
    nodes: &[VRegNode],
    j: VReg,
    k: VReg,
    t: VReg,
    u: VReg,
    memo: &mut HashMap<(VReg, VReg), bool>,
) -> bool {
    let tn = &nodes[t.index()];
    let un = &nodes[u.index()];
    if t == u
        || (tn.term_key != SYNTHETIC_TERM_KEY && tn.term_key == un.term_key)
        || (t == j && u == k)
    {
        return true;
    }
    if let Some(&res) = memo.get(&(t, u)) {
        return res;
    }
    let res = if tn.form == un.form && tn.tag == un.tag {
        match tn.form {
            Name::Unary => same_at_nodes_rec(nodes, j, k, tn.args[0], un.args[0], memo),
            Name::Binary => {
                let (a, b) = (tn.args[0], tn.args[1]);
                let (c, d) = (un.args[0], un.args[1]);
                let direct = same_at_nodes_rec(nodes, j, k, a, c, memo)
                    && same_at_nodes_rec(nodes, j, k, b, d, memo);
                let comm = matches!(
                    tn.tag,
                    Name::Add
                        | Name::Multiply
                        | Name::Min
                        | Name::Max
                        | Name::Equal
                        | Name::NotEqual
                ) && nodes[a.index()].ty == nodes[b.index()].ty
                    && same_at_nodes_rec(nodes, j, k, a, d, memo)
                    && same_at_nodes_rec(nodes, j, k, b, c, memo);
                direct || comm
            }
            Name::Ternary | Name::Choose => {
                same_at_nodes_rec(nodes, j, k, tn.args[0], un.args[0], memo)
                    && same_at_nodes_rec(nodes, j, k, tn.args[1], un.args[1], memo)
                    && same_at_nodes_rec(nodes, j, k, tn.args[2], un.args[2], memo)
            }
            Name::Quaternary => {
                same_at_nodes_rec(nodes, j, k, tn.args[0], un.args[0], memo)
                    && same_at_nodes_rec(nodes, j, k, tn.args[1], un.args[1], memo)
                    && same_at_nodes_rec(nodes, j, k, tn.args[2], un.args[2], memo)
                    && same_at_nodes_rec(nodes, j, k, tn.args[3], un.args[3], memo)
            }
            _ => false,
        }
    } else {
        false
    };
    memo.insert((t, u), res);
    res
}

fn match_extremum_vreg(
    nodes: &[VRegNode],
    loops: &[Loop],
    owners: &HashMap<VReg, LoopId>,
    v: VReg,
) -> Option<VReg> {
    let node = &nodes[v.index()];
    if node.form != Name::Fold || node.tag != Name::First {
        return None;
    }
    let lp_id = *owners.get(&v)?;
    let lp = &loops[lp_id.index()];
    if lp.body != lp.index || lp.default.is_none() {
        return None;
    }
    let filter_v = lp.filter?;
    let filter_n = &nodes[filter_v.index()];
    if filter_n.form != Name::Binary || filter_n.tag != Name::Equal {
        return None;
    }
    let lo = node_const_int(nodes, lp.start)?;
    let hi = node_const_int(nodes, lp.end)?;
    if lo >= hi {
        return None;
    }
    let [a, b] = [filter_n.args[0], filter_n.args[1]];
    let check = |best: VReg, x: VReg| -> Option<VReg> {
        let bn = &nodes[best.index()];
        if bn.form != Name::Fold
            || !matches!(bn.tag, Name::Min | Name::Max)
            || bn.ty != Type::Float
            || bn.loops.contains(lp_id)
        {
            return None;
        }
        let k_lp_id = *owners.get(&best)?;
        let k_lp = &loops[k_lp_id.index()];
        if k_lp.filter.is_some() {
            return None;
        }
        if node_const_int(nodes, k_lp.start) != Some(lo)
            || node_const_int(nodes, k_lp.end) != Some(hi)
        {
            return None;
        }
        same_at_nodes(nodes, lp.index, k_lp.index, x, k_lp.body).then_some(best)
    };
    match (check(a, b), check(b, a)) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn finalize_slots(
    mut nodes: Vec<VRegNode>,
    owners: HashMap<VReg, LoopId>,
    loops: Vec<Loop>,
    root: VReg,
    params: &[Param],
    inputs: u32,
    bindings: &[usize],
) -> Slots {
    let mut guard_depths: Vec<u16> = vec![0; nodes.len()];
    for i in 0..nodes.len() {
        let v = VReg(i as u32);
        let gd = if nodes[i].ty == Type::Bool {
            match nodes[i].form {
                Name::Const => 0,
                Name::Choose => {
                    let a = nodes[i].args[1];
                    let b = nodes[i].args[2];
                    let mut d = 1u16;
                    if node_is_const_bool(&nodes, b, false) {
                        d = d.max((1 + guard_depths[a.index()]).min(32));
                    }
                    if node_is_const_bool(&nodes, a, false) {
                        d = d.max((1 + guard_depths[b.index()]).min(32));
                    }
                    d
                }
                _ => 1,
            }
        } else {
            0
        };
        guard_depths[i] = gd;

        let deps = cost_deps_vreg(&nodes, &loops, &owners, v);
        let extremum = match_extremum_vreg(&nodes, &loops, &owners, v);
        let group_guard = nodes[i].form == Name::Choose
            && nodes[nodes[i].args[0].index()]
                .domain
                .intersects(Domain::GROUP);
        let indicator_count = match_indicator_count_vreg(&nodes, &loops, &owners, v);
        let form = nodes[i].form;
        let tag = nodes[i].tag;
        let domain = nodes[i].domain;
        let ty = &nodes[i].ty;
        let free_len = nodes[i].free_len;
        let prefer_mask = is_barrier_node(form)
            || is_costly_node(form, tag)
            || (domain.per_pixel()
                && *ty == Type::Color
                && (is_channel_op(form, tag) || form == Name::Choose));
        let coordinate = form == Name::Unary
            && matches!(
                tag,
                Name::Floor | Name::Ceil | Name::Round | Name::IntToFloat
            )
            && domain.per_pixel()
            && free_len == 0;
        let point_map = is_scalar(ty)
            && domain.per_pixel()
            && free_len == 1
            && (matches!(form, Name::Binary | Name::Ternary | Name::Choose)
                || (form == Name::Unary && !matches!(tag, Name::GroupMin | Name::GroupMax)));
        let product_sum =
            form == Name::Fold && tag == Name::Sum && *ty == Type::Float && domain.per_pixel() && {
                let lp = &loops[owners[&v].index()];
                lp.filter.is_none()
                    && stage(nodes[lp.index.index()].domain) < 4
                    && nodes[lp.body.index()].form != Name::Tap
            };
        let strip_reduction = form == Name::Fold
            && matches!(tag, Name::Sum | Name::Min | Name::Max)
            && free_len == 0
            && {
                let lp = &loops[owners[&v].index()];
                stage(nodes[lp.index.index()].domain) < 4
                    && stage(nodes[lp.start.index()].domain) < 4
                    && stage(nodes[lp.end.index()].domain) < 4
            };
        let entries_needed = match_entries_needed_vreg(&nodes, v);
        let around_interval = match_around_interval_vreg(&nodes, &loops, &owners, v);
        let window = match_window_vreg(&nodes, &loops, &owners, v);

        let n = &mut nodes[i];
        n.deps = deps;
        n.extremum = extremum;
        n.guard_depth = gd;
        n.group_guard = group_guard;
        n.indicator_count = indicator_count;
        n.prefer_mask = prefer_mask;
        n.coordinate = coordinate;
        n.point_map = point_map;
        n.product_sum = product_sum;
        n.strip_reduction = strip_reduction;
        n.entries_needed = entries_needed;
        n.around_interval = around_interval;
        n.window = window;
    }

    let bound_params: Vec<Param> = bindings.iter().map(|&i| params[i].clone()).collect();
    let score = score_vreg_root(&nodes, root);
    let fingerprint = compute_fingerprint(&nodes, &loops, root, &bound_params, inputs, bindings);
    Slots {
        root,
        nodes: nodes.into_boxed_slice(),
        owners,
        loops,
        params: bound_params,
        bindings: bindings.into(),
        inputs,
        score,
        fingerprint,
    }
}

fn scalar_ty_from_out(out: ScalarOutput, first: &Type) -> Type {
    match out {
        ScalarOutput::Fixed(t) => t,
        ScalarOutput::First => first.clone(),
        ScalarOutput::Element => first.element_type(),
    }
}

#[derive(Hash, PartialEq, Eq)]
struct VRegKey {
    form: Name,
    tag: Name,
    slot: u32,
    literal: Option<Constant>,
    args: Box<[VReg]>,
    loops: LoopSet,
}

type MultiEnvLookup<'a> = &'a dyn Fn(Env, u32) -> (&'a Param, &'a Constant);

enum ParamSource<'a> {
    SingleEnv(&'a [Param]),
    MultiEnv {
        lookup: MultiEnvLookup<'a>,
        param_map: IndexMap<(Env, u32), u32>,
        params: Vec<Param>,
        values: Vec<Constant>,
        signals: IndexSet<Signal>,
    },
}

struct TheorySlotsBuilder<'a> {
    view: &'a TheoryExtractView<'a>,
    source: ParamSource<'a>,
    nodes: Vec<VRegNode>,
    owners: HashMap<VReg, LoopId>,
    loops: Vec<Option<Loop>>,
    intern: HashMap<VRegKey, VReg>,
    active: HashMap<Term, (LoopId, VReg)>,
    subst: HashMap<Term, VReg>,
    memo: HashMap<(Term, u32), VReg>,
    live_slots: BTreeSet<usize>,
    scope_gen: u32,
    next_scope_gen: u32,
}

impl<'a> TheorySlotsBuilder<'a> {
    fn new(view: &'a TheoryExtractView<'a>, params: &'a [Param]) -> Self {
        Self {
            view,
            source: ParamSource::SingleEnv(params),
            nodes: Vec::new(),
            owners: HashMap::new(),
            loops: Vec::new(),
            intern: HashMap::new(),
            active: HashMap::new(),
            subst: HashMap::new(),
            memo: HashMap::new(),
            live_slots: BTreeSet::new(),
            scope_gen: 2,
            next_scope_gen: 3,
        }
    }

    fn new_signal(view: &'a TheoryExtractView<'a>, lookup: MultiEnvLookup<'a>) -> Self {
        Self {
            view,
            source: ParamSource::MultiEnv {
                lookup,
                param_map: IndexMap::new(),
                params: Vec::new(),
                values: Vec::new(),
                signals: IndexSet::new(),
            },
            nodes: Vec::new(),
            owners: HashMap::new(),
            loops: Vec::new(),
            intern: HashMap::new(),
            active: HashMap::new(),
            subst: HashMap::new(),
            memo: HashMap::new(),
            live_slots: BTreeSet::new(),
            scope_gen: 2,
            next_scope_gen: 3,
        }
    }

    fn resolve_param(&mut self, env: Env, raw_slot: u32) -> (u32, Type, Domain) {
        match &mut self.source {
            ParamSource::SingleEnv(params) => {
                self.live_slots.insert(raw_slot as usize);
                let p = &params[raw_slot as usize];
                (raw_slot, p.ty.clone(), p.domain)
            }
            ParamSource::MultiEnv {
                lookup,
                param_map,
                params,
                values,
                ..
            } => {
                let cenv = self.view.theory.uf.env_.find_imm(env);
                let idx = if let Some(&existing) = param_map.get(&(cenv, raw_slot)) {
                    existing
                } else {
                    let (p, v) = lookup(cenv, raw_slot);
                    let idx = params.len() as u32;
                    params.push(p.clone());
                    values.push(v.clone());
                    param_map.insert((cenv, raw_slot), idx);
                    idx
                };
                self.live_slots.insert(idx as usize);
                let p = &params[idx as usize];
                (idx, p.ty.clone(), p.domain)
            }
        }
    }

    fn resolve_signal_port(&mut self, sig: Signal) -> u32 {
        let cs = self.view.theory.uf.signal_.find_imm(sig);
        match &mut self.source {
            ParamSource::MultiEnv { signals, .. } => {
                let (idx, _) = signals.insert_full(cs);
                idx as u32
            }
            ParamSource::SingleEnv(_) => {
                unreachable!("ReadSig/ScanSig/TapSig requires signal extraction mode")
            }
        }
    }

    fn alloc_scope(&mut self) -> u32 {
        let g = self.next_scope_gen;
        self.next_scope_gen += 1;
        g
    }

    #[allow(clippy::too_many_arguments)]
    fn push_raw(
        &mut self,
        term_key: u32,
        form: Name,
        tag: Name,
        ty: Type,
        domain: Domain,
        bounds: Band,
        slot: u32,
        literal: Option<Constant>,
        args: Box<[VReg]>,
        tap_args: Option<[Option<VReg>; 3]>,
        loops: LoopSet,
        dedup: bool,
    ) -> VReg {
        if dedup {
            let key = VRegKey {
                form,
                tag,
                slot,
                literal: literal.clone(),
                args: args.clone(),
                loops: loops.clone(),
            };
            if let Some(&existing) = self.intern.get(&key) {
                return existing;
            }
            let v = VReg(self.nodes.len() as u32);
            let free_len = loops.0.len();
            self.nodes.push(VRegNode {
                term_key,
                loops,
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
                deps: Box::new([]),
                extremum: None,
                guard_depth: 0,
                group_guard: false,
                indicator_count: false,
                prefer_mask: false,
                coordinate: false,
                point_map: false,
                product_sum: false,
                strip_reduction: false,
                entries_needed: None,
                around_interval: None,
                window: None,
            });
            self.intern.insert(key, v);
            v
        } else {
            let v = VReg(self.nodes.len() as u32);
            let free_len = loops.0.len();
            self.nodes.push(VRegNode {
                term_key,
                loops,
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
                deps: Box::new([]),
                extremum: None,
                guard_depth: 0,
                group_guard: false,
                indicator_count: false,
                prefer_mask: false,
                coordinate: false,
                point_map: false,
                product_sum: false,
                strip_reduction: false,
                entries_needed: None,
                around_interval: None,
                window: None,
            });
            v
        }
    }

    fn union_loops(&self, vs: &[VReg]) -> LoopSet {
        let mut set = BTreeSet::new();
        for &v in vs {
            set.extend(self.nodes[v.index()].loops.0.iter().copied());
        }
        LoopSet(set)
    }

    fn union_domains(&self, vs: &[VReg]) -> Domain {
        let mut d = Domain::CONSTANT;
        for &v in vs {
            d = d.union(self.nodes[v.index()].domain);
        }
        d
    }

    fn emit_const(&mut self, c: Constant) -> VReg {
        let bounds = Band::datum(&c.value);
        let ty = c.ty.clone();
        self.push_raw(
            SYNTHETIC_TERM_KEY,
            Name::Const,
            Name::Const,
            ty,
            Domain::CONSTANT,
            bounds,
            0,
            Some(c),
            Box::new([]),
            None,
            LoopSet::default(),
            true,
        )
    }

    fn emit_const_val(&mut self, value: Value) -> VReg {
        let ty = scalar::value_type(&value);
        self.emit_const(Constant { ty, value })
    }

    fn emit_unary_synth(&mut self, op: Unary, a: VReg, bounds: Band) -> VReg {
        let ty = scalar_ty_from_out(op.output(), &self.nodes[a.index()].ty);
        let (domain, loops) = match op {
            Unary::GroupMin | Unary::GroupMax => (Domain::GROUP, LoopSet::default()),
            Unary::Live => (
                self.nodes[a.index()].domain.union(Domain::TIME),
                self.nodes[a.index()].loops.clone(),
            ),
            _ => (
                self.nodes[a.index()].domain,
                self.nodes[a.index()].loops.clone(),
            ),
        };
        self.push_raw(
            SYNTHETIC_TERM_KEY,
            Name::Unary,
            Name::from(op),
            ty,
            domain,
            bounds,
            0,
            None,
            Box::new([a]),
            None,
            loops,
            true,
        )
    }

    fn emit_binary_synth(&mut self, op: Binary, mut a: VReg, mut b: VReg, bounds: Band) -> VReg {
        if matches!(
            op,
            Binary::Add
                | Binary::Multiply
                | Binary::Min
                | Binary::Max
                | Binary::Equal
                | Binary::NotEqual
        ) && a != b
            && self.nodes[a.index()].ty == self.nodes[b.index()].ty
        {
            let a_const = self.nodes[a.index()].form == Name::Const;
            let b_const = self.nodes[b.index()].form == Name::Const;
            let sa = stage(self.nodes[a.index()].domain);
            let sb = stage(self.nodes[b.index()].domain);
            if (a_const && !b_const) || sa < sb || (sa == sb && a_const == b_const && b < a) {
                std::mem::swap(&mut a, &mut b);
            }
        }
        let ty = scalar_ty_from_out(op.output(), &self.nodes[a.index()].ty);
        let domain = self.union_domains(&[a, b]);
        let loops = self.union_loops(&[a, b]);
        self.push_raw(
            SYNTHETIC_TERM_KEY,
            Name::Binary,
            Name::from(op),
            ty,
            domain,
            bounds,
            0,
            None,
            Box::new([a, b]),
            None,
            loops,
            true,
        )
    }

    fn emit_ternary_synth(&mut self, op: Ternary, a: VReg, b: VReg, c: VReg, bounds: Band) -> VReg {
        let ty = scalar_ty_from_out(op.output(), &self.nodes[a.index()].ty);
        let domain = self.union_domains(&[a, b, c]);
        let loops = self.union_loops(&[a, b, c]);
        self.push_raw(
            SYNTHETIC_TERM_KEY,
            Name::Ternary,
            Name::from(op),
            ty,
            domain,
            bounds,
            0,
            None,
            Box::new([a, b, c]),
            None,
            loops,
            true,
        )
    }

    fn emit_choose_synth(&mut self, c: VReg, a: VReg, b: VReg, bounds: Band) -> VReg {
        let ty = self.nodes[a.index()].ty.clone();
        let domain = self.union_domains(&[c, a, b]);
        let loops = self.union_loops(&[c, a, b]);
        self.push_raw(
            SYNTHETIC_TERM_KEY,
            Name::Choose,
            Name::Choose,
            ty,
            domain,
            bounds,
            0,
            None,
            Box::new([c, a, b]),
            None,
            loops,
            true,
        )
    }

    fn lookup_node(&self, t: Term, overrides: &HashMap<Term, TermEnode>) -> TermEnode {
        overrides
            .get(&t)
            .copied()
            .or_else(|| {
                self.view
                    .best
                    .get(t.0 as usize)
                    .and_then(|s| s.map(|(_, n)| n))
            })
            .unwrap_or_else(|| unreachable!("body root must be extractable"))
    }

    fn emit_term(&mut self, raw_t: Term, overrides: &HashMap<Term, TermEnode>, ov_id: u32) -> VReg {
        let t = self.view.theory.uf.term_.find_imm(raw_t);
        if let Some(&mapped) = self.subst.get(&t) {
            return mapped;
        }
        if let Some(&(_, v_idx)) = self.active.get(&t) {
            return v_idx;
        }
        let mt = self
            .view
            .meta
            .get(t.0 as usize)
            .copied()
            .unwrap_or_default();
        let memo_key = if !mt.has_any_free() && self.subst.is_empty() {
            (t, ov_id)
        } else {
            (t, self.scope_gen)
        };
        if let Some(&existing) = self.memo.get(&memo_key) {
            return existing;
        }

        let node = self.lookup_node(t, overrides);
        let pixel_signal = Domain::SIGNAL.union(Domain::PIXEL);
        let none_c = self
            .view
            .theory
            .uf
            .term_
            .find_imm(self.view.theory.global_none());

        let out = match node {
            TermEnode::Absent() => self.push_raw(
                t.0,
                Name::Absent,
                Name::Absent,
                Type::Void,
                Domain::CONSTANT,
                Band::ANY,
                0,
                None,
                Box::new([]),
                None,
                LoopSet::default(),
                true,
            ),
            TermEnode::Const(d) => {
                let c = self.view.interner.datum_value(d);
                let bounds = Band::datum(&c.value);
                let ty = c.ty.clone();
                self.push_raw(
                    t.0,
                    Name::Const,
                    Name::Const,
                    ty,
                    Domain::CONSTANT,
                    bounds,
                    0,
                    Some(c),
                    Box::new([]),
                    None,
                    LoopSet::default(),
                    true,
                )
            }
            TermEnode::Param(env, slot) => {
                let (slot_u, ty, domain) = self.resolve_param(env, slot as u32);
                self.push_raw(
                    t.0,
                    Name::Param,
                    Name::Param,
                    ty,
                    domain,
                    mt.bounds,
                    slot_u,
                    None,
                    Box::new([]),
                    None,
                    LoopSet::default(),
                    true,
                )
            }
            TermEnode::Integral(env, slot) => {
                let (slot_u, _, _) = self.resolve_param(env, slot as u32);
                self.push_raw(
                    t.0,
                    Name::Integral,
                    Name::Integral,
                    Type::Float,
                    Domain::TIME,
                    mt.bounds,
                    slot_u,
                    None,
                    Box::new([]),
                    None,
                    LoopSet::default(),
                    true,
                )
            }
            TermEnode::Context(k) => {
                let ctx = Context::from(k);
                self.push_raw(
                    t.0,
                    Name::Context,
                    k,
                    ctx.ty(),
                    ctx.domain(),
                    mt.bounds,
                    0,
                    None,
                    Box::new([]),
                    None,
                    LoopSet::default(),
                    true,
                )
            }
            TermEnode::Neighbor(_) => self.push_raw(
                t.0,
                Name::Neighbor,
                Name::Neighbor,
                Type::Color,
                Domain::SIGNAL,
                mt.bounds,
                0,
                None,
                Box::new([]),
                None,
                LoopSet::default(),
                true,
            ),
            TermEnode::Unary(k, a) => {
                let va = self.emit_term(a, overrides, ov_id);
                let op = Unary::from(k);
                let ty = scalar_ty_from_out(op.output(), &self.nodes[va.index()].ty);
                let (domain, loops) = match op {
                    Unary::GroupMin | Unary::GroupMax => (Domain::GROUP, LoopSet::default()),
                    Unary::Live => (
                        self.nodes[va.index()].domain.union(Domain::TIME),
                        self.nodes[va.index()].loops.clone(),
                    ),
                    _ => (
                        self.nodes[va.index()].domain,
                        self.nodes[va.index()].loops.clone(),
                    ),
                };
                self.push_raw(
                    t.0,
                    Name::Unary,
                    k,
                    ty,
                    domain,
                    mt.bounds,
                    0,
                    None,
                    Box::new([va]),
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::Binary(k, a, b) => {
                let mut va = self.emit_term(a, overrides, ov_id);
                let mut vb = self.emit_term(b, overrides, ov_id);
                let op = Binary::from(k);
                if matches!(
                    op,
                    Binary::Add
                        | Binary::Multiply
                        | Binary::Min
                        | Binary::Max
                        | Binary::Equal
                        | Binary::NotEqual
                ) && va != vb
                    && self.nodes[va.index()].ty == self.nodes[vb.index()].ty
                {
                    let a_const = self.nodes[va.index()].form == Name::Const;
                    let b_const = self.nodes[vb.index()].form == Name::Const;
                    let sa = stage(self.nodes[va.index()].domain);
                    let sb = stage(self.nodes[vb.index()].domain);
                    if (a_const && !b_const)
                        || sa < sb
                        || (sa == sb && a_const == b_const && vb < va)
                    {
                        std::mem::swap(&mut va, &mut vb);
                    }
                }
                let ty = scalar_ty_from_out(op.output(), &self.nodes[va.index()].ty);
                let domain = self.union_domains(&[va, vb]);
                let loops = self.union_loops(&[va, vb]);
                self.push_raw(
                    t.0,
                    Name::Binary,
                    k,
                    ty,
                    domain,
                    mt.bounds,
                    0,
                    None,
                    Box::new([va, vb]),
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::Ternary(k, a, b, c) => {
                let va = self.emit_term(a, overrides, ov_id);
                let vb = self.emit_term(b, overrides, ov_id);
                let vc = self.emit_term(c, overrides, ov_id);
                let op = Ternary::from(k);
                let ty = scalar_ty_from_out(op.output(), &self.nodes[va.index()].ty);
                let domain = self.union_domains(&[va, vb, vc]);
                let loops = self.union_loops(&[va, vb, vc]);
                self.push_raw(
                    t.0,
                    Name::Ternary,
                    k,
                    ty,
                    domain,
                    mt.bounds,
                    0,
                    None,
                    Box::new([va, vb, vc]),
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::Quaternary(k, a, b, c, d) => {
                let va = self.emit_term(a, overrides, ov_id);
                let vb = self.emit_term(b, overrides, ov_id);
                let vc = self.emit_term(c, overrides, ov_id);
                let vd = self.emit_term(d, overrides, ov_id);
                let op = Quaternary::from(k);
                let ty = scalar_ty_from_out(op.output(), &self.nodes[va.index()].ty);
                let domain = self.union_domains(&[va, vb, vc, vd]);
                let loops = self.union_loops(&[va, vb, vc, vd]);
                self.push_raw(
                    t.0,
                    Name::Quaternary,
                    k,
                    ty,
                    domain,
                    mt.bounds,
                    0,
                    None,
                    Box::new([va, vb, vc, vd]),
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::Choose(a, b, c) => {
                let va = self.emit_term(a, overrides, ov_id);
                let vb = self.emit_term(b, overrides, ov_id);
                let vc = self.emit_term(c, overrides, ov_id);
                let ty = self.nodes[vb.index()].ty.clone();
                let domain = self.union_domains(&[va, vb, vc]);
                let loops = self.union_loops(&[va, vb, vc]);
                self.push_raw(
                    t.0,
                    Name::Choose,
                    Name::Choose,
                    ty,
                    domain,
                    mt.bounds,
                    0,
                    None,
                    Box::new([va, vb, vc]),
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
                let form = if matches!(node, TermEnode::Switch(..)) {
                    Name::Switch
                } else {
                    Name::Pick
                };
                let vx = self.emit_term(x, overrides, ov_id);
                let xs_slice: Vec<Term> = self.view.theory.get_term_vec(xs).to_vec();
                let mut args = Vec::with_capacity(1 + xs_slice.len());
                args.push(vx);
                for arm in xs_slice {
                    args.push(self.emit_term(arm, overrides, ov_id));
                }
                let ty = args
                    .get(1)
                    .map_or(Type::Void, |&first| self.nodes[first.index()].ty.clone());
                let domain = self.union_domains(&args);
                let loops = self.union_loops(&args);
                self.push_raw(
                    t.0,
                    form,
                    form,
                    ty,
                    domain,
                    mt.bounds,
                    0,
                    None,
                    args.into_boxed_slice(),
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::Items(xs) => {
                let xs_slice: Vec<Term> = self.view.theory.get_term_vec(xs).to_vec();
                let mut args = Vec::with_capacity(xs_slice.len());
                for item in xs_slice {
                    args.push(self.emit_term(item, overrides, ov_id));
                }
                let elem_ty = args
                    .first()
                    .map_or(Type::Void, |&first| self.nodes[first.index()].ty.clone());
                let domain = self.union_domains(&args);
                let loops = self.union_loops(&args);
                self.push_raw(
                    t.0,
                    Name::Items,
                    Name::Items,
                    Type::array(elem_ty),
                    domain,
                    mt.bounds,
                    0,
                    None,
                    args.into_boxed_slice(),
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::Read(_, port, mode, idx) => {
                let idx_c = self.view.theory.uf.term_.find_imm(idx);
                let (args, domain, loops) = if idx_c == none_c {
                    (
                        Box::new([]) as Box<[VReg]>,
                        pixel_signal,
                        LoopSet::default(),
                    )
                } else {
                    let vi = self.emit_term(idx_c, overrides, ov_id);
                    let d = self.nodes[vi.index()].domain.union(pixel_signal);
                    let l = self.nodes[vi.index()].loops.clone();
                    (Box::new([vi]) as Box<[VReg]>, d, l)
                };
                self.push_raw(
                    t.0,
                    Name::Read,
                    mode,
                    Type::Color,
                    domain,
                    mt.bounds,
                    port as u32,
                    None,
                    args,
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::Scan(_, port, dir, decay, body) => {
                let vd = self.emit_term(decay, overrides, ov_id);
                let vb = self.emit_term(body, overrides, ov_id);
                let domain = self.union_domains(&[vd, vb]).union(pixel_signal);
                let loops = self.union_loops(&[vd, vb]);
                self.push_raw(
                    t.0,
                    Name::Scan,
                    dir,
                    Type::Color,
                    domain,
                    mt.bounds,
                    port as u32,
                    None,
                    Box::new([vd, vb]),
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::Tap(_, port, mode, idx, w, sh, val) => {
                let vi = self.emit_term(idx, overrides, ov_id);
                let opt = |this: &mut Self, raw: Term| -> Option<VReg> {
                    let c = this.view.theory.uf.term_.find_imm(raw);
                    (c != none_c).then(|| this.emit_term(c, overrides, ov_id))
                };
                let vw = opt(self, w);
                let vsh = opt(self, sh);
                let vval = opt(self, val);
                let mut args = Vec::with_capacity(4);
                args.push(vi);
                if let Some(x) = vw {
                    args.push(x);
                }
                if let Some(x) = vsh {
                    args.push(x);
                }
                if let Some(x) = vval {
                    args.push(x);
                }
                let domain = self.union_domains(&args).union(pixel_signal);
                let loops = self.union_loops(&args);
                self.push_raw(
                    t.0,
                    Name::Tap,
                    mode,
                    Type::Color,
                    domain,
                    mt.bounds,
                    port as u32,
                    None,
                    args.into_boxed_slice(),
                    Some([vw, vsh, vval]),
                    loops,
                    true,
                )
            }
            TermEnode::ReadSig(sig, mode, idx) => {
                let port = self.resolve_signal_port(sig);
                let idx_c = self.view.theory.uf.term_.find_imm(idx);
                let (args, domain, loops) = if idx_c == none_c {
                    (
                        Box::new([]) as Box<[VReg]>,
                        pixel_signal,
                        LoopSet::default(),
                    )
                } else {
                    let vi = self.emit_term(idx_c, overrides, ov_id);
                    let d = self.nodes[vi.index()].domain.union(pixel_signal);
                    let l = self.nodes[vi.index()].loops.clone();
                    (Box::new([vi]) as Box<[VReg]>, d, l)
                };
                self.push_raw(
                    t.0,
                    Name::Read,
                    mode,
                    Type::Color,
                    domain,
                    mt.bounds,
                    port,
                    None,
                    args,
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::ScanSig(sig, dir, decay, body) => {
                let port = self.resolve_signal_port(sig);
                let vd = self.emit_term(decay, overrides, ov_id);
                let vb = self.emit_term(body, overrides, ov_id);
                let domain = self.union_domains(&[vd, vb]).union(pixel_signal);
                let loops = self.union_loops(&[vd, vb]);
                self.push_raw(
                    t.0,
                    Name::Scan,
                    dir,
                    Type::Color,
                    domain,
                    mt.bounds,
                    port,
                    None,
                    Box::new([vd, vb]),
                    None,
                    loops,
                    true,
                )
            }
            TermEnode::TapSig(sig, mode, idx, w, sh, val) => {
                let port = self.resolve_signal_port(sig);
                let vi = self.emit_term(idx, overrides, ov_id);
                let opt = |this: &mut Self, raw: Term| -> Option<VReg> {
                    let c = this.view.theory.uf.term_.find_imm(raw);
                    (c != none_c).then(|| this.emit_term(c, overrides, ov_id))
                };
                let vw = opt(self, w);
                let vsh = opt(self, sh);
                let vval = opt(self, val);
                let mut args = Vec::with_capacity(4);
                args.push(vi);
                if let Some(x) = vw {
                    args.push(x);
                }
                if let Some(x) = vsh {
                    args.push(x);
                }
                if let Some(x) = vval {
                    args.push(x);
                }
                let domain = self.union_domains(&args).union(pixel_signal);
                let loops = self.union_loops(&args);
                self.push_raw(
                    t.0,
                    Name::Tap,
                    mode,
                    Type::Color,
                    domain,
                    mt.bounds,
                    port,
                    None,
                    args.into_boxed_slice(),
                    Some([vw, vsh, vval]),
                    loops,
                    true,
                )
            }
            TermEnode::Index(_, _, lo, hi, shared, _) => {
                let vlo = self.emit_term(lo, overrides, ov_id);
                let vhi = self.emit_term(hi, overrides, ov_id);
                let domain = if shared {
                    Domain::CONSTANT
                } else {
                    self.union_domains(&[vlo, vhi])
                };
                let loops = self.union_loops(&[vlo, vhi]);
                self.push_raw(
                    t.0,
                    Name::Binder,
                    Name::Binder,
                    Type::Int,
                    domain,
                    mt.bounds,
                    0,
                    None,
                    Box::new([vlo, vhi]),
                    None,
                    loops,
                    false,
                )
            }
            TermEnode::Fold(reducer_name, idx, body, filter, default)
            | TermEnode::GuardedFold(reducer_name, idx, body, filter, default, _) => {
                let idx_c = self.view.theory.uf.term_.find_imm(idx);
                let TermEnode::Index(_, _, lo, hi, shared, limit) =
                    self.lookup_node(idx_c, overrides)
                else {
                    unreachable!("fold index must be Index");
                };
                let idx_mt = self
                    .view
                    .meta
                    .get(idx_c.0 as usize)
                    .copied()
                    .unwrap_or_default();
                let vlo = self.emit_term(lo, overrides, ov_id);
                let vhi = self.emit_term(hi, overrides, ov_id);
                let lp_id = LoopId(self.loops.len() as u32);
                self.loops.push(None);

                let idx_domain = if shared {
                    Domain::CONSTANT
                } else {
                    self.union_domains(&[vlo, vhi])
                };
                let mut idx_loops = self.union_loops(&[vlo, vhi]);
                idx_loops.0.insert(lp_id);
                let v_idx = self.push_raw(
                    idx_c.0,
                    Name::Binder,
                    Name::Binder,
                    Type::Int,
                    idx_domain,
                    idx_mt.bounds,
                    0,
                    None,
                    Box::new([vlo, vhi]),
                    None,
                    idx_loops,
                    false,
                );

                let prev_gen = self.scope_gen;
                self.scope_gen = self.alloc_scope();
                assert!(
                    self.active.insert(idx_c, (lp_id, v_idx)).is_none(),
                    "captured loop index"
                );
                let v_body = self.emit_term(body, overrides, ov_id);
                let filter_c = self.view.theory.uf.term_.find_imm(filter);
                let v_filter =
                    (filter_c != none_c).then(|| self.emit_term(filter_c, overrides, ov_id));
                let default_c = self.view.theory.uf.term_.find_imm(default);
                let v_default =
                    (default_c != none_c).then(|| self.emit_term(default_c, overrides, ov_id));
                self.active.remove(&idx_c);
                self.scope_gen = prev_gen;

                let reducer = Reducer::from(reducer_name);
                let ty = match reducer {
                    Reducer::Table | Reducer::RunningSum => {
                        Type::array(self.nodes[v_body.index()].ty.clone())
                    }
                    _ => self.nodes[v_body.index()].ty.clone(),
                };
                let mut all_children = vec![vlo, vhi, v_body];
                if let Some(f) = v_filter {
                    all_children.push(f);
                }
                if let Some(d) = v_default {
                    all_children.push(d);
                }
                let fold_domain = self.union_domains(&all_children);
                let mut fold_loops = self.union_loops(&all_children);
                fold_loops.0.remove(&lp_id);

                let mut fold_args = vec![v_idx, v_body];
                if let Some(f) = v_filter {
                    fold_args.push(f);
                }
                if let Some(d) = v_default {
                    fold_args.push(d);
                }
                let count = Band::cardinality(
                    self.nodes[vlo.index()].bounds,
                    self.nodes[vhi.index()].bounds,
                );
                let max_span = (limit as u32).min(count.upper_int());
                let v_fold = self.push_raw(
                    t.0,
                    Name::Fold,
                    reducer_name,
                    ty,
                    fold_domain,
                    mt.bounds,
                    0,
                    None,
                    fold_args.into_boxed_slice(),
                    None,
                    fold_loops,
                    false,
                );
                self.loops[lp_id.index()] = Some(Loop {
                    reducer,
                    start: vlo,
                    end: vhi,
                    index: v_idx,
                    body: v_body,
                    filter: v_filter,
                    default: v_default,
                    max_span,
                    shared,
                });
                self.owners.insert(v_fold, lp_id);
                v_fold
            }
            TermEnode::PackedFold(reducer_name, idx, body, test, rest, negated) => {
                let idx_c = self.view.theory.uf.term_.find_imm(idx);
                let TermEnode::Index(_, _, lo_t, hi_t, _, _) = self.lookup_node(idx_c, overrides)
                else {
                    unreachable!("PackedFold index must be Index");
                };
                let idx_mt = self
                    .view
                    .meta
                    .get(idx_c.0 as usize)
                    .copied()
                    .unwrap_or_default();
                let v_lo = self.emit_term(lo_t, overrides, ov_id);
                let v_hi = self.emit_term(hi_t, overrides, ov_id);
                let lo = node_const_int(&self.nodes, v_lo)
                    .unwrap_or_else(|| unreachable!("PackedFold start must be int const"));
                let hi = node_const_int(&self.nodes, v_hi)
                    .unwrap_or_else(|| unreachable!("PackedFold end must be int const"));
                let n = (i64::from(hi) - i64::from(lo)) as u32;

                // 1. Prefix RunningSum of 0.0/1.0 indicator over `old_index`.
                let lp_prefix = LoopId(self.loops.len() as u32);
                self.loops.push(None);
                let mut old_idx_loops = self.union_loops(&[v_lo, v_hi]);
                old_idx_loops.0.insert(lp_prefix);
                let v_old_idx = self.push_raw(
                    idx_c.0,
                    Name::Binder,
                    Name::Binder,
                    Type::Int,
                    self.union_domains(&[v_lo, v_hi]),
                    idx_mt.bounds,
                    0,
                    None,
                    Box::new([v_lo, v_hi]),
                    None,
                    old_idx_loops,
                    false,
                );
                let prev_gen = self.scope_gen;
                self.scope_gen = self.alloc_scope();
                assert!(
                    self.active.insert(idx_c, (lp_prefix, v_old_idx)).is_none(),
                    "captured loop index"
                );
                let v_test = self.emit_term(test, overrides, ov_id);
                let v_zero = self.emit_const_val(Value::Float(0.0));
                let v_one = self.emit_const_val(Value::Float(1.0));
                let (yes_b, no_b) = if negated {
                    (v_zero, v_one)
                } else {
                    (v_one, v_zero)
                };
                let v_bit =
                    self.emit_choose_synth(v_test, yes_b, no_b, Band::scalar(0.0, 1.0, false));
                self.active.remove(&idx_c);
                self.scope_gen = prev_gen;

                let prefix_dom = self.union_domains(&[v_lo, v_hi, v_bit]);
                let mut prefix_loops = self.union_loops(&[v_lo, v_hi, v_bit]);
                prefix_loops.0.remove(&lp_prefix);
                let prefix_bounds = Band::list_range(
                    Band::datum(&Value::Int(n as i32 + 1)),
                    Band::scalar(0.0, f64::from(n), false),
                );
                let v_prefix = self.push_raw(
                    SYNTHETIC_TERM_KEY,
                    Name::Fold,
                    Name::RunningSum,
                    Type::array(Type::Float),
                    prefix_dom,
                    prefix_bounds,
                    0,
                    None,
                    Box::new([v_old_idx, v_bit]),
                    None,
                    prefix_loops,
                    false,
                );
                self.loops[lp_prefix.index()] = Some(Loop {
                    reducer: Reducer::RunningSum,
                    start: v_lo,
                    end: v_hi,
                    index: v_old_idx,
                    body: v_bit,
                    filter: None,
                    default: None,
                    max_span: n,
                    shared: false,
                });
                self.owners.insert(v_prefix, lp_prefix);

                // 2. Count = FloatToInt(Entry(prefix, n)).
                let v_n = self.emit_const_val(Value::Int(n as i32));
                let count_bounds = Band::scalar(0.0, f64::from(n), false);
                let v_entry = self.emit_binary_synth(Binary::Entry, v_prefix, v_n, count_bounds);
                let v_count = self.emit_unary_synth(Unary::FloatToInt, v_entry, count_bounds);

                // 3. Outer packed Fold over `accepted in 0..count`.
                let lp_outer = LoopId(self.loops.len() as u32);
                self.loops.push(None);
                let v_iz = self.emit_const_val(Value::Int(0));
                let v_io = self.emit_const_val(Value::Int(1));
                let acc_bounds = Band::half_open(Band::datum(&Value::Int(0)), count_bounds);
                let mut acc_loops = self.union_loops(&[v_iz, v_count]);
                acc_loops.0.insert(lp_outer);
                let v_acc = self.push_raw(
                    SYNTHETIC_TERM_KEY,
                    Name::Binder,
                    Name::Binder,
                    Type::Int,
                    self.union_domains(&[v_iz, v_count]),
                    acc_bounds,
                    0,
                    None,
                    Box::new([v_iz, v_count]),
                    None,
                    acc_loops,
                    false,
                );
                let v_acc_f = self.emit_unary_synth(Unary::IntToFloat, v_acc, acc_bounds);
                let pos_bounds = Band::scalar(1.0, f64::from(n), false);
                let v_pos =
                    self.emit_ternary_synth(Ternary::Partition, v_prefix, v_n, v_acc_f, pos_bounds);
                let pos_m1_bounds = Band::scalar(0.0, f64::from(n.saturating_sub(1)), false);
                let v_pos_m1 = self.emit_binary_synth(Binary::Subtract, v_pos, v_io, pos_m1_bounds);
                let orig_bounds =
                    Band::half_open(Band::datum(&Value::Int(lo)), Band::datum(&Value::Int(hi)));
                let v_orig = if lo == 0 {
                    v_pos_m1
                } else {
                    self.emit_binary_synth(Binary::Add, v_lo, v_pos_m1, orig_bounds)
                };

                let prev_gen2 = self.scope_gen;
                self.scope_gen = self.alloc_scope();
                let prev_sub = self.subst.insert(idx_c, v_orig);
                let v_body = self.emit_term(body, overrides, ov_id);
                let rest_c = self.view.theory.uf.term_.find_imm(rest);
                let v_rest = (rest_c != none_c).then(|| self.emit_term(rest_c, overrides, ov_id));
                match prev_sub {
                    Some(prev) => {
                        self.subst.insert(idx_c, prev);
                    }
                    None => {
                        self.subst.remove(&idx_c);
                    }
                }
                self.scope_gen = prev_gen2;

                let reducer = Reducer::from(reducer_name);
                let ty = match reducer {
                    Reducer::Table | Reducer::RunningSum => {
                        Type::array(self.nodes[v_body.index()].ty.clone())
                    }
                    _ => self.nodes[v_body.index()].ty.clone(),
                };
                let mut all_children = vec![v_iz, v_count, v_body];
                if let Some(r) = v_rest {
                    all_children.push(r);
                }
                let fold_domain = self.union_domains(&all_children);
                let mut fold_loops = self.union_loops(&all_children);
                fold_loops.0.remove(&lp_outer);
                let mut fold_args = vec![v_acc, v_body];
                if let Some(r) = v_rest {
                    fold_args.push(r);
                }
                let v_fold = self.push_raw(
                    SYNTHETIC_TERM_KEY,
                    Name::Fold,
                    reducer_name,
                    ty,
                    fold_domain,
                    mt.bounds,
                    0,
                    None,
                    fold_args.into_boxed_slice(),
                    None,
                    fold_loops,
                    false,
                );
                self.loops[lp_outer.index()] = Some(Loop {
                    reducer,
                    start: v_iz,
                    end: v_count,
                    index: v_acc,
                    body: v_body,
                    filter: v_rest,
                    default: None,
                    max_span: n,
                    shared: false,
                });
                self.owners.insert(v_fold, lp_outer);
                v_fold
            }
        };

        self.memo.insert(memo_key, out);
        out
    }
}

impl Slots {
    pub(crate) fn view(&self) -> Registers<'_> {
        Registers { slots: self }
    }

    pub(crate) fn set_bindings(&mut self, params: &[Param], bindings: &[usize]) {
        self.params = bindings.iter().map(|&i| params[i].clone()).collect();
        self.bindings = bindings.into();
        self.fingerprint = compute_fingerprint(
            &self.nodes,
            &self.loops,
            self.root,
            &self.params,
            self.inputs,
            &self.bindings,
        );
    }

    /// Build operator [`Slots`] directly from a unified `Signal` + `Term` [`Theory`],
    /// dynamically assigning positional port indices `0..` for surviving input `Signal`s
    /// and flat parameter slots `0..` across fused `Env`s.
    pub(crate) fn assign_from_signal_theory<'a>(
        view: &'a TheoryExtractView<'a>,
        root: Term,
        overrides: &HashMap<Term, TermEnode>,
        guard: Option<&Stage1Guard<'_>>,
        lookup: &'a dyn Fn(Env, u32) -> (&'a Param, &'a Constant),
    ) -> SignalSlots {
        let mut builder = TheorySlotsBuilder::new_signal(view, lookup);
        let base_v = builder.emit_term(root, overrides, 0);
        let root_v = if let Some(g) = guard {
            let g_v = builder.emit_term(g.guard, g.fast_overrides, 1);
            let val_v = builder.emit_term(g.val, g.fast_overrides, 1);
            let fast_v = builder.emit_term(g.fast, g.fast_overrides, 1);
            let cond_v = builder.emit_binary_synth(Binary::Equal, g_v, val_v, Band::ANY);
            let bounds = builder.nodes[fast_v.index()]
                .bounds
                .union(builder.nodes[base_v.index()].bounds);
            builder.emit_choose_synth(cond_v, fast_v, base_v, bounds)
        } else {
            base_v
        };
        let loops: Vec<Loop> = builder
            .loops
            .into_iter()
            .map(|v| v.unwrap_or_else(|| unreachable!("unfinished fold")))
            .collect();
        let ParamSource::MultiEnv {
            params,
            values,
            signals,
            ..
        } = builder.source
        else {
            unreachable!("expected MultiEnv param source");
        };
        let inputs: Vec<Signal> = signals.into_iter().collect();
        let bindings: Vec<usize> = (0..params.len()).collect();
        let slots = finalize_slots(
            builder.nodes,
            builder.owners,
            loops,
            root_v,
            &params,
            inputs.len() as u32,
            &bindings,
        );
        SignalSlots {
            slots,
            inputs,
            values,
        }
    }

    /// Build [`Slots`] directly from a saturated `donder-esat` [`Theory`] without
    /// reconstructing back into `ir::Arena`, returning `(slots, live_param_slots)`.
    pub(crate) fn assign_from_theory(
        view: &TheoryExtractView<'_>,
        root: Term,
        overrides: &HashMap<Term, TermEnode>,
        guard: Option<&Stage1Guard<'_>>,
        params: &[Param],
        inputs: u32,
        bindings: &[usize],
    ) -> (Self, BTreeSet<usize>) {
        let mut builder = TheorySlotsBuilder::new(view, params);
        let base_v = builder.emit_term(root, overrides, 0);
        let root_v = if let Some(g) = guard {
            let g_v = builder.emit_term(g.guard, g.fast_overrides, 1);
            let val_v = builder.emit_term(g.val, g.fast_overrides, 1);
            let fast_v = builder.emit_term(g.fast, g.fast_overrides, 1);
            let cond_v = builder.emit_binary_synth(Binary::Equal, g_v, val_v, Band::ANY);
            let bounds = builder.nodes[fast_v.index()]
                .bounds
                .union(builder.nodes[base_v.index()].bounds);
            builder.emit_choose_synth(cond_v, fast_v, base_v, bounds)
        } else {
            base_v
        };
        let loops: Vec<Loop> = builder
            .loops
            .into_iter()
            .map(|v| v.unwrap_or_else(|| unreachable!("unfinished fold")))
            .collect();
        let live = builder.live_slots;
        let slots = finalize_slots(
            builder.nodes,
            builder.owners,
            loops,
            root_v,
            params,
            inputs,
            bindings,
        );
        (slots, live)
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
            let tap_args = None;

            nodes.push(VRegNode {
                term_key: t.0,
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
                deps: Box::new([]),
                extremum: None,
                guard_depth: 0,
                group_guard: false,
                indicator_count: false,
                prefer_mask: false,
                coordinate: false,
                point_map: false,
                product_sum: false,
                strip_reduction: false,
                entries_needed: None,
                around_interval: None,
                window: None,
            });
        }

        let loops: Vec<Loop> = loops
            .into_iter()
            .map(|v| v.unwrap_or_else(|| unreachable!("unfinished fold")))
            .collect();
        finalize_slots(
            nodes,
            owners,
            loops,
            numbers[&(root, None)],
            params,
            inputs,
            bindings,
        )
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

    // --- Typed instruction-selection & region facts ---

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
        if !self.domain(n).per_pixel() || self.info(n).ty != Type::Float {
            return None;
        }
        let (Binary::Add | Binary::Subtract, p, y) = self.binary(n)? else {
            return None;
        };
        let [x, a] = self.uniform_product(p)?;
        Some([p, y, x, a])
    }

    pub(crate) fn scaled_right(&self, n: VReg) -> Option<[VReg; 4]> {
        if !self.domain(n).per_pixel() || self.info(n).ty != Type::Float {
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
        same_at_nodes(&self.slots.nodes, j, k, a, b)
    }
}
