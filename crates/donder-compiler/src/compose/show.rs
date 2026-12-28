//! Unified show-level `Signal` + `Term` equality saturation and in-e-graph
//! `ReadSig` operator/mix fusion over `donder-esat`.
//!
//! Imports the show's signal DAG (`Black`, `Layer`, `Mix`, `Operator`) and all
//! operator `Term` bodies directly into ONE `oatlog` `Theory`, replacing port
//! indices with `ReadSig(Signal, Name, Term)` / `ScanSig` / `TapSig`. Confluent
//! `Signal` rules, `ReadSig($sig_black) -> $black`, `SigOp` black/bypass
//! collapses, `Term` equality saturation, and non-subsuming `FuseTarget`
//! `Op(Op)` / `Op(Mix)` fusion all run inside the same `Theory`. Both unfused
//! and fused operator witnesses are extracted directly to VM [`Slots`] without
//! reconstructing back into `ir::Arena`, and the settled operator graph is
//! memoized on [`Database`] across unchanged and clip-only incremental compiles.
use crate::{
    Compiler,
    database::Database,
    ir::{
        Arena, EnvId, Op, TermId,
        bind::{self, BoundCall},
    },
    optimize::{
        Name,
        dag_extract::{DagScratch, ExtractionState},
        search::{self, PortProbe},
    },
    show::{Id, ShowNode},
    vm::{Choice, SignalSlots, Slots, Stage1Guard, TheoryExtractView, candidates::place_slots},
};
use donder_esat::{
    engine::{Env, SearchInterner, Signal, Term, TermEnode, TermMeta, Theory, is_varying_domain},
    runtime::{EclassProvider, Relation},
    stage,
};
use donder_language::{
    Shared,
    ir::{Constant, Domain, Param},
    surface::DeclarationKind,
    values::{Color, Type, Value},
};
use donder_runtime::builder::PortBlack;
use indexmap::IndexSet;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const MAX_FUSIONS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PlacementKey {
    target: Option<u32>,
    pixel_count: Option<i32>,
    duration_bits: Option<u32>,
    kind: DeclarationKind,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum SigKeyNode {
    Black,
    Layer(usize),
    Mix(Box<[usize]>),
    Op {
        root: TermId,
        env: EnvId,
        frame: Box<[Constant]>,
        site: PlacementKey,
        inputs: Box<[usize]>,
    },
}

/// Canonical structural key of a show's operator signal DAG, independent of
/// clip edits inside layers.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct SignalDagKey {
    nodes: Box<[SigKeyNode]>,
}

#[derive(Clone)]
struct CachedOpWitness {
    site: PlacementKey,
    dark: Option<Color>,
    black_ports: Box<[PortBlack]>,
    finite_nonneg: bool,
    values: Arc<[Constant]>,
    inputs: Box<[usize]>,
    choices: Box<[Shared<Choice>]>,
}

#[derive(Clone)]
struct CachedClass {
    layers: Box<[usize]>,
    mixes: Box<[(usize, usize)]>,
    ops: Box<[CachedOpWitness]>,
}

/// Memoized saturated & placed operator signal DAG replayed on cache hits.
#[derive(Clone)]
pub(crate) struct CachedSignalGraph {
    classes: Box<[CachedClass]>,
    root_class: usize,
    black_class: usize,
    /// Maps each index in `SignalDagKey::nodes` to its canonical class index in `classes`.
    orig_to_class: Box<[usize]>,
    fusion_count: u32,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct OpInternKey {
    root: TermId,
    env: EnvId,
    values: Box<[Constant]>,
    inputs: Box<[Signal]>,
    site: Id,
    finite_nonneg: bool,
}

struct OpEntry {
    sig: Signal,
    site: Id,
    body_gen: Term,
    body_spec: Term,
    has_distinct_spec: bool,
    finite_nonneg: bool,
}

struct ExtractedOpWitness {
    site: Id,
    finite_nonneg: bool,
    signal_slots: SignalSlots,
    dark: Option<Color>,
    black_ports: Box<[PortBlack]>,
}

struct SignalSession {
    layers: IndexSet<Id>,
    op_intern: HashMap<OpInternKey, Signal>,
    ops: Vec<OpEntry>,
    env_bindings: HashMap<Env, Vec<(Param, Constant)>>,
    next_op_env: i64,
    next_scope: u32,
}

impl SignalSession {
    fn new() -> Self {
        Self {
            layers: IndexSet::new(),
            op_intern: HashMap::new(),
            ops: Vec::new(),
            env_bindings: HashMap::new(),
            next_op_env: 0,
            next_scope: 0,
        }
    }

    fn is_sig_nonneg(theory: &Theory, s: Signal) -> bool {
        let cs = theory.uf.signal_.find_imm(s);
        theory
            .sig_nonneg_
            .iter_all()
            .any(|(x,)| theory.uf.signal_.find_imm(x) == cs)
    }

    fn intern_mix(&mut self, theory: &mut Theory, a: Signal, b: Signal) -> Signal {
        let black = theory.find(theory.global_sig_black());
        let fa = theory.find(a);
        let fb = theory.find(b);
        if fa == black {
            return fb;
        }
        if fb == black || fa == fb {
            return fa;
        }
        let s = theory.make();
        theory.insert_sig_mix((fa, fb, s));
        s
    }

    fn intern_layer(&mut self, theory: &mut Theory, layer_id: Id) -> Signal {
        let (idx, _) = self.layers.insert_full(layer_id);
        let s = theory.make();
        theory.insert_sig_layer((idx as i64, s));
        s
    }

    fn max_scope_span(arena: &Arena, root: TermId) -> u32 {
        let mut visited = HashSet::new();
        let mut stack = vec![root];
        let mut max_plus_one = 0u32;
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            match arena.op(id) {
                Op::Index {
                    scope, start, end, ..
                } => {
                    max_plus_one = max_plus_one.max(scope.saturating_add(1));
                    stack.push(*start);
                    stack.push(*end);
                }
                Op::Absent
                | Op::Const(_)
                | Op::Param(..)
                | Op::Integral(..)
                | Op::Context(_)
                | Op::Neighbor(_) => {}
                Op::Unary(_, a) | Op::Read { index: a, .. } => stack.push(*a),
                Op::Binary(_, a, b)
                | Op::Scan {
                    decay: a, body: b, ..
                } => {
                    stack.push(*a);
                    stack.push(*b);
                }
                Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => {
                    stack.push(*a);
                    stack.push(*b);
                    stack.push(*c);
                }
                Op::Quaternary(_, a, b, c, d)
                | Op::Fold {
                    index: a,
                    body: b,
                    filter: c,
                    default: d,
                    ..
                } => {
                    stack.push(*a);
                    stack.push(*b);
                    stack.push(*c);
                    stack.push(*d);
                }
                Op::Switch(i, xs) | Op::Pick(i, xs) => {
                    stack.push(*i);
                    stack.extend_from_slice(xs);
                }
                Op::Items(xs) => stack.extend_from_slice(xs),
            }
        }
        max_plus_one
    }

