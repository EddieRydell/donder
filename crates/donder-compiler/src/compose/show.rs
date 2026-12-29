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
    optimize::{
        dag_extract::{DagScratch, ExtractionState, prepare_extraction_with_fuse},
        search::{self, FuseConfig, Stage1GuardEntry},
    },
    show::{Id, ShowNode},
    store::bind::{self, BoundCall},
    vm::{Choice, SignalSlots, Slots, Stage1Guard, TheoryExtractView, candidates::place_slots},
};
use donder_esat::{
    Name,
    engine::{
        Env, NO_DATUM, SearchInterner, ShapeEnode, Signal, Term, TermEnode, TermListEnode,
        TermMeta, Theory, collect_term_list_shapes, expand_term_list, for_each_term_list_elem,
        is_varying_domain, lift_shape_enode, make_term_list,
    },
    runtime::{Applied, EclassProvider, Relation, SlotMapId},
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
        root: Applied<Term>,
        env: Env,
        frame: Box<[Constant]>,
        site: PlacementKey,
        inputs: Box<[usize]>,
    },
}

/// Canonical structural key of a show's operator signal DAG, independent of
/// clip edits inside layers.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct SignalDagKey {
    profile: crate::TargetProfile,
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
    root: Applied<Term>,
    env: Env,
    values: Box<[Constant]>,
    inputs: Box<[Signal]>,
    site: Id,
    finite_nonneg: bool,
}

struct OpEntry {
    sig: Signal,
    site: Id,
    body_gen: Applied<Term>,
    body_spec: Applied<Term>,
    has_distinct_spec: bool,
}

type ProbeKey = (Term, Vec<Signal>);
type ProbeMap = HashMap<ProbeKey, (Applied<Term>, Vec<Applied<Term>>)>;

struct ExtractedOpWitness {
    site: Id,
    finite_nonneg: bool,
    signal_slots: SignalSlots,
    probe_key: ProbeKey,
    dark: Option<Color>,
    black_ports: Box<[PortBlack]>,
}

struct SignalSession {
    layers: IndexSet<Id>,
    op_intern: HashMap<OpInternKey, Signal>,
    ops: Vec<OpEntry>,
    env_bindings: HashMap<Env, Vec<(Param, Constant)>>,
    next_op_env: i64,
}

impl SignalSession {
    fn new() -> Self {
        Self {
            layers: IndexSet::new(),
            op_intern: HashMap::new(),
            ops: Vec::new(),
            env_bindings: HashMap::new(),
            next_op_env: 0,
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
        let canon_inputs: Vec<Signal> = raw_inputs.iter().map(|&raw| theory.find(raw)).collect();

        let inputs_nonneg = canon_inputs.iter().all(|&y| Self::is_sig_nonneg(theory, y));
        let pkg = bind::package(&mut db.store, call, &mut db.bind_cache);

        let intern_key = OpInternKey {
            root: pkg.root,
            env: pkg.env,
            values: pkg.values.clone().into_boxed_slice(),
            inputs: canon_inputs.clone().into_boxed_slice(),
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
            let pk = db.store.param_key(pkg.env, slot as u32);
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
        search::register_env_shapes(&db.store, pkg.env, op_env, theory, interner, None);

        let body_gen = search::export_term_signal(
            &db.store,
            pkg.root,
            op_env,
            &canon_inputs,
            None,
            theory,
            interner,
        );
        let body_spec = if has_bakeable_scalar {
            search::export_term_signal(
                &db.store,
                pkg.root,
                op_env,
                &canon_inputs,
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
        });
        self.op_intern.insert(intern_key, s);
        theory.canonicalize(interner);
        s
    }
}

/// Collect canonical live `SigOp`s reachable from `root_c`.
struct LiveSignals {
    ops: HashMap<Signal, Vec<usize>>,
    live_op_ids: Vec<usize>,
}

impl LiveSignals {
    fn collect(theory: &Theory, root: Signal) -> Self {
        let uf = &theory.uf.signal_;
        let sig_black = uf.find_imm(theory.global_sig_black());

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
                    .push((op_id as usize, theory.uf.term_.find_root_imm(body.id)));
            }
        }

        let num_terms = theory.uf.term_.len();
        let list_shapes = collect_term_list_shapes(theory);
        let mut enodes: Vec<Vec<TermEnode>> = vec![Vec::new(); num_terms];
        theory.for_each_term_enode(|t, node| {
            let ct = theory.uf.term_.find_root_imm(t.id);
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
                        let ct = theory.uf.term_.find_root_imm(t);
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
                                    term_stack.push(idx.id);
                                }
                                TermEnode::ScanSig(src, _, a, b) => {
                                    let sc = uf.find_imm(src);
                                    if sc != sig_black {
                                        stack.push(sc);
                                    }
                                    term_stack.push(a.id);
                                    term_stack.push(b.id);
                                }
                                TermEnode::TapSig(src, _, idx, w, sh, val) => {
                                    let sc = uf.find_imm(src);
                                    if sc != sig_black {
                                        stack.push(sc);
                                    }
                                    term_stack.push(idx.id);
                                    term_stack.push(w.id);
                                    term_stack.push(sh.id);
                                    term_stack.push(val.id);
                                }
                                TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) => {
                                    term_stack.push(a.id);
                                }
                                TermEnode::Binary(_, a, b)
                                | TermEnode::Index(_, a, b, _, _)
                                | TermEnode::Scan(_, _, _, a, b) => {
                                    term_stack.push(a.id);
                                    term_stack.push(b.id);
                                }
                                TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
                                    term_stack.push(a.id);
                                    term_stack.push(b.id);
                                    term_stack.push(c.id);
                                }
                                TermEnode::Quaternary(_, a, b, c, d)
                                | TermEnode::Fold(_, _, a, b, c, d)
                                | TermEnode::GuardedFold(_, _, a, b, c, d, _)
                                | TermEnode::PackedFold(_, _, a, b, c, d, _)
                                | TermEnode::Tap(_, _, _, a, b, c, d) => {
                                    term_stack.push(a.id);
                                    term_stack.push(b.id);
                                    term_stack.push(c.id);
                                    term_stack.push(d.id);
                                }
                                TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
                                    term_stack.push(x.id);
                                    for_each_term_list_elem(&list_shapes, xs, |el| {
                                        term_stack.push(el.id);
                                    });
                                }
                                TermEnode::Items(xs) => {
                                    for_each_term_list_elem(&list_shapes, xs, |el| {
                                        term_stack.push(el.id);
                                    });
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

        let mut ops: HashMap<Signal, Vec<usize>> = HashMap::new();
        let mut live_op_ids: Vec<usize> = Vec::new();
        for c in reachable {
            if let Some(os) = all_ops.remove(&c) {
                let mut ids: Vec<usize> = os.into_iter().map(|(id, _)| id).collect();
                ids.sort_unstable();
                live_op_ids.extend_from_slice(&ids);
                ops.insert(c, ids);
            }
        }
        live_op_ids.sort_unstable();
        live_op_ids.dedup();

        Self { ops, live_op_ids }
    }
}