    fn insert_op(
        &mut self,
        db: &mut Database,
        theory: &mut Theory,
        interner: &mut SearchInterner,
        call: &BoundCall,
        site: Id,
        raw_inputs: &[Signal],
    ) -> Signal {
        theory.canonicalize(interner);
        let sig_black = theory.find(theory.global_sig_black());
        let mut first_seen: HashMap<Signal, i32> = HashMap::new();
        let mut labels: Vec<i32> = Vec::with_capacity(raw_inputs.len());
        let mut canon_inputs: Vec<Signal> = Vec::with_capacity(raw_inputs.len());
        for (i, &raw) in raw_inputs.iter().enumerate() {
            let x = theory.find(raw);
            canon_inputs.push(x);
            if x == sig_black {
                labels.push(-1);
            } else if let Some(&pos) = first_seen.get(&x) {
                labels.push(pos);
            } else {
                first_seen.insert(x, i as i32);
                labels.push(i as i32);
            }
        }

        let (compacted, live_ports) = bind::connect(&mut db.arena, call, &labels);
        let ys: Vec<Signal> = live_ports.into_iter().map(|p| canon_inputs[p]).collect();

        if let Some(resp) = bind::response(&db.arena, &compacted) {
            return if resp < 0 {
                sig_black
            } else {
                ys[resp as usize]
            };
        }

        let inputs_nonneg = ys.iter().all(|&y| Self::is_sig_nonneg(theory, y));
        let pkg = bind::package(&mut db.arena, &compacted, &mut db.bind_cache);

        let intern_key = OpInternKey {
            root: pkg.root,
            env: pkg.env,
            values: pkg.values.clone().into_boxed_slice(),
            inputs: ys.clone().into_boxed_slice(),
            site,
            finite_nonneg: inputs_nonneg,
        };
        if let Some(&existing) = self.op_intern.get(&intern_key) {
            return theory.find(existing);
        }

        let op_env = theory.make();
        let env_idx = self.next_op_env;
        self.next_op_env += 1;
        theory.insert_body_env((env_idx, op_env));
        interner.set_env_finite_nonneg(op_env.0, inputs_nonneg);

        let mut env_pairs: Vec<(Param, Constant)> = Vec::with_capacity(pkg.values.len());
        let mut has_bakeable_scalar = false;
        for (slot, val) in pkg.values.iter().enumerate() {
            let pk = db.arena.param_key(pkg.env, slot as u32);
            let ty_id = interner.intern_ty(&pk.ty);
            interner.register_param(
                op_env.0,
                slot as u32,
                ty_id,
                stage(pk.domain),
                is_varying_domain(pk.domain),
                pk.bounds,
            );
            if pk.domain == Domain::PARAM {
                match (&pk.ty, &val.value) {
                    (Type::Int, Value::Int(_)) => has_bakeable_scalar = true,
                    (Type::Float, Value::Float(f)) if f.is_finite() => has_bakeable_scalar = true,
                    _ => {}
                }
            }
            let b = pk.bounds.whole();
            let param = Param {
                ty: pk.ty.clone(),
                domain: pk.domain,
                range: b.is_finite().then_some((b.min, b.max)),
            };
            env_pairs.push((param, val.clone()));
        }
        self.env_bindings.insert(op_env, env_pairs);

        let scope_offset = self.next_scope;
        self.next_scope = self
            .next_scope
            .saturating_add(Self::max_scope_span(&db.arena, pkg.root));

        let body_gen = search::export_term_signal(
            &db.arena,
            pkg.root,
            op_env,
            &ys,
            scope_offset,
            None,
            theory,
            interner,
        );
        let body_spec = if has_bakeable_scalar {
            search::export_term_signal(
                &db.arena,
                pkg.root,
                op_env,
                &ys,
                scope_offset,
                Some(&pkg.values),
                theory,
                interner,
            )
        } else {
            body_gen
        };

        let op_id = self.ops.len();
        let s = theory.make();
        theory.insert_sig_op((op_id as i64, body_spec, s));
        self.ops.push(OpEntry {
            sig: s,
            site,
            body_gen,
            body_spec,
            has_distinct_spec: has_bakeable_scalar,
            finite_nonneg: inputs_nonneg,
        });
        self.op_intern.insert(intern_key, s);
        theory.canonicalize(interner);
        s
    }
}

/// Collect canonical live `Signal` classes, layers, mixes, and `SigOp`s reachable
/// from `root_c`.
struct LiveSignals {
    layers: HashMap<Signal, Vec<usize>>,
    mixes: HashMap<Signal, Vec<(Signal, Signal)>>,
    ops: HashMap<Signal, Vec<usize>>,
    live_op_ids: Vec<usize>,
}

impl LiveSignals {
    fn collect(theory: &Theory, root: Signal) -> Self {
        let uf = &theory.uf.signal_;
        let sig_black = uf.find_imm(theory.global_sig_black());

        let mut all_layers: HashMap<Signal, Vec<usize>> = HashMap::new();
        let mut seen_layer: HashSet<(Signal, usize)> = HashSet::new();
        for (idx, s) in theory.sig_layer_.iter_all() {
            let cs = uf.find_imm(s);
            if cs != sig_black && seen_layer.insert((cs, idx as usize)) {
                all_layers.entry(cs).or_default().push(idx as usize);
            }
        }

        let mut all_mixes: HashMap<Signal, Vec<(Signal, Signal)>> = HashMap::new();
        let mut seen_mix: HashSet<(Signal, Signal, Signal)> = HashSet::new();
        for (a, b, s) in theory.sig_mix_.iter_all() {
            let cs = uf.find_imm(s);
            let fa = uf.find_imm(a);
            let fb = uf.find_imm(b);
            if cs == sig_black || fa == sig_black || fb == sig_black || fa == cs || fb == cs {
                continue;
            }
            let (lo, hi) = if fa <= fb { (fa, fb) } else { (fb, fa) };
            if seen_mix.insert((cs, lo, hi)) {
                all_mixes.entry(cs).or_default().push((lo, hi));
            }
        }

        let mut all_ops: HashMap<Signal, Vec<(usize, Term)>> = HashMap::new();
        let mut seen_op: HashSet<(Signal, usize)> = HashSet::new();
        for (op_id, body, s) in theory.sig_op_.iter_all() {
            let cs = uf.find_imm(s);
            if cs == sig_black {
                continue;
            }
            if seen_op.insert((cs, op_id as usize)) {
                all_ops
                    .entry(cs)
                    .or_default()
                    .push((op_id as usize, theory.uf.term_.find_imm(body)));
            }
        }

        let num_terms = theory.uf.term_.len();
        let mut enodes: Vec<Vec<TermEnode>> = vec![Vec::new(); num_terms];
        theory.for_each_term_enode(|t, node| {
            let ct = theory.uf.term_.find_imm(t);
            enodes[ct.0 as usize].push(node);
        });

        let root_c = uf.find_imm(root);
        let mut reachable: HashSet<Signal> = HashSet::new();
        let mut stack = vec![root_c];
        let mut visited_terms: HashSet<Term> = HashSet::new();
        let mut term_stack: Vec<Term> = Vec::new();
        while let Some(c) = stack.pop() {
            if c == sig_black || !reachable.insert(c) {
                continue;
            }
            if let Some(ms) = all_mixes.get(&c) {
                for &(a, b) in ms {
                    stack.push(a);
                    stack.push(b);
                }
            }
            if let Some(ops) = all_ops.get(&c) {
                for &(_, body) in ops {
                    visited_terms.clear();
                    term_stack.clear();
                    term_stack.push(body);
                    while let Some(t) = term_stack.pop() {
                        let ct = theory.uf.term_.find_imm(t);
                        if !visited_terms.insert(ct) {
                            continue;
                        }
                        for &node in &enodes[ct.0 as usize] {
                            match node {
                                TermEnode::ReadSig(src, _, idx) => {
                                    let sc = uf.find_imm(src);
                                    if sc != sig_black {
                                        stack.push(sc);
                                    }
                                    term_stack.push(idx);
                                }
                                TermEnode::ScanSig(src, _, a, b) => {
                                    let sc = uf.find_imm(src);
                                    if sc != sig_black {
                                        stack.push(sc);
                                    }
                                    term_stack.push(a);
                                    term_stack.push(b);
                                }
                                TermEnode::TapSig(src, _, idx, w, sh, val) => {
                                    let sc = uf.find_imm(src);
                                    if sc != sig_black {
                                        stack.push(sc);
                                    }
                                    term_stack.push(idx);
                                    term_stack.push(w);
                                    term_stack.push(sh);
                                    term_stack.push(val);
                                }
                                TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) => {
                                    term_stack.push(a);
                                }
                                TermEnode::Binary(_, a, b)
                                | TermEnode::Index(_, _, a, b, _, _)
                                | TermEnode::Scan(_, _, _, a, b) => {
                                    term_stack.push(a);
                                    term_stack.push(b);
                                }
                                TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
                                    term_stack.push(a);
                                    term_stack.push(b);
                                    term_stack.push(c);
                                }
                                TermEnode::Quaternary(_, a, b, c, d)
                                | TermEnode::Fold(_, a, b, c, d)
                                | TermEnode::GuardedFold(_, a, b, c, d, _)
                                | TermEnode::PackedFold(_, a, b, c, d, _)
                                | TermEnode::Tap(_, _, _, a, b, c, d) => {
                                    term_stack.push(a);
                                    term_stack.push(b);
                                    term_stack.push(c);
                                    term_stack.push(d);
                                }
                                TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
                                    term_stack.push(x);
                                    term_stack.extend_from_slice(theory.get_term_vec(xs));
                                }
                                TermEnode::Items(xs) => {
                                    term_stack.extend_from_slice(theory.get_term_vec(xs));
                                }
                                TermEnode::Absent()
                                | TermEnode::Const(_)
                                | TermEnode::Param(..)
                                | TermEnode::Integral(..)
                                | TermEnode::Context(_)
                                | TermEnode::Neighbor(_) => {}
                            }
                        }
                    }
                }
            }
        }

        let mut layers: HashMap<Signal, Vec<usize>> = HashMap::new();
        let mut mixes: HashMap<Signal, Vec<(Signal, Signal)>> = HashMap::new();
        let mut ops: HashMap<Signal, Vec<usize>> = HashMap::new();
        let mut live_op_ids: Vec<usize> = Vec::new();
        for c in reachable {
            if let Some(ls) = all_layers.remove(&c) {
                layers.insert(c, ls);
            }
            if let Some(ms) = all_mixes.remove(&c) {
                mixes.insert(c, ms);
            }
            if let Some(os) = all_ops.remove(&c) {
                let mut ids: Vec<usize> = os.into_iter().map(|(id, _)| id).collect();
                ids.sort_unstable();
                live_op_ids.extend_from_slice(&ids);
                ops.insert(c, ids);
            }
        }
        live_op_ids.sort_unstable();
        live_op_ids.dedup();

        Self {
            layers,
            mixes,
            ops,
            live_op_ids,
        }
    }
}

/// Extract `[guarded?, base, packed?]` [`SignalSlots`] witnesses directly from
/// `theory` for a single root `Term`, appending unique `(inputs, fingerprint)`
/// entries to `out`.
#[allow(clippy::too_many_arguments)]
fn extract_signal_witnesses<'a>(
    view: &'a TheoryExtractView<'a>,
    extraction: &ExtractionState,
    canon: Term,
    base_overrides: &HashMap<Term, TermEnode>,
    guard: Option<&Stage1Guard<'_>>,
    dag_scratch: &mut DagScratch,
    lookup: &'a dyn Fn(Env, u32) -> (&'a Param, &'a Constant),
    seen: &mut HashSet<(Vec<Signal>, u128)>,
    out: &mut Vec<SignalSlots>,
) {
    let base = Slots::assign_from_signal_theory(view, canon, base_overrides, guard, lookup);
    let base_key = (base.inputs.clone(), base.slots.fingerprint);

    if let Some(guarded_ov) =
        extraction.guarded_overrides(view.theory, canon, base_overrides, dag_scratch)
    {
        let guarded = Slots::assign_from_signal_theory(view, canon, &guarded_ov, guard, lookup);
        let key = (guarded.inputs.clone(), guarded.slots.fingerprint);
        if key != base_key && seen.insert(key) {
            out.push(guarded);
        }
    }

    if seen.insert(base_key) {
        out.push(base);
    }

    if let Some(packed_ov) =
        extraction.packed_overrides(view.theory, canon, base_overrides, dag_scratch)
    {
        let packed = Slots::assign_from_signal_theory(view, canon, &packed_ov, guard, lookup);
        let key = (packed.inputs.clone(), packed.slots.fingerprint);
        if seen.insert(key) {
            out.push(packed);
        }
    }
}