/// Extract `[guarded?, base, packed?]` [`SignalSlots`] witnesses directly from
/// `theory` for a single root `Term`, appending unique `(inputs, fingerprint)`
/// entries to `out`.
#[allow(clippy::too_many_arguments)]
fn extract_signal_witnesses<'a>(
    view: &'a TheoryExtractView<'a>,
    extraction: &ExtractionState,
    canon: Applied<Term>,
    base_overrides: &HashMap<Term, ShapeEnode>,
    guard: Option<&Stage1Guard<'_>>,
    dag_scratch: &mut DagScratch,
    lookup: &'a dyn Fn(Env, u32) -> (&'a Param, &'a Constant),
    seen: &mut HashSet<(Vec<Signal>, u128)>,
    out: &mut Vec<(Term, SignalSlots)>,
) {
    let base = Slots::assign_from_signal_theory(view, canon, base_overrides, guard, lookup);
    let base_key = (base.inputs.clone(), base.slots.fingerprint);

    if let Some(guarded_ov) =
        extraction.guarded_overrides(view.theory, canon.id, base_overrides, dag_scratch)
    {
        let guarded = Slots::assign_from_signal_theory(view, canon, &guarded_ov, guard, lookup);
        let key = (guarded.inputs.clone(), guarded.slots.fingerprint);
        if key != base_key && seen.insert(key) {
            out.push((canon.id, guarded));
        }
    }

    if seen.insert(base_key) {
        out.push((canon.id, base));
    }

    if let Some(packed_ov) = extraction.packed_overrides(canon.id, base_overrides, dag_scratch) {
        let packed = Slots::assign_from_signal_theory(view, canon, &packed_ov, guard, lookup);
        let key = (packed.inputs.clone(), packed.slots.fingerprint);
        if seen.insert(key) {
            out.push((canon.id, packed));
        }
    }
}

/// Build a dark/black-port probe `Term` directly inside the live `Theory` along
/// a witness's chosen enode DAG (`overrides`, `best`), replacing any `ReadSig` /
/// `ScanSig` / `TapSig` on `black_sigs` with `$black` (or black-scan/tap fold)
/// and baking `Domain::PARAM` parameters to their bound constants, while reusing
/// unchanged subtrees in O(1) without any `Slots -> Theory` round-trip.
struct SignalProbeBuilder<'a> {
    theory: &'a mut Theory,
    interner: &'a mut SearchInterner,
    best: &'a [Option<(u128, ShapeEnode)>],
    overrides: &'a HashMap<Term, ShapeEnode>,
    list_shapes: &'a [Option<(SlotMapId, TermListEnode)>],
    env_bindings: &'a HashMap<Env, Vec<(Param, Constant)>>,
    black_sigs: &'a [Signal],
    black_term: Applied<Term>,
    none_root: Term,
    memo: HashMap<(Applied<Term>, bool), Applied<Term>>,
}