/// Run one in-e-graph `FuseTarget` stage (`Op(Op)` first, then `Op(Mix)`),
/// incrementally saturating only the affected consumer roots and appending
/// fused [`SignalSlots`] witnesses.
#[allow(clippy::too_many_arguments)]
fn run_fuse_stage(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    session: &SignalSession,
    live_mid: &LiveSignals,
    op_children: &HashMap<Signal, Vec<Signal>>,
    new_targets: &HashSet<Signal>,
    active_fuse_targets: &HashSet<Signal>,
    op_seen: &mut HashMap<usize, HashSet<(Vec<Signal>, u128)>>,
    op_witnesses: &mut HashMap<usize, Vec<SignalSlots>>,
) {
    if new_targets.is_empty() {
        return;
    }
    for &src in new_targets {
        theory.insert_fuse_target((src,));
    }
    theory.run_run_fuse(interner);
    theory.canonicalize(interner);

    let mut consumer_ops: Vec<usize> = Vec::new();
    for (&sig_c, op_ids) in &live_mid.ops {
        let reads_fused = op_children
            .get(&sig_c)
            .is_some_and(|ch| ch.iter().any(|c| active_fuse_targets.contains(c)));
        if reads_fused {
            consumer_ops.extend_from_slice(op_ids);
        }
    }
    consumer_ops.sort_unstable();
    consumer_ops.dedup();
    if consumer_ops.is_empty() {
        return;
    }

    let mut fused_roots: Vec<Term> = Vec::with_capacity(consumer_ops.len());
    let mut seen_r: HashSet<Term> = HashSet::new();
    for &op_id in &consumer_ops {
        let r = theory.find(session.ops[op_id].body_spec);
        if seen_r.insert(r) {
            fused_roots.push(r);
        }
    }

    let mut sat_fused =
        search::saturate_roots(theory, interner, &fused_roots, true, active_fuse_targets);

    let mut meta_fused = vec![TermMeta::default(); theory.uf.term_.len()];
    for (t, m) in theory.term_meta_.iter_all() {
        meta_fused[theory.uf.term_.find_imm(t).0 as usize] = m;
    }
    let mut dag_scratch_f = DagScratch::new(&sat_fused.extraction.best);

    let mut fused_ov_map: HashMap<Term, HashMap<Term, TermEnode>> = HashMap::new();
    let mut fused_fast_map: HashMap<Term, (Term, Term, Term, HashMap<Term, TermEnode>)> =
        HashMap::new();
    for (ri, &raw_r) in fused_roots.iter().enumerate() {
        let canon = theory.find(raw_r);
        let ov = match sat_fused.reused_overrides.as_mut() {
            Some(list) => std::mem::take(&mut list[ri]),
            None => sat_fused
                .extraction
                .refine_root_dag(theory, canon, &mut dag_scratch_f),
        };
        fused_ov_map.entry(canon).or_insert(ov);
        if let Some(&(g, val, fast_c)) = sat_fused.stage1_guards.get(&canon)
            && !fused_fast_map.contains_key(&canon)
        {
            let fast_ov = sat_fused
                .extraction
                .refine_root_dag(theory, fast_c, &mut dag_scratch_f);
            fused_fast_map.insert(canon, (g, val, fast_c, fast_ov));
        }
    }

    let env_bindings = &session.env_bindings;
    let lookup = |env: Env, slot: u32| -> (&Param, &Constant) {
        let pair = &env_bindings[&env][slot as usize];
        (&pair.0, &pair.1)
    };
    let view_f = TheoryExtractView {
        theory,
        interner,
        best: &sat_fused.extraction.best,
        meta: &meta_fused,
    };

    for &op_id in &consumer_ops {
        let op = &session.ops[op_id];
        let spec_c = theory.uf.term_.find_imm(op.body_spec);
        let spec_ov = &fused_ov_map[&spec_c];
        let spec_guard = fused_fast_map
            .get(&spec_c)
            .map(|(g, val, fast, fast_ov)| Stage1Guard {
                guard: *g,
                val: *val,
                fast: *fast,
                fast_overrides: fast_ov,
            });
        let seen = op_seen.entry(op_id).or_default();
        let list = op_witnesses.entry(op_id).or_default();
        extract_signal_witnesses(
            &view_f,
            &sat_fused.extraction,
            spec_c,
            spec_ov,
            spec_guard.as_ref(),
            &mut dag_scratch_f,
            &lookup,
            seen,
            list,
        );
    }
}

/// Determine which input signals are accessed via `Shifted`, `Local`, `Scan`, or `Tap`.
fn non_current_signals(ss: &SignalSlots) -> Vec<Signal> {
    let g = ss.slots.view();
    let mut bad: Vec<Signal> = Vec::new();
    for n in g.nodes() {
        let is_non_current = match g.form(n) {
            Name::Read => g.tag(n) != Name::Current,
            Name::Scan | Name::Tap => true,
            _ => false,
        };
        if is_non_current {
            let sig = ss.inputs[g.slot(n) as usize];
            if !bad.contains(&sig) {
                bad.push(sig);
            }
        }
    }
    bad
}

impl Compiler {
    fn placement_key(&self, site: Id) -> PlacementKey {
        match *self.raw_node(site) {
            ShowNode::Placement {
                target,
                pixel_count,
                duration_bits,
                kind,
            } => PlacementKey {
                target,
                pixel_count,
                duration_bits,
                kind,
            },
            _ => unreachable!("expected Placement site"),
        }
    }

    /// Build a structural cache key for the show's operator signal DAG along with
    /// the current compile's layer IDs and visited original show node IDs.
    fn build_signal_dag_key(&self, output_id: Id) -> (SignalDagKey, Vec<Id>, Vec<Id>) {
        let mut nodes: Vec<SigKeyNode> = Vec::new();
        let mut layer_ids: IndexSet<Id> = IndexSet::new();
        let mut visited: HashMap<Id, usize> = HashMap::new();
        let mut orig_ids: Vec<Id> = Vec::new();

        fn walk(
            compiler: &Compiler,
            id: Id,
            nodes: &mut Vec<SigKeyNode>,
            layer_ids: &mut IndexSet<Id>,
            visited: &mut HashMap<Id, usize>,
            orig_ids: &mut Vec<Id>,
        ) -> usize {
            if let Some(&idx) = visited.get(&id) {
                return idx;
            }
            let key_node = match compiler.raw_node(id) {
                ShowNode::Black => SigKeyNode::Black,
                ShowNode::Layer { enabled, sites, .. } => {
                    if *enabled && !sites.is_empty() {
                        let (l_idx, _) = layer_ids.insert_full(id);
                        SigKeyNode::Layer(l_idx)
                    } else {
                        SigKeyNode::Black
                    }
                }
                ShowNode::Mix(children) => {
                    let ch: Box<[usize]> = children
                        .iter()
                        .map(|&c| walk(compiler, c, nodes, layer_ids, visited, orig_ids))
                        .collect();
                    SigKeyNode::Mix(ch)
                }
                ShowNode::Invoke { signals, .. } => {
                    let inputs: Box<[usize]> = signals
                        .iter()
                        .map(|&c| walk(compiler, c, nodes, layer_ids, visited, orig_ids))
                        .collect();
                    let pending = &compiler.show.pending_calls[&id];
                    SigKeyNode::Op {
                        root: pending.call.root,
                        env: pending.call.env,
                        frame: pending.call.frame.clone().into_boxed_slice(),
                        site: compiler.placement_key(pending.site),
                        inputs,
                    }
                }
                other => unreachable!("unexpected signal node {other:?}"),
            };
            let idx = nodes.len();
            nodes.push(key_node);
            orig_ids.push(id);
            visited.insert(id, idx);
            idx
        }

        walk(
            self,
            output_id,
            &mut nodes,
            &mut layer_ids,
            &mut visited,
            &mut orig_ids,
        );
        (
            SignalDagKey {
                nodes: nodes.into_boxed_slice(),
            },
            layer_ids.into_iter().collect(),
            orig_ids,
        )
    }

    fn replay_cached_signal_graph(
        &mut self,
        cached: &CachedSignalGraph,
        layer_ids: &[Id],
        orig_ids: &[Id],
    ) {
        let mut exported: Vec<Option<Id>> = vec![None; cached.classes.len()];
        let black_show = self.add_node(ShowNode::Black);
        exported[cached.black_class] = Some(black_show);

        let mut visiting: Vec<bool> = vec![false; cached.classes.len()];
        fn emit_class(
            compiler: &mut Compiler,
            c_idx: usize,
            cached: &CachedSignalGraph,
            layer_ids: &[Id],
            exported: &mut [Option<Id>],
            visiting: &mut [bool],
        ) -> Id {
            if let Some(id) = exported[c_idx] {
                return id;
            }
            if c_idx == cached.black_class {
                let id = compiler.add_node(ShowNode::Black);
                exported[c_idx] = Some(id);
                return id;
            }
            visiting[c_idx] = true;
            let cls = &cached.classes[c_idx];
            let mut ids: Vec<Id> =
                Vec::with_capacity(cls.layers.len() + cls.mixes.len() + cls.ops.len() * 2);
            for &l_slot in cls.layers.iter() {
                ids.push(layer_ids[l_slot]);
            }
            for &(a, b) in cls.mixes.iter() {
                if visiting[a] || visiting[b] {
                    continue;
                }
                let ia = emit_class(compiler, a, cached, layer_ids, exported, visiting);
                let ib = emit_class(compiler, b, cached, layer_ids, exported, visiting);
                ids.push(compiler.add_node(ShowNode::Mix(Box::new([ia, ib]))));
            }
            for w in cls.ops.iter() {
                if w.inputs.iter().any(|&c| visiting[c]) {
                    continue;
                }
                let signals: Box<[Id]> = w
                    .inputs
                    .iter()
                    .map(|&c| emit_class(compiler, c, cached, layer_ids, exported, visiting))
                    .collect();
                let site_id = compiler.add_node(ShowNode::Placement {
                    target: w.site.target,
                    pixel_count: w.site.pixel_count,
                    duration_bits: w.site.duration_bits,
                    kind: w.site.kind,
                });
                let args = compiler.intern_bound_args(w.values.clone());
                let slots_id = compiler.add_node(ShowNode::Slots {
                    dark: w.dark,
                    black_ports: w.black_ports.clone(),
                    finite_nonneg: w.finite_nonneg,
                    site: site_id,
                    args,
                });
                let arity = signals.len() as u32;
                let argc = w.values.len();
                for choice in w.choices.iter() {
                    let exec_id = compiler.add_node(ShowNode::Execute {
                        fingerprint: choice.slots.fingerprint,
                        arity,
                        argc,
                        local: choice.facts.local_literals,
                    });
                    compiler
                        .show
                        .functions
                        .entry(exec_id)
                        .or_insert_with(|| choice.clone());
                    ids.push(compiler.add_node(ShowNode::Invoke {
                        func: exec_id,
                        argv: slots_id,
                        signals: signals.clone(),
                    }));
                }
            }
            visiting[c_idx] = false;
            let rep = ids
                .first()
                .copied()
                .unwrap_or_else(|| compiler.add_node(ShowNode::Black));
            for &other in ids.iter().skip(1) {
                if other != rep {
                    compiler.show.equivalents.push((rep, other));
                }
            }
            exported[c_idx] = Some(rep);
            rep
        }

        emit_class(
            self,
            cached.root_class,
            cached,
            layer_ids,
            &mut exported,
            &mut visiting,
        );
        for (&orig_id, &c_idx) in orig_ids.iter().zip(cached.orig_to_class.iter()) {
            if let Some(rep) = exported[c_idx] {
                if rep != orig_id {
                    self.show.equivalents.push((orig_id, rep));
                }
            } else if c_idx == cached.black_class && orig_id != black_show {
                self.show.equivalents.push((orig_id, black_show));
            }
        }
    }