impl SignalProbeBuilder<'_> {
    fn build(&mut self, t: Applied<Term>, replace_neighbor: bool) -> Applied<Term> {
        let ct = self.theory.find(t);
        if let Some(&mapped) = self.memo.get(&(ct, replace_neighbor)) {
            return mapped;
        }
        let Some(shape) = self.overrides.get(&ct.id).copied().or_else(|| {
            self.best
                .get(ct.id.0 as usize)
                .and_then(|s| s.map(|(_, sh)| sh))
        }) else {
            return ct;
        };
        let node = lift_shape_enode(&mut self.theory.uf.slots, ct.map, shape);
        let out = match node {
            TermEnode::Absent()
            | TermEnode::Const(_)
            | TermEnode::Integral(..)
            | TermEnode::Context(_) => ct,
            TermEnode::Neighbor(_) => {
                if replace_neighbor {
                    self.black_term
                } else {
                    ct
                }
            }
            TermEnode::Param(env, slot) => {
                if let Some((p, val)) = self
                    .env_bindings
                    .get(&env)
                    .and_then(|v| v.get(slot as usize))
                    && p.domain == Domain::PARAM
                {
                    let d = self.interner.intern_datum(val);
                    self.theory.make_const(d)
                } else {
                    ct
                }
            }
            TermEnode::ReadSig(sig, mode, idx) => {
                let sc = self.theory.uf.signal_.find_imm(sig);
                if self.black_sigs.contains(&sc) {
                    self.black_term
                } else {
                    let ci = self.theory.find(idx);
                    let ni = self.build(ci, replace_neighbor);
                    if ni == ci {
                        ct
                    } else {
                        self.theory.make_read_sig(sc, mode, ni)
                    }
                }
            }
            TermEnode::ScanSig(sig, dir, decay, body) => {
                let sc = self.theory.uf.signal_.find_imm(sig);
                if self.black_sigs.contains(&sc) {
                    let nd = self.build(decay, replace_neighbor);
                    let nb = self.build(body, true);
                    let prod = self.theory.make_binary(Name::Multiply, self.black_term, nd);
                    self.theory.make_binary(Name::Add, prod, nb)
                } else {
                    let cd = self.theory.find(decay);
                    let cb = self.theory.find(body);
                    let nd = self.build(cd, replace_neighbor);
                    let nb = self.build(cb, replace_neighbor);
                    if nd == cd && nb == cb {
                        ct
                    } else {
                        self.theory.make_scan_sig(sc, dir, nd, nb)
                    }
                }
            }
            TermEnode::TapSig(sig, mode, idx, w, sh, val) => {
                let sc = self.theory.uf.signal_.find_imm(sig);
                if self.black_sigs.contains(&sc) {
                    let mut acc = self.black_term;
                    for arg in [w, sh, val] {
                        if self.theory.uf.term_.find_root_imm(arg.id) != self.none_root {
                            let ea = self.build(arg, true);
                            acc = self.theory.make_binary(Name::Multiply, acc, ea);
                        }
                    }
                    acc
                } else {
                    let ci = self.theory.find(idx);
                    let cw = self.theory.find(w);
                    let cs = self.theory.find(sh);
                    let cv = self.theory.find(val);
                    let ni = self.build(ci, replace_neighbor);
                    let nw = self.build(cw, replace_neighbor);
                    let ns = self.build(cs, replace_neighbor);
                    let nv = self.build(cv, replace_neighbor);
                    if ni == ci && nw == cw && ns == cs && nv == cv {
                        ct
                    } else {
                        self.theory.make_tap_sig(sc, mode, ni, nw, ns, nv)
                    }
                }
            }
            TermEnode::Unary(op, a) => {
                let ca = self.theory.find(a);
                let na = self.build(ca, replace_neighbor);
                if na == ca {
                    ct
                } else {
                    self.theory.make_unary(op, na)
                }
            }
            TermEnode::Binary(op, a, b) => {
                let ca = self.theory.find(a);
                let cb = self.theory.find(b);
                let na = self.build(ca, replace_neighbor);
                let nb = self.build(cb, replace_neighbor);
                if na == ca && nb == cb {
                    ct
                } else {
                    self.theory.make_binary(op, na, nb)
                }
            }
            TermEnode::Ternary(op, a, b, c) => {
                let ca = self.theory.find(a);
                let cb = self.theory.find(b);
                let cc = self.theory.find(c);
                let na = self.build(ca, replace_neighbor);
                let nb = self.build(cb, replace_neighbor);
                let nc = self.build(cc, replace_neighbor);
                if na == ca && nb == cb && nc == cc {
                    ct
                } else {
                    self.theory.make_ternary(op, na, nb, nc)
                }
            }
            TermEnode::Quaternary(op, a, b, c, d) => {
                let ca = self.theory.find(a);
                let cb = self.theory.find(b);
                let cc = self.theory.find(c);
                let cd = self.theory.find(d);
                let na = self.build(ca, replace_neighbor);
                let nb = self.build(cb, replace_neighbor);
                let nc = self.build(cc, replace_neighbor);
                let nd = self.build(cd, replace_neighbor);
                if na == ca && nb == cb && nc == cc && nd == cd {
                    ct
                } else {
                    self.theory.make_quaternary(op, na, nb, nc, nd)
                }
            }
            TermEnode::Choose(c, a, b) => {
                let cc = self.theory.find(c);
                let ca = self.theory.find(a);
                let cb = self.theory.find(b);
                let nc = self.build(cc, replace_neighbor);
                let na = self.build(ca, replace_neighbor);
                let nb = self.build(cb, replace_neighbor);
                if nc == cc && na == ca && nb == cb {
                    ct
                } else {
                    self.theory.make_choose(nc, na, nb)
                }
            }
            TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
                let is_switch = matches!(node, TermEnode::Switch(..));
                let cx = self.theory.find(x);
                let nx = self.build(cx, replace_neighbor);
                let elems = expand_term_list(self.list_shapes, &mut self.theory.uf.slots, xs);
                let mut any_chg = nx != cx;
                let mut new_elems = Vec::with_capacity(elems.len());
                for el in elems {
                    let cel = self.theory.find(el);
                    let nel = self.build(cel, replace_neighbor);
                    any_chg |= nel != cel;
                    new_elems.push(nel);
                }
                if !any_chg {
                    ct
                } else {
                    let tv = make_term_list(self.theory, &new_elems);
                    let built = if is_switch {
                        self.theory.make_switch(nx, tv)
                    } else {
                        self.theory.make_pick(nx, tv)
                    };
                    if let Some(m) = self.theory.term_meta_.get_analysis(ct.id) {
                        self.theory.insert_term_meta((built, m));
                    }
                    built
                }
            }
            TermEnode::Items(xs) => {
                let elems = expand_term_list(self.list_shapes, &mut self.theory.uf.slots, xs);
                let mut any_chg = false;
                let mut new_elems = Vec::with_capacity(elems.len());
                for el in elems {
                    let cel = self.theory.find(el);
                    let nel = self.build(cel, replace_neighbor);
                    any_chg |= nel != cel;
                    new_elems.push(nel);
                }
                if !any_chg {
                    ct
                } else {
                    let tv = make_term_list(self.theory, &new_elems);
                    let built = self.theory.make_items(tv);
                    if let Some(m) = self.theory.term_meta_.get_analysis(ct.id) {
                        self.theory.insert_term_meta((built, m));
                    }
                    built
                }
            }
            TermEnode::Index(s, lo, hi, shared, limit) => {
                let clo = self.theory.find(lo);
                let chi = self.theory.find(hi);
                let nlo = self.build(clo, replace_neighbor);
                let nhi = self.build(chi, replace_neighbor);
                if nlo == clo && nhi == chi {
                    ct
                } else {
                    self.theory.make_index(s, nlo, nhi, shared, limit)
                }
            }
            TermEnode::Fold(op, s, j, b, f, d)
            | TermEnode::GuardedFold(op, s, j, b, f, d, _)
            | TermEnode::PackedFold(op, s, j, b, f, d, _) => {
                let cj = self.theory.find(j);
                let cb = self.theory.find(b);
                let cf = self.theory.find(f);
                let cd = self.theory.find(d);
                let nj = self.build(cj, replace_neighbor);
                let nb = self.build(cb, replace_neighbor);
                let nf = self.build(cf, replace_neighbor);
                let nd = self.build(cd, replace_neighbor);
                if nj == cj && nb == cb && nf == cf && nd == cd {
                    ct
                } else {
                    self.theory.make_fold(op, s, nj, nb, nf, nd)
                }
            }
            TermEnode::Read(e, p, m, idx) => {
                let ci = self.theory.find(idx);
                let ni = self.build(ci, replace_neighbor);
                if ni == ci {
                    ct
                } else {
                    self.theory.make_read(e, p, m, ni)
                }
            }
            TermEnode::Scan(e, p, d, a, b) => {
                let ca = self.theory.find(a);
                let cb = self.theory.find(b);
                let na = self.build(ca, replace_neighbor);
                let nb = self.build(cb, replace_neighbor);
                if na == ca && nb == cb {
                    ct
                } else {
                    self.theory.make_scan(e, p, d, na, nb)
                }
            }
            TermEnode::Tap(e, p, m, idx, w, sh, val) => {
                let ci = self.theory.find(idx);
                let cw = self.theory.find(w);
                let cs = self.theory.find(sh);
                let cv = self.theory.find(val);
                let ni = self.build(ci, replace_neighbor);
                let nw = self.build(cw, replace_neighbor);
                let ns = self.build(cs, replace_neighbor);
                let nv = self.build(cv, replace_neighbor);
                if ni == ci && nw == cw && ns == cs && nv == cv {
                    ct
                } else {
                    self.theory.make_tap(e, p, m, ni, nw, ns, nv)
                }
            }
        };
        self.memo.insert((ct, replace_neighbor), out);
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn register_probes_for_witness(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    best: &[Option<(u128, ShapeEnode)>],
    overrides: &HashMap<Term, ShapeEnode>,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    env_bindings: &HashMap<Env, Vec<(Param, Constant)>>,
    root: Term,
    canon_inputs: &[Signal],
    sig_black: Signal,
    probes: &mut ProbeMap,
) {
    if canon_inputs.contains(&sig_black) {
        return;
    }
    let key = (root, canon_inputs.to_vec());
    if probes.contains_key(&key) {
        return;
    }
    let black_term = theory.global_black();
    let none_root = theory.uf.term_.find_root_imm(theory.global_none().id);
    let root_applied = Applied::closed(root);

    let dark_t = {
        let mut b = SignalProbeBuilder {
            theory,
            interner,
            best,
            overrides,
            list_shapes,
            env_bindings,
            black_sigs: canon_inputs,
            black_term,
            none_root,
            memo: HashMap::new(),
        };
        b.build(root_applied, false)
    };

    let mut port_ts = Vec::new();
    if canon_inputs.len() >= 2 {
        port_ts.reserve(canon_inputs.len());
        for &inp in canon_inputs {
            let mut b = SignalProbeBuilder {
                theory,
                interner,
                best,
                overrides,
                list_shapes,
                env_bindings,
                black_sigs: std::slice::from_ref(&inp),
                black_term,
                none_root,
                memo: HashMap::new(),
            };
            port_ts.push(b.build(root_applied, false));
        }
    }

    probes.insert(key, (dark_t, port_ts));
}