    pub(crate) fn saturate(&mut self, listing: Option<&mut String>) {
        // 1. Locate Show root.
        let mut show_output = None;
        for i in 0..self.node_count() {
            let id = Id::from(i);
            if let ShowNode::Show { output, .. } = *self.raw_node(id) {
                assert!(show_output.is_none(), "expected one show");
                show_output = Some(output);
            }
        }
        let output_id = show_output.unwrap_or_else(|| unreachable!("expected one show"));

        // 2. Check whole-signal-DAG cache (instant hit on unchanged & clip-only incremental edits).
        let (dag_key, layer_ids, orig_ids) = self.build_signal_dag_key(output_id);
        if let Some(cached) = self.db.signal_cache.get(&dag_key).cloned() {
            self.show.pending_calls.clear();
            self.show.pending_calls.shrink_to_fit();
            self.replay_cached_signal_graph(&cached, &layer_ids, &orig_ids);
            self.specialize(cached.fusion_count.min(4), listing);
            self.close();
            return;
        }

        // 3. Open ONE unified `Signal` + `Term` Theory (reusing `db.search_state`).
        let mut search_state = self.db.search_state.take();
        let (theory, interner) = search::open_theory(&mut search_state);
        let mut session = SignalSession::new();
        // Pre-seed `session.layers` in exact `layer_ids` order so layer indices align 1:1.
        for &lid in &layer_ids {
            session.layers.insert(lid);
        }
        let mut orig_sig: HashMap<Id, Signal> = HashMap::new();
        let mut source_position: HashMap<Signal, usize> = HashMap::new();

        // 4. Import the show's signal DAG and operator bodies directly with `ReadSig`/`ScanSig`/`TapSig`.
        let root_sig = self.import_signal(
            output_id,
            theory,
            interner,
            &mut session,
            &mut orig_sig,
            &mut source_position,
        );
        self.show.pending_calls.clear();
        self.show.pending_calls.shrink_to_fit();

        theory.canonicalize(interner);
        search::eliminate_black_scans(theory, interner);

        // 5. Phase 1: Whole-show pre-fuse `Term` + `Signal` saturation & unfused extraction.
        let root_c = theory.find(root_sig);
        let live_pre = LiveSignals::collect(theory, root_c);

        let mut op_witnesses: HashMap<usize, Vec<SignalSlots>> = HashMap::new();
        let mut op_seen: HashMap<usize, HashSet<(Vec<Signal>, u128)>> = HashMap::new();
        let mut fusion_count = 0u32;

        if !live_pre.live_op_ids.is_empty() {
            let mut pre_roots: Vec<Term> = Vec::with_capacity(live_pre.live_op_ids.len() * 2);
            let mut root_index: HashMap<Term, usize> = HashMap::new();
            for &op_id in &live_pre.live_op_ids {
                let op = &session.ops[op_id];
                let spec_c = theory.find(op.body_spec);
                if let std::collections::hash_map::Entry::Vacant(e) = root_index.entry(spec_c) {
                    e.insert(pre_roots.len());
                    pre_roots.push(spec_c);
                }
                if op.has_distinct_spec {
                    let gen_c = theory.find(op.body_gen);
                    if let std::collections::hash_map::Entry::Vacant(e) = root_index.entry(gen_c) {
                        e.insert(pre_roots.len());
                        pre_roots.push(gen_c);
                    }
                }
            }

            let empty_fuse = HashSet::new();
            let mut sat = search::saturate_roots(theory, interner, &pre_roots, true, &empty_fuse);

            let root_c = theory.find(root_sig);
            let live_mid = LiveSignals::collect(theory, root_c);

            let mut meta = vec![TermMeta::default(); theory.uf.term_.len()];
            for (t, m) in theory.term_meta_.iter_all() {
                meta[theory.uf.term_.find_imm(t).0 as usize] = m;
            }
            let mut dag_scratch = DagScratch::new(&sat.extraction.best);

            let mut base_ov_map: HashMap<Term, HashMap<Term, TermEnode>> = HashMap::new();
            let mut fast_ov_map: HashMap<Term, (Term, Term, Term, HashMap<Term, TermEnode>)> =
                HashMap::new();
            for (ri, &raw_r) in pre_roots.iter().enumerate() {
                let canon = theory.find(raw_r);
                let ov = match sat.reused_overrides.as_mut() {
                    Some(list) => std::mem::take(&mut list[ri]),
                    None => sat
                        .extraction
                        .refine_root_dag(theory, canon, &mut dag_scratch),
                };
                base_ov_map.entry(canon).or_insert(ov);
                if let Some(&(g, val, fast_c)) = sat.stage1_guards.get(&canon)
                    && !fast_ov_map.contains_key(&canon)
                {
                    let fast_ov = sat
                        .extraction
                        .refine_root_dag(theory, fast_c, &mut dag_scratch);
                    fast_ov_map.insert(canon, (g, val, fast_c, fast_ov));
                }
            }

            // Extract unfused `SignalSlots` for every live `SigOp`.
            {
                let env_bindings = &session.env_bindings;
                let lookup = |env: Env, slot: u32| -> (&Param, &Constant) {
                    let pair = &env_bindings[&env][slot as usize];
                    (&pair.0, &pair.1)
                };
                let view = TheoryExtractView {
                    theory,
                    interner,
                    best: &sat.extraction.best,
                    meta: &meta,
                };
                for &op_id in &live_mid.live_op_ids {
                    let op = &session.ops[op_id];
                    let seen = op_seen.entry(op_id).or_default();
                    let list = op_witnesses.entry(op_id).or_default();

                    let spec_c = theory.uf.term_.find_imm(op.body_spec);
                    let spec_ov = &base_ov_map[&spec_c];
                    let spec_guard =
                        fast_ov_map
                            .get(&spec_c)
                            .map(|(g, val, fast, fast_ov)| Stage1Guard {
                                guard: *g,
                                val: *val,
                                fast: *fast,
                                fast_overrides: fast_ov,
                            });
                    extract_signal_witnesses(
                        &view,
                        &sat.extraction,
                        spec_c,
                        spec_ov,
                        spec_guard.as_ref(),
                        &mut dag_scratch,
                        &lookup,
                        seen,
                        list,
                    );

                    if op.has_distinct_spec {
                        let gen_c = theory.uf.term_.find_imm(op.body_gen);
                        if gen_c != spec_c {
                            let gen_ov = &base_ov_map[&gen_c];
                            let gen_guard =
                                fast_ov_map.get(&gen_c).map(|(g, val, fast, fast_ov)| {
                                    Stage1Guard {
                                        guard: *g,
                                        val: *val,
                                        fast: *fast,
                                        fast_overrides: fast_ov,
                                    }
                                });
                            extract_signal_witnesses(
                                &view,
                                &sat.extraction,
                                gen_c,
                                gen_ov,
                                gen_guard.as_ref(),
                                &mut dag_scratch,
                                &lookup,
                                seen,
                                list,
                            );
                        }
                    }
                }
            }

            // 6. Phase 2: Two-stage in-e-graph `ReadSig` exclusive-producer fusion:
            //    - Stage 2a (`op_fuse_targets`): fuse exclusive `SigOp` producers first
            //      so `Op(Op)` fusion is offered cleanly without being forced to absorb
            //      unrelated `SigMix` chains.
            //    - Stage 2b (`mix_fuse_targets`): additionally fuse exclusive `SigMix`
            //      chains as an extra alternative when `Op(Max(a, b))` simplifies.
            let mut parents: HashMap<Signal, HashSet<Signal>> = HashMap::new();
            let mut non_current: HashSet<Signal> = HashSet::new();
            let mut op_children: HashMap<Signal, Vec<Signal>> = HashMap::new();
            for (&sig_c, op_ids) in &live_mid.ops {
                let mut ch: Vec<Signal> = Vec::new();
                for &op_id in op_ids {
                    if let Some(ws) = op_witnesses.get(&op_id) {
                        for ss in ws {
                            for &inp in &ss.inputs {
                                let ci = theory.find(inp);
                                parents.entry(ci).or_default().insert(sig_c);
                                ch.push(ci);
                            }
                            for bad in non_current_signals(ss) {
                                non_current.insert(theory.find(bad));
                            }
                        }
                    }
                }
                ch.sort_unstable();
                ch.dedup();
                op_children.insert(sig_c, ch);
            }
            for (&sig_c, ms) in &live_mid.mixes {
                for &(a, b) in ms {
                    parents.entry(theory.find(a)).or_default().insert(sig_c);
                    parents.entry(theory.find(b)).or_default().insert(sig_c);
                }
            }

            // Stage 2a: exclusive `SigOp -> SigOp` producers.
            let mut op_fuse_targets: HashSet<Signal> = HashSet::new();
            let mut op_cands: Vec<Signal> = live_mid
                .ops
                .keys()
                .copied()
                .filter(|&sig_c| {
                    if sig_c == root_c
                        || live_mid.layers.contains_key(&sig_c)
                        || non_current.contains(&sig_c)
                    {
                        return false;
                    }
                    let Some(ps) = parents.get(&sig_c) else {
                        return false;
                    };
                    if ps.len() != 1 {
                        return false;
                    }
                    let &parent = ps.iter().next().unwrap_or_else(|| unreachable!());
                    parent != sig_c
                        && live_mid.ops.contains_key(&parent)
                        && !live_mid.mixes.contains_key(&parent)
                })
                .collect();
            op_cands.sort_unstable();
            for sig_c in op_cands {
                if op_fuse_targets.len() >= MAX_FUSIONS {
                    break;
                }
                op_fuse_targets.insert(sig_c);
            }

            if !op_fuse_targets.is_empty() {
                run_fuse_stage(
                    theory,
                    interner,
                    &session,
                    &live_mid,
                    &op_children,
                    &op_fuse_targets,
                    &op_fuse_targets,
                    &mut op_seen,
                    &mut op_witnesses,
                );
            }

            // Stage 2b: exclusive `SigMix` (and `SigOp` behind exclusive `SigMix`) producers.
            let mut all_fuse_targets = op_fuse_targets.clone();
            let mut mix_fuse_targets: HashSet<Signal> = HashSet::new();
            loop {
                let mut added = false;
                let mut cands: Vec<Signal> = Vec::new();
                for &sig_c in live_mid.mixes.keys().chain(live_mid.ops.keys()) {
                    if sig_c == root_c
                        || all_fuse_targets.contains(&sig_c)
                        || live_mid.layers.contains_key(&sig_c)
                        || non_current.contains(&sig_c)
                    {
                        continue;
                    }
                    let Some(ps) = parents.get(&sig_c) else {
                        continue;
                    };
                    if ps.len() != 1 {
                        continue;
                    }
                    let &parent = ps.iter().next().unwrap_or_else(|| unreachable!());
                    if parent == sig_c {
                        continue;
                    }
                    let parent_ok = (live_mid.ops.contains_key(&parent)
                        && !live_mid.mixes.contains_key(&parent))
                        || (live_mid.mixes.contains_key(&parent)
                            && all_fuse_targets.contains(&parent));
                    if parent_ok {
                        cands.push(sig_c);
                    }
                }
                cands.sort_unstable();
                for sig_c in cands {
                    if all_fuse_targets.len() >= MAX_FUSIONS {
                        break;
                    }
                    if all_fuse_targets.insert(sig_c) {
                        mix_fuse_targets.insert(sig_c);
                        added = true;
                    }
                }
                if !added || all_fuse_targets.len() >= MAX_FUSIONS {
                    break;
                }
            }

            if !mix_fuse_targets.is_empty() {
                run_fuse_stage(
                    theory,
                    interner,
                    &session,
                    &live_mid,
                    &op_children,
                    &mix_fuse_targets,
                    &all_fuse_targets,
                    &mut op_seen,
                    &mut op_witnesses,
                );
            }

            fusion_count = all_fuse_targets.len() as u32;
        }

        // 7. Snapshot the final live `Signal` DAG (including producers referenced
        //    by retained unfused witnesses) and batch-probe `dark` & `black_ports`.
        let sig_black = theory.find(theory.global_sig_black());
        let root_c = theory.find(root_sig);

        let mut class_layers: HashMap<Signal, Vec<usize>> = HashMap::new();
        let mut seen_layer: HashSet<(Signal, usize)> = HashSet::new();
        for (idx, s) in theory.sig_layer_.iter_all() {
            let cs = theory.uf.signal_.find_imm(s);
            if cs != sig_black && seen_layer.insert((cs, idx as usize)) {
                class_layers.entry(cs).or_default().push(idx as usize);
            }
        }

        let mut class_mixes: HashMap<Signal, Vec<(Signal, Signal)>> = HashMap::new();
        for (a, b, s) in theory.sig_mix_.iter_all() {
            let cs = theory.uf.signal_.find_imm(s);
            let fa = theory.uf.signal_.find_imm(a);
            let fb = theory.uf.signal_.find_imm(b);
            if cs != sig_black && fa != sig_black && fb != sig_black && fa != cs && fb != cs {
                let pair = if fa <= fb { (fa, fb) } else { (fb, fa) };
                let entry = class_mixes.entry(cs).or_default();
                if !entry.contains(&pair) {
                    entry.push(pair);
                }
            }
        }

        let mut all_class_ops: HashMap<Signal, Vec<ExtractedOpWitness>> = HashMap::new();
        let mut class_dedup: HashMap<Signal, HashSet<(Vec<Signal>, u128)>> = HashMap::new();
        let mut sorted_op_ids: Vec<usize> = op_witnesses.keys().copied().collect();
        sorted_op_ids.sort_unstable();
        for op_id in sorted_op_ids {
            let op = &session.ops[op_id];
            let sig_c = theory.find(op.sig);
            if sig_c == sig_black || class_layers.contains_key(&sig_c) {
                continue;
            }
            let Some(ws) = op_witnesses.remove(&op_id) else {
                continue;
            };
            let list = all_class_ops.entry(sig_c).or_default();
            let dedup = class_dedup.entry(sig_c).or_default();
            for mut ss in ws {
                for inp in &mut ss.inputs {
                    *inp = theory.find(*inp);
                }
                if ss.inputs.contains(&sig_black) || ss.inputs.contains(&sig_c) {
                    continue;
                }
                if dedup.insert((ss.inputs.clone(), ss.slots.fingerprint)) {
                    list.push(ExtractedOpWitness {
                        site: op.site,
                        finite_nonneg: op.finite_nonneg,
                        signal_slots: ss,
                        dark: None,
                        black_ports: Box::new([]),
                    });
                }
            }
        }

        let mut reachable_sigs: HashSet<Signal> = HashSet::new();
        let mut sig_stack = vec![root_c];
        while let Some(c) = sig_stack.pop() {
            if c == sig_black || !reachable_sigs.insert(c) {
                continue;
            }
            if let Some(ms) = class_mixes.get(&c) {
                for &(a, b) in ms {
                    sig_stack.push(a);
                    sig_stack.push(b);
                }
            }
            if let Some(ops) = all_class_ops.get(&c) {
                for w in ops {
                    for &inp in &w.signal_slots.inputs {
                        sig_stack.push(inp);
                    }
                }
            }
        }
        class_layers.retain(|c, _| reachable_sigs.contains(c));
        class_mixes.retain(|c, _| reachable_sigs.contains(c));
        let mut class_ops: HashMap<Signal, Vec<ExtractedOpWitness>> = all_class_ops
            .into_iter()
            .filter(|(c, list)| reachable_sigs.contains(c) && !list.is_empty())
            .collect();

        let orig_to_sig: Vec<Signal> = orig_ids
            .iter()
            .map(|id| theory.find(orig_sig[id]))
            .collect();

        // Batch-probe `dark` and `black_ports` across all extracted operator witnesses
        // reusing `search_state` directly on `Slots` (zero `ir::Arena` writes!).
        let mut probe_keys: Vec<(Signal, usize, Option<u32>)> = Vec::new();
        {
            let mut requests: Vec<(&Slots, &[Constant], bool, Option<u32>)> = Vec::new();
            let mut sorted_sigs: Vec<Signal> = class_ops.keys().copied().collect();
            sorted_sigs.sort_unstable();
            for sig_c in sorted_sigs {
                let list = &class_ops[&sig_c];
                for (wi, w) in list.iter().enumerate() {
                    probe_keys.push((sig_c, wi, None));
                    requests.push((&w.signal_slots.slots, &w.signal_slots.values, true, None));
                    let arity = w.signal_slots.inputs.len();
                    if arity >= 2 {
                        for p in 0..arity as u32 {
                            probe_keys.push((sig_c, wi, Some(p)));
                            requests.push((
                                &w.signal_slots.slots,
                                &w.signal_slots.values,
                                w.finite_nonneg,
                                Some(p),
                            ));
                        }
                    }
                }
            }
            if !requests.is_empty() {
                let probes = search::probe_slots_black_ports(&mut search_state, &requests);
                for list in class_ops.values_mut() {
                    for w in list.iter_mut() {
                        let arity = w.signal_slots.inputs.len();
                        if arity >= 2 {
                            w.black_ports = vec![PortBlack::Run; arity].into_boxed_slice();
                        }
                    }
                }
                for ((sig_c, wi, port_opt), probe) in probe_keys.into_iter().zip(probes) {
                    let w = &mut class_ops.get_mut(&sig_c).unwrap_or_else(|| unreachable!())[wi];
                    match port_opt {
                        None => {
                            w.dark = match probe {
                                PortProbe::Black => Some(Color::BLACK),
                                PortProbe::ConstColor(c) => Some(c),
                                PortProbe::PassThrough(_) | PortProbe::Other => None,
                            };
                        }
                        Some(p) => {
                            w.black_ports[p as usize] = match probe {
                                PortProbe::Black => PortBlack::Black,
                                PortProbe::PassThrough(r) => PortBlack::PassThrough(r as usize),
                                PortProbe::ConstColor(_) | PortProbe::Other => PortBlack::Run,
                            };
                        }
                    }
                }
            }
        }

        // Return reusable `search_state` to `self.db` so `specialize` reuses its buffers.
        self.db.search_state = search_state;

        // 8. Build the compact `CachedSignalGraph`, store it in `self.db.signal_cache`,
        //    and replay it into `self.show`.
        let mut sig_index: IndexSet<Signal> = IndexSet::new();
        let (black_class, _) = sig_index.insert_full(sig_black);
        let (root_class, _) = sig_index.insert_full(root_c);
        let mut sorted_reach: Vec<Signal> = reachable_sigs.into_iter().collect();
        sorted_reach.sort_unstable();
        for s in sorted_reach {
            sig_index.insert(s);
        }
        for &s in &orig_to_sig {
            sig_index.insert(s);
        }

        let mut classes: Vec<CachedClass> = Vec::with_capacity(sig_index.len());
        for i in 0..sig_index.len() {
            let s = *sig_index.get_index(i).unwrap_or_else(|| unreachable!());
            let layers: Box<[usize]> = class_layers
                .remove(&s)
                .unwrap_or_default()
                .into_boxed_slice();
            let mixes: Box<[(usize, usize)]> = class_mixes
                .remove(&s)
                .unwrap_or_default()
                .into_iter()
                .map(|(a, b)| {
                    (
                        sig_index.get_index_of(&a).unwrap_or(black_class),
                        sig_index.get_index_of(&b).unwrap_or(black_class),
                    )
                })
                .collect();
            let ops: Box<[CachedOpWitness]> = class_ops
                .remove(&s)
                .unwrap_or_default()
                .into_iter()
                .map(|w| {
                    let inputs: Box<[usize]> = w
                        .signal_slots
                        .inputs
                        .into_iter()
                        .map(|c| sig_index.get_index_of(&c).unwrap_or(black_class))
                        .collect();
                    let mut values = w.signal_slots.values;
                    for c in &mut values {
                        let bound =
                            c.ty.bind_value(std::mem::replace(&mut c.value, Value::Void))
                                .unwrap_or_else(|| unreachable!("invalid prepared argument"));
                        c.value = bound;
                    }
                    let choices = place_slots(vec![w.signal_slots.slots]).into_boxed_slice();
                    CachedOpWitness {
                        site: self.placement_key(w.site),
                        dark: w.dark,
                        black_ports: w.black_ports,
                        finite_nonneg: w.finite_nonneg,
                        values: Arc::from(values),
                        inputs,
                        choices,
                    }
                })
                .collect();
            classes.push(CachedClass { layers, mixes, ops });
        }

        let orig_to_class: Box<[usize]> = orig_to_sig
            .into_iter()
            .map(|s| sig_index.get_index_of(&s).unwrap_or(black_class))
            .collect();

        let cached = CachedSignalGraph {
            classes: classes.into_boxed_slice(),
            root_class,
            black_class,
            orig_to_class,
            fusion_count,
        };
        self.replay_cached_signal_graph(&cached, &layer_ids, &orig_ids);
        self.db.signal_cache.insert(dag_key, cached);

        self.specialize(fusion_count.min(4), listing);
        self.close();
    }