/// Extract fused [`SignalSlots`] witnesses from an ALREADY-saturated `Theory`
/// using a specific `active_fuse_targets` penalty set (zero re-saturation!).
#[allow(clippy::too_many_arguments)]
fn extract_fused_view(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    session: &SignalSession,
    live_mid: &LiveSignals,
    op_children: &HashMap<Signal, Vec<Signal>>,
    initial_term_count: u32,
    stage1_guards: &HashMap<Term, Stage1GuardEntry>,
    meta: &[TermMeta],
    active_fuse_targets: &HashSet<Signal>,
    profile: crate::TargetProfile,
    op_seen: &mut HashMap<usize, HashSet<(Vec<Signal>, u128)>>,
    op_witnesses: &mut HashMap<usize, Vec<(Term, SignalSlots)>>,
    probe_terms: &mut ProbeMap,
) {
    if active_fuse_targets.is_empty() {
        return;
    }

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

    let mut fused_roots: Vec<Applied<Term>> = Vec::with_capacity(consumer_ops.len());
    let mut seen_r: HashSet<Term> = HashSet::new();
    for &op_id in &consumer_ops {
        let r = theory.find(session.ops[op_id].body_spec);
        if seen_r.insert(r.id) {
            fused_roots.push(r);
        }
    }

    let mut extract_roots = fused_roots.clone();
    for &raw_r in &fused_roots {
        let canon = theory.find(raw_r);
        if let Some(&(g, val, fast_c)) = stage1_guards.get(&canon.id) {
            extract_roots.push(g);
            extract_roots.push(val);
            extract_roots.push(fast_c);
        }
    }

    let extraction = prepare_extraction_with_fuse(
        theory,
        &extract_roots,
        initial_term_count,
        active_fuse_targets.clone(),
        profile,
    );
    let mut dag_scratch_f = DagScratch::new(&extraction.best);

    let mut fused_ov_map: HashMap<Term, HashMap<Term, ShapeEnode>> = HashMap::new();
    let mut fused_fast_map = HashMap::new();
    for &raw_r in &fused_roots {
        let canon = theory.find(raw_r);
        let ov = extraction.refine_root_dag(theory, canon.id, &mut dag_scratch_f);
        fused_ov_map.entry(canon.id).or_insert(ov);
        if let Some(&(g, val, fast_c)) = stage1_guards.get(&canon.id)
            && !fused_fast_map.contains_key(&canon.id)
        {
            let fast_ov = extraction.refine_root_dag(theory, fast_c.id, &mut dag_scratch_f);
            fused_fast_map.insert(canon.id, (g, val, fast_c, fast_ov));
        }
    }

    let mut new_probe_jobs: Vec<(Term, Vec<Signal>)> = Vec::new();
    {
        let env_bindings = &session.env_bindings;
        let lookup = |env: Env, slot: u32| -> (&Param, &Constant) {
            let pair = &env_bindings[&env][slot as usize];
            (&pair.0, &pair.1)
        };
        let view_f = TheoryExtractView {
            theory,
            interner,
            best: &extraction.best,
            list_shapes: &extraction.list_shapes,
            meta,
        };

        for &op_id in &consumer_ops {
            let op = &session.ops[op_id];
            let spec_c = Applied::closed(theory.uf.term_.find_root_imm(op.body_spec.id));
            let spec_ov = &fused_ov_map[&spec_c.id];
            let spec_guard = fused_fast_map
                .get(&spec_c.id)
                .map(|(g, val, fast, fast_ov)| Stage1Guard {
                    guard: *g,
                    val: *val,
                    fast: *fast,
                    fast_overrides: fast_ov,
                });
            let seen = op_seen.entry(op_id).or_default();
            let list = op_witnesses.entry(op_id).or_default();
            let start = list.len();
            extract_signal_witnesses(
                &view_f,
                &extraction,
                spec_c,
                spec_ov,
                spec_guard.as_ref(),
                &mut dag_scratch_f,
                &lookup,
                seen,
                list,
            );
            for (r_id, ss) in &list[start..] {
                let canon_inputs: Vec<Signal> = ss
                    .inputs
                    .iter()
                    .map(|&s| theory.uf.signal_.find_imm(s))
                    .collect();
                new_probe_jobs.push((*r_id, canon_inputs));
            }
        }
    }

    let sig_black = theory.find(theory.global_sig_black());
    for (root_id, canon_inputs) in new_probe_jobs {
        register_probes_for_witness(
            theory,
            interner,
            &extraction.best,
            &fused_ov_map[&root_id],
            &extraction.list_shapes,
            &session.env_bindings,
            root_id,
            &canon_inputs,
            sig_black,
            probe_terms,
        );
    }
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
                profile: self.db.profile,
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
        theory.pause_best_term();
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

        theory.resume_best_term();
        theory.canonicalize(interner);
        theory.step_black_scans(interner);

        // 5. Phase 1: Whole-show pre-fuse `Term` + `Signal` saturation & unfused extraction.
        let root_c = theory.find(root_sig);
        let live_pre = LiveSignals::collect(theory, root_c);

        let mut op_witnesses: HashMap<usize, Vec<(Term, SignalSlots)>> = HashMap::new();
        let mut op_seen: HashMap<usize, HashSet<(Vec<Signal>, u128)>> = HashMap::new();
        let mut probe_terms: ProbeMap = HashMap::new();
        let mut fusion_count = 0u32;

        if !live_pre.live_op_ids.is_empty() {
            let mut pre_roots: Vec<Applied<Term>> =
                Vec::with_capacity(live_pre.live_op_ids.len() * 2);
            let mut root_index: HashMap<Term, usize> = HashMap::new();
            for &op_id in &live_pre.live_op_ids {
                let op = &session.ops[op_id];
                let spec_c = theory.find(op.body_spec);
                if let std::collections::hash_map::Entry::Vacant(e) = root_index.entry(spec_c.id) {
                    e.insert(pre_roots.len());
                    pre_roots.push(spec_c);
                }
                if op.has_distinct_spec {
                    let gen_c = theory.find(op.body_gen);
                    if let std::collections::hash_map::Entry::Vacant(e) = root_index.entry(gen_c.id)
                    {
                        e.insert(pre_roots.len());
                        pre_roots.push(gen_c);
                    }
                }
            }

            let empty_fuse = HashSet::new();
            let mut fuse_cfg = FuseConfig::new(root_sig, MAX_FUSIONS);
            let sat = search::saturate_roots(
                theory,
                interner,
                &pre_roots,
                true,
                &empty_fuse,
                Some(&mut fuse_cfg),
                self.db.profile,
            );

            let root_c = theory.find(root_sig);
            let live_mid = LiveSignals::collect(theory, root_c);

            let mut meta = vec![TermMeta::default(); theory.uf.term_.len()];
            for (t, m) in theory.term_meta_.iter_all() {
                meta[theory.uf.term_.find_root_imm(t.id).0 as usize] = m;
            }
            let mut dag_scratch = DagScratch::new(&sat.extraction.best);

            let mut base_ov_map: HashMap<Term, HashMap<Term, ShapeEnode>> = HashMap::new();
            let mut fast_ov_map = HashMap::new();
            for &raw_r in &pre_roots {
                let canon = theory.find(raw_r);
                let ov = sat
                    .extraction
                    .refine_root_dag(theory, canon.id, &mut dag_scratch);
                base_ov_map.entry(canon.id).or_insert(ov);
                if let Some(&(g, val, fast_c)) = sat.stage1_guards.get(&canon.id)
                    && !fast_ov_map.contains_key(&canon.id)
                {
                    let fast_ov =
                        sat.extraction
                            .refine_root_dag(theory, fast_c.id, &mut dag_scratch);
                    fast_ov_map.insert(canon.id, (g, val, fast_c, fast_ov));
                }
            }

            // Extract unfused `SignalSlots` for every live `SigOp`.
            let mut unfused_probe_jobs: Vec<(Term, Vec<Signal>)> = Vec::new();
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
                    list_shapes: &sat.extraction.list_shapes,
                    meta: &meta,
                };
                for &op_id in &live_mid.live_op_ids {
                    let op = &session.ops[op_id];
                    let seen = op_seen.entry(op_id).or_default();
                    let list = op_witnesses.entry(op_id).or_default();
                    let start = list.len();

                    let spec_c = Applied::closed(theory.uf.term_.find_root_imm(op.body_spec.id));
                    let spec_ov = &base_ov_map[&spec_c.id];
                    let spec_guard =
                        fast_ov_map
                            .get(&spec_c.id)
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
                        let gen_c = Applied::closed(theory.uf.term_.find_root_imm(op.body_gen.id));
                        if gen_c != spec_c {
                            let gen_ov = &base_ov_map[&gen_c.id];
                            let gen_guard =
                                fast_ov_map.get(&gen_c.id).map(|(g, val, fast, fast_ov)| {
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

                    for (r_id, ss) in &list[start..] {
                        let canon_inputs: Vec<Signal> = ss
                            .inputs
                            .iter()
                            .map(|&s| theory.uf.signal_.find_imm(s))
                            .collect();
                        unfused_probe_jobs.push((*r_id, canon_inputs));
                    }
                }
            }

            let sig_black_mid = theory.find(theory.global_sig_black());
            for (root_id, canon_inputs) in unfused_probe_jobs {
                register_probes_for_witness(
                    theory,
                    interner,
                    &sat.extraction.best,
                    &base_ov_map[&root_id],
                    &sat.extraction.list_shapes,
                    &session.env_bindings,
                    root_id,
                    &canon_inputs,
                    sig_black_mid,
                    &mut probe_terms,
                );
            }

            // 6. Extract fused `Op(Op)` and `Op(Mix)` witnesses directly from the
            //    single already-saturated `Theory` (zero additional saturation passes!).
            let mut op_children: HashMap<Signal, Vec<Signal>> = HashMap::new();
            for (&sig_c, op_ids) in &live_mid.ops {
                let mut ch: Vec<Signal> = Vec::new();
                for &op_id in op_ids {
                    if let Some(ws) = op_witnesses.get(&op_id) {
                        for (_, ss) in ws {
                            for &inp in &ss.inputs {
                                ch.push(theory.find(inp));
                            }
                        }
                    }
                }
                ch.sort_unstable();
                ch.dedup();
                op_children.insert(sig_c, ch);
            }

            if !fuse_cfg.op_fuse_targets.is_empty() {
                extract_fused_view(
                    theory,
                    interner,
                    &session,
                    &live_mid,
                    &op_children,
                    sat.initial_term_count,
                    &sat.stage1_guards,
                    &meta,
                    &fuse_cfg.op_fuse_targets,
                    self.db.profile,
                    &mut op_seen,
                    &mut op_witnesses,
                    &mut probe_terms,
                );
            }

            if !fuse_cfg.mix_fuse_targets.is_empty() {
                let all_fuse_targets = fuse_cfg.all_targets();
                extract_fused_view(
                    theory,
                    interner,
                    &session,
                    &live_mid,
                    &op_children,
                    sat.initial_term_count,
                    &sat.stage1_guards,
                    &meta,
                    &all_fuse_targets,
                    self.db.profile,
                    &mut op_seen,
                    &mut op_witnesses,
                    &mut probe_terms,
                );
            }

            fusion_count = fuse_cfg.total_fusions() as u32;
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
            for (root_id, mut ss) in ws {
                for inp in &mut ss.inputs {
                    *inp = theory.find(*inp);
                }
                if ss.inputs.contains(&sig_black) || ss.inputs.contains(&sig_c) {
                    continue;
                }
                if dedup.insert((ss.inputs.clone(), ss.slots.fingerprint)) {
                    let finite_nonneg = ss
                        .inputs
                        .iter()
                        .all(|&inp| SignalSession::is_sig_nonneg(theory, inp));
                    let probe_key = (root_id, ss.inputs.clone());
                    list.push(ExtractedOpWitness {
                        site: op.site,
                        finite_nonneg,
                        signal_slots: ss,
                        probe_key,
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

        // Resolve `dark` and `black_ports` directly inside the live `Theory`
        // (zero `Slots -> scratch Theory` round-trip!).
        if !class_ops.is_empty() {
            theory.canonicalize(interner);
            let none_root = theory.uf.term_.find_root_imm(theory.global_none().id);

            let collect_probe_state = |theory: &Theory| {
                let black_c = theory.uf.term_.find_root_imm(theory.global_black().id);
                let mut meta = vec![TermMeta::default(); theory.uf.term_.len()];
                for (t, m) in theory.term_meta_.iter_all() {
                    let idx = theory.uf.term_.find_root_imm(t.id).0 as usize;
                    if idx < meta.len() {
                        meta[idx] = m;
                    }
                }
                let mut read_sig_of: HashMap<Term, Vec<Signal>> = HashMap::new();
                for (s, mode, idx, out) in theory.read_sig_.iter_all() {
                    if mode == Name::Current && theory.uf.term_.find_root_imm(idx.id) == none_root {
                        let sc = theory.uf.signal_.find_imm(s);
                        let out_c = theory.uf.term_.find_root_imm(out.id);
                        let entry = read_sig_of.entry(out_c).or_default();
                        if !entry.contains(&sc) {
                            entry.push(sc);
                        }
                    }
                }
                (black_c, meta, read_sig_of)
            };

            let (mut black_c, mut probe_meta, mut read_sig_of) = collect_probe_state(theory);
            let mut unresolved: Vec<Applied<Term>> = Vec::new();
            let mut seen_unresolved: HashSet<Term> = HashSet::new();
            for list in class_ops.values() {
                for w in list {
                    let Some((dark_t, port_ts)) = probe_terms.get(&w.probe_key) else {
                        continue;
                    };
                    let dc = theory.find(*dark_t);
                    if dc.id != black_c
                        && probe_meta[dc.id.0 as usize].const_datum == NO_DATUM
                        && seen_unresolved.insert(dc.id)
                    {
                        unresolved.push(dc);
                    }
                    for (p, &pt) in port_ts.iter().enumerate() {
                        let pc = theory.find(pt);
                        let is_passthrough = read_sig_of.get(&pc.id).is_some_and(|sigs| {
                            w.signal_slots
                                .inputs
                                .iter()
                                .enumerate()
                                .any(|(r, inp)| r != p && sigs.contains(inp))
                        });
                        if pc.id != black_c
                            && probe_meta[pc.id.0 as usize].const_datum == NO_DATUM
                            && !is_passthrough
                            && seen_unresolved.insert(pc.id)
                        {
                            unresolved.push(pc);
                        }
                    }
                }
            }

            if !unresolved.is_empty() {
                let empty_fuse = HashSet::new();
                let _ = search::saturate_roots(
                    theory,
                    interner,
                    &unresolved,
                    false,
                    &empty_fuse,
                    None,
                    self.db.profile,
                );
                (black_c, probe_meta, read_sig_of) = collect_probe_state(theory);
            }

            for list in class_ops.values_mut() {
                for w in list.iter_mut() {
                    let arity = w.signal_slots.inputs.len();
                    if arity >= 2 {
                        w.black_ports = vec![PortBlack::Run; arity].into_boxed_slice();
                    }
                    let Some((dark_t, port_ts)) = probe_terms.get(&w.probe_key) else {
                        continue;
                    };
                    let dc = theory.uf.term_.find_root_imm(dark_t.id);
                    if dc == black_c {
                        w.dark = Some(Color::BLACK);
                    } else {
                        let mt = probe_meta[dc.0 as usize];
                        if mt.const_datum != NO_DATUM
                            && let Value::Color(col) = interner.datum_ref(mt.const_datum).value
                        {
                            w.dark = Some(col);
                        }
                    }
                    for (p, &pt) in port_ts.iter().enumerate() {
                        let pc = theory.uf.term_.find_root_imm(pt.id);
                        if pc == black_c {
                            w.black_ports[p] = PortBlack::Black;
                            continue;
                        }
                        let mt = probe_meta[pc.0 as usize];
                        if mt.const_datum != NO_DATUM
                            && let Value::Color(col) = interner.datum_ref(mt.const_datum).value
                        {
                            w.black_ports[p] = if col == Color::BLACK {
                                PortBlack::Black
                            } else {
                                PortBlack::Run
                            };
                            continue;
                        }
                        if let Some(sigs) = read_sig_of.get(&pc)
                            && let Some(r) = w
                                .signal_slots
                                .inputs
                                .iter()
                                .enumerate()
                                .find_map(|(r, inp)| (r != p && sigs.contains(inp)).then_some(r))
                        {
                            w.black_ports[p] = PortBlack::PassThrough(r);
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
                    let baseline = self.db.profile == crate::TargetProfile::GpuWgsl;
                    let choices =
                        place_slots(vec![w.signal_slots.slots], baseline).into_boxed_slice();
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