    fn import_signal(
        &mut self,
        id: Id,
        theory: &mut Theory,
        interner: &mut SearchInterner,
        session: &mut SignalSession,
        memo: &mut HashMap<Id, Signal>,
        source_position: &mut HashMap<Signal, usize>,
    ) -> Signal {
        if let Some(&sig) = memo.get(&id) {
            return sig;
        }
        let sig = match self.raw_node(id) {
            ShowNode::Black => theory.global_sig_black(),
            ShowNode::Layer { enabled, sites, .. } => {
                if *enabled && !sites.is_empty() {
                    session.intern_layer(theory, id)
                } else {
                    theory.global_sig_black()
                }
            }
            ShowNode::Mix(children) => {
                let children = children.clone();
                let mut acc = theory.global_sig_black();
                for &child in children.iter() {
                    let b =
                        self.import_signal(child, theory, interner, session, memo, source_position);
                    acc = session.intern_mix(theory, acc, b);
                }
                acc
            }
            ShowNode::Invoke { signals, .. } => {
                let signals = signals.clone();
                let mut xs = Vec::with_capacity(signals.len());
                for &child in signals.iter() {
                    xs.push(self.import_signal(
                        child,
                        theory,
                        interner,
                        session,
                        memo,
                        source_position,
                    ));
                }
                theory.canonicalize(interner);
                let pending = self
                    .show
                    .pending_calls
                    .remove(&id)
                    .unwrap_or_else(|| unreachable!("missing pending call for signal"));
                session.insert_op(
                    &mut self.db,
                    theory,
                    interner,
                    &pending.call,
                    pending.site,
                    &xs,
                )
            }
            other => unreachable!("unexpected signal node {other:?}"),
        };
        memo.insert(id, sig);
        let pos = usize::from(id);
        source_position
            .entry(sig)
            .and_modify(|p| *p = (*p).min(pos))
            .or_insert(pos);
        sig
    }
}
