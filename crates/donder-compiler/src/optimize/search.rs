//! Whole-show, subsumption-driven native equality saturation on `Term` and `Signal`.
//!
//! Pending searched bodies are exported from [`crate::store::TermStore`] (or directly
//! from [`Slots`] for dark/black-port probes), solved together inside
//! AOT-compiled `oatlog` theories (`donder-esat`), and extracted directly to
//! VM [`Slots`].
use super::{
    Name,
    cull::run_cull_and_stencil_incremental,
    dag_extract::{DagScratch, ExtractionState, prepare_extraction_with_fuse},
};
use crate::{
    store::{TermStore, shapes::CoeffRef},
    vm::{Slots, Stage1Guard, TheoryExtractView, VReg},
};
use donder_esat::{
    Band,
    engine::{
        Env, META_HAS_ORDERED, META_HAS_VARYING, NO_DATUM, SearchInterner, ShapeEnode, Signal,
        TY_COLOR, Term, TermEnode, TermMeta, Theory, collect_term_list_shapes, compose_env,
        compose_shape_env, expand_term_list_readonly, is_varying_domain, lift_shape_enode,
        lookup_env, make_term_list,
    },
    runtime::{Applied, EclassProvider, Relation, Slot},
    stage,
};
use donder_language::{
    ir::{Constant, Domain, Param},
    values::{Color, Type, Value},
};
use std::collections::{HashMap, HashSet};

const MAX_ROUNDS: usize = 20;
const MAX_UNIONS_PER_BODY: usize = 64;
const MAX_GROWTH_PER_BODY: usize = 512;

type OpenExportMemo = HashMap<(Term, bool, Vec<(Slot, Slot)>), Applied<Term>>;
type OpenSignalMemo = HashMap<(Term, Vec<(Slot, Slot)>, bool), Applied<Term>>;
pub(crate) type Stage1GuardEntry = (Applied<Term>, Applied<Term>, Applied<Term>);
type CompiledSlotsBatch = Vec<Vec<(Box<[usize]>, Slots)>>;
type Stage1GuardWithOverrides = (
    Applied<Term>,
    Applied<Term>,
    Applied<Term>,
    HashMap<Term, ShapeEnode>,
);
type SpecQuad = (Applied<Term>, Applied<Term>, Applied<Term>, Applied<Term>);

/// Reusable scratch maps for exporting `TermStore` terms and environments into a `Theory`.
#[derive(Default)]
struct ExportMaps {
    env_to_dst: HashMap<(Env, bool), Env>,
    env_rev: Vec<Env>,
    copied_params: HashSet<(Env, u32)>,
    closed_memo: HashMap<(Term, bool), Applied<Term>>,
    open_memo: OpenExportMemo,
}

/// Reset or allocate the reusable `(Theory, SearchInterner)` pair.
pub(crate) fn open_theory(
    state: &mut Option<(Theory, SearchInterner)>,
) -> (&mut Theory, &mut SearchInterner) {
    match state {
        Some(pair) => {
            pair.1.reset();
            pair.0.reset(&mut pair.1);
            (&mut pair.0, &mut pair.1)
        }
        None => {
            let mut interner = SearchInterner::new();
            let theory = Theory::new(&mut interner);
            let pair = state.insert((theory, interner));
            (&mut pair.0, &mut pair.1)
        }
    }
}

/// Direct e-graph probe result for operator `dark` / `black_ports` checks
/// without reconstructing back into `ir::Arena`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PortProbe {
    Black,
    PassThrough(u32),
    ConstColor(Color),
    Other,
}

/// One body compilation request for direct `Theory -> Slots` extraction.
pub(crate) struct CompileBodyJob<'a> {
    pub(crate) root: Applied<Term>,
    pub(crate) finite_nonneg: bool,
    pub(crate) env: Env,
    pub(crate) params: &'a [Param],
    pub(crate) inputs: u32,
    pub(crate) keep_all: bool,
    pub(crate) bake: &'a [(usize, Constant)],
}

/// Saturation + extraction artifacts for a batch of roots in an open [`Theory`].
pub(crate) struct SaturatedRoots {
    pub(crate) extraction: ExtractionState,
    pub(crate) stage1_guards: HashMap<Term, Stage1GuardEntry>,
    pub(crate) initial_term_count: u32,
}

/// Incremental whole-show `Signal` fusion state driven inside the unified
/// [`saturate_roots`] loop.
pub(crate) struct FuseConfig {
    pub(crate) root_sig: Signal,
    pub(crate) max_fusions: usize,
    pub(crate) op_fuse_targets: HashSet<Signal>,
    pub(crate) mix_fuse_targets: HashSet<Signal>,
    fused_parent: HashMap<Signal, Signal>,
}

impl FuseConfig {
    pub(crate) fn new(root_sig: Signal, max_fusions: usize) -> Self {
        Self {
            root_sig,
            max_fusions,
            op_fuse_targets: HashSet::new(),
            mix_fuse_targets: HashSet::new(),
            fused_parent: HashMap::new(),
        }
    }

    pub(crate) fn total_fusions(&self) -> usize {
        self.op_fuse_targets.len() + self.mix_fuse_targets.len()
    }

    pub(crate) fn all_targets(&self) -> HashSet<Signal> {
        let mut all = self.op_fuse_targets.clone();
        all.extend(self.mix_fuse_targets.iter().copied());
        all
    }
}

fn copy_store_meta(
    store: &TermStore,
    root: Term,
    dst: Applied<Term>,
    theory: &mut Theory,
    interner: &mut SearchInterner,
) {
    let m = store.meta_of_root(root);
    let ty_id = interner.intern_ty(store.ty_of_root(root));
    let flags = m.flags & (META_HAS_ORDERED | META_HAS_VARYING);
    theory.insert_term_meta((
        dst,
        TermMeta::with_facts(ty_id, m.min_stage, m.bounds, flags),
    ));
}

struct SignalExporter<'a> {
    store: &'a TermStore,
    none_term: Applied<Term>,
    black_term: Applied<Term>,
    sig_black: Signal,
    op_env: Env,
    signals: &'a [Signal],
    bake_scalars: Option<&'a [Constant]>,
    theory: &'a mut Theory,
    interner: &'a mut SearchInterner,
    memo_closed: HashMap<(Term, bool), Applied<Term>>,
    memo_open: OpenSignalMemo,
}

impl SignalExporter<'_> {
    fn export_applied(
        &mut self,
        t: Applied<Term>,
        parent_env: &[(Slot, Slot)],
        replace_neighbor: bool,
    ) -> Applied<Term> {
        let cur_env = compose_env(&self.store.theory.uf.slots, t.map, parent_env);
        self.export_in_env(t.id, &cur_env, replace_neighbor)
    }

    fn export_in_env(
        &mut self,
        raw_id: Term,
        cur_env: &[(Slot, Slot)],
        replace_neighbor: bool,
    ) -> Applied<Term> {
        let r = self.store.theory.uf.term_.find_root_imm(raw_id);
        if cur_env.is_empty() {
            if let Some(&mapped) = self.memo_closed.get(&(r, replace_neighbor)) {
                return mapped;
            }
        } else if let Some(&mapped) = self.memo_open.get(&(r, cur_env.to_vec(), replace_neighbor)) {
            return mapped;
        }

        let shape = self
            .store
            .shape_enode_by_root(r)
            .unwrap_or_else(|| unreachable!("missing shape for TermStore root"));
        let node_env = compose_shape_env(&self.store.theory.uf.slots, shape.val_map, cur_env);

        let out = match shape.node {
            TermEnode::Absent() => self.none_term,
            TermEnode::Const(d) => {
                let c = self.store.interner.datum_ref(d);
                let v = self.interner.intern_datum(c);
                self.theory.make_const(v)
            }
            TermEnode::Param(env_id, slot) => {
                let slot_u = slot as u32;
                if let Some(vals) = self.bake_scalars {
                    let pk = self.store.param_key(env_id, slot_u);
                    if pk.domain == Domain::PARAM
                        && let Some(val) = vals.get(slot_u as usize)
                    {
                        let bake = match (&pk.ty, &val.value) {
                            (Type::Int, Value::Int(_)) => true,
                            (Type::Float, Value::Float(f)) if f.is_finite() => true,
                            _ => false,
                        };
                        if bake {
                            let c = match val.value {
                                Value::Float(0.0) => Constant {
                                    ty: Type::Float,
                                    value: Value::Float(0.0),
                                },
                                _ => val.clone(),
                            };
                            let v = self.interner.intern_datum(&c);
                            let t = self.theory.make_const(v);
                            if cur_env.is_empty() {
                                self.memo_closed.insert((r, replace_neighbor), t);
                            } else {
                                self.memo_open
                                    .insert((r, cur_env.to_vec(), replace_neighbor), t);
                            }
                            return t;
                        }
                    }
                }
                self.theory.make_param(self.op_env, slot)
            }
            TermEnode::Integral(_, slot) => self.theory.make_integral(self.op_env, slot),
            TermEnode::Context(k) => self.theory.make_context(k),
            TermEnode::Unary(k, a) => {
                let ea = self.export_applied(a, &node_env, replace_neighbor);
                self.theory.make_unary(k, ea)
            }
            TermEnode::Binary(k, a, b) => {
                let ar = self.store.theory.uf.term_.find_root_imm(a.id);
                let br = self.store.theory.uf.term_.find_root_imm(b.id);
                let (a, b) = if matches!(
                    k,
                    Name::Add
                        | Name::Multiply
                        | Name::Min
                        | Name::Max
                        | Name::Equal
                        | Name::NotEqual
                ) && ar != br
                    && self.store.ty_of_root(ar) == self.store.ty_of_root(br)
                    && (
                        self.store.is_const(Applied::closed(ar)),
                        std::cmp::Reverse(self.store.meta_of_root(ar).min_stage),
                        ar,
                    ) > (
                        self.store.is_const(Applied::closed(br)),
                        std::cmp::Reverse(self.store.meta_of_root(br).min_stage),
                        br,
                    ) {
                    (b, a)
                } else {
                    (a, b)
                };
                let ea = self.export_applied(a, &node_env, replace_neighbor);
                let eb = self.export_applied(b, &node_env, replace_neighbor);
                self.theory.make_binary(k, ea, eb)
            }
            TermEnode::Ternary(k, a, b, c) => {
                let ea = self.export_applied(a, &node_env, replace_neighbor);
                let eb = self.export_applied(b, &node_env, replace_neighbor);
                let ec = self.export_applied(c, &node_env, replace_neighbor);
                self.theory.make_ternary(k, ea, eb, ec)
            }
            TermEnode::Quaternary(k, a, b, c, d) => {
                let ea = self.export_applied(a, &node_env, replace_neighbor);
                let eb = self.export_applied(b, &node_env, replace_neighbor);
                let ec = self.export_applied(c, &node_env, replace_neighbor);
                let ed = self.export_applied(d, &node_env, replace_neighbor);
                self.theory.make_quaternary(k, ea, eb, ec, ed)
            }
            TermEnode::Choose(a, b, c) => {
                let ea = self.export_applied(a, &node_env, replace_neighbor);
                let eb = self.export_applied(b, &node_env, replace_neighbor);
                let ec = self.export_applied(c, &node_env, replace_neighbor);
                self.theory.make_choose(ea, eb, ec)
            }
            TermEnode::Switch(x, xs) => {
                let ex = self.export_applied(x, &node_env, replace_neighbor);
                let elems = expand_term_list_readonly(
                    &self.store.theory.uf.slots,
                    &self.store.list_shapes,
                    xs,
                    &node_env,
                );
                let mut exs = Vec::with_capacity(elems.len());
                for (el_id, el_env) in elems {
                    exs.push(self.export_in_env(el_id, &el_env, replace_neighbor));
                }
                let v = make_term_list(self.theory, &exs);
                self.theory.make_switch(ex, v)
            }
            TermEnode::Items(xs) => {
                let elems = expand_term_list_readonly(
                    &self.store.theory.uf.slots,
                    &self.store.list_shapes,
                    xs,
                    &node_env,
                );
                let mut exs = Vec::with_capacity(elems.len());
                for (el_id, el_env) in elems {
                    exs.push(self.export_in_env(el_id, &el_env, replace_neighbor));
                }
                let v = make_term_list(self.theory, &exs);
                self.theory.make_items(v)
            }
            TermEnode::Pick(x, xs) => {
                let ex = self.export_applied(x, &node_env, replace_neighbor);
                let elems = expand_term_list_readonly(
                    &self.store.theory.uf.slots,
                    &self.store.list_shapes,
                    xs,
                    &node_env,
                );
                let mut exs = Vec::with_capacity(elems.len());
                for (el_id, el_env) in elems {
                    exs.push(self.export_in_env(el_id, &el_env, replace_neighbor));
                }
                let v = make_term_list(self.theory, &exs);
                self.theory.make_pick(ex, v)
            }
            TermEnode::Index(s, start, end, shared, limit) => {
                let lo = self.export_applied(start, &node_env, replace_neighbor);
                let hi = self.export_applied(end, &node_env, replace_neighbor);
                let dst_s = lookup_env(&node_env, s).unwrap_or_else(|| self.theory.fresh_slot());
                self.theory.make_index(dst_s, lo, hi, shared, limit)
            }
            TermEnode::Fold(op, s, j, body, filter, default) => {
                let dst_s = self.theory.fresh_slot();
                let mut inner_env = node_env;
                if let Some(pos) = inner_env.iter().position(|&(k, _)| k == s) {
                    inner_env[pos] = (s, dst_s);
                } else {
                    inner_env.push((s, dst_s));
                    inner_env.sort_unstable_by_key(|&(k, _)| k);
                }
                let ej = self.export_applied(j, &inner_env, replace_neighbor);
                let eb = self.export_applied(body, &inner_env, replace_neighbor);
                let ef = self.export_applied(filter, &inner_env, replace_neighbor);
                let ed = self.export_applied(default, &inner_env, replace_neighbor);
                self.theory.make_fold(op, dst_s, ej, eb, ef, ed)
            }
            TermEnode::Read(_, port, mode, index) => {
                let sig = self.signals[port as usize];
                if sig == self.sig_black {
                    self.black_term
                } else {
                    let ei = self.export_applied(index, &node_env, replace_neighbor);
                    self.theory.make_read_sig(sig, mode, ei)
                }
            }
            TermEnode::Neighbor(_) => {
                if replace_neighbor {
                    self.black_term
                } else {
                    self.theory.make_neighbor(self.op_env)
                }
            }
            TermEnode::Scan(_, port, dir, decay, body) => {
                let sig = self.signals[port as usize];
                let ed = self.export_applied(decay, &node_env, replace_neighbor);
                if sig == self.sig_black {
                    let eb = self.export_applied(body, &node_env, true);
                    let prod = self.theory.make_binary(Name::Multiply, self.black_term, ed);
                    self.theory.make_binary(Name::Add, prod, eb)
                } else {
                    let eb = self.export_applied(body, &node_env, replace_neighbor);
                    self.theory.make_scan_sig(sig, dir, ed, eb)
                }
            }
            other => unreachable!("unexpected TermStore enode {other:?}"),
        };

        let needs_explicit_meta = match shape.node {
            TermEnode::Switch(..) | TermEnode::Items(..) | TermEnode::Pick(..) => true,
            TermEnode::Fold(Name::Sum, _, j, _, filter, _) => self.store.includes_center(j, filter),
            _ => false,
        };
        if needs_explicit_meta {
            copy_store_meta(self.store, r, out, self.theory, self.interner);
        }

        if cur_env.is_empty() {
            self.memo_closed.insert((r, replace_neighbor), out);
        } else {
            self.memo_open
                .insert((r, cur_env.to_vec(), replace_neighbor), out);
        }
        out
    }
}

/// Export a `TermStore` operator body into a unified `Signal` + `Term` [`Theory`],
/// rewriting `Read`/`Scan` into `ReadSig`/`ScanSig`, folding black ports directly,
/// allocating fresh `:slotted` binder slots so fused operators never collide,
/// and optionally baking `Domain::PARAM` scalar (`Int` / finite `Float`) values as
/// constants.
#[allow(clippy::too_many_arguments)]
pub(crate) fn export_term_signal(
    store: &TermStore,
    root: Applied<Term>,
    op_env: Env,
    signals: &[Signal],
    bake_scalars: Option<&[Constant]>,
    theory: &mut Theory,
    interner: &mut SearchInterner,
) -> Applied<Term> {
    let none_term = theory.global_none();
    let black_term = theory.global_black();
    let sig_black = theory.find(theory.global_sig_black());
    let mut exporter = SignalExporter {
        store,
        none_term,
        black_term,
        sig_black,
        op_env,
        signals,
        bake_scalars,
        theory,
        interner,
        memo_closed: HashMap::new(),
        memo_open: HashMap::new(),
    };
    exporter.export_applied(root, &[], false)
}

/// Register per-environment resource-shape facts (`CurveEmpty`, `CurveFlat`,
/// `CurveSegment`, `CurveCrossing`, `GradFlat`, `GradLinear`) on `theory` and
/// register their coefficient parameter slots on `interner`.
pub(crate) fn register_env_shapes(
    store: &TermStore,
    env_id: Env,
    dst_env: Env,
    theory: &mut Theory,
    interner: &mut SearchInterner,
    copied_params: Option<&mut HashSet<(Env, u32)>>,
) {
    let curves = store.env_curves(env_id);
    let gradients = store.env_gradients(env_id);
    if curves.is_empty() && gradients.is_empty() {
        return;
    }
    let mut copied_params = copied_params;
    let mut register_slot = |slot: u32, interner: &mut SearchInterner| {
        if let Some(set) = copied_params.as_deref_mut()
            && set.insert((dst_env, slot))
        {
            let pk = store.param_key(env_id, slot);
            let ty_id = interner.intern_ty(&pk.ty);
            interner.register_param(
                dst_env.0,
                slot,
                ty_id,
                stage(pk.domain),
                is_varying_domain(pk.domain),
                pk.bounds,
            );
        }
    };
    insert_env_shape_rows(
        curves,
        gradients,
        dst_env,
        theory,
        interner,
        &mut register_slot,
    );
}

fn insert_env_shape_rows(
    curves: &[(u32, crate::store::shapes::CurveInfo)],
    gradients: &[(u32, crate::store::shapes::GradientInfo)],
    dst_env: Env,
    theory: &mut Theory,
    interner: &mut SearchInterner,
    register_slot: &mut impl FnMut(u32, &mut SearchInterner),
) {
    if curves.is_empty() && gradients.is_empty() {
        return;
    }
    let mut coeff_term =
        |c: CoeffRef, theory: &mut Theory, interner: &mut SearchInterner| -> Applied<Term> {
            match c {
                CoeffRef::NegOne => theory.global_neg_one(),
                CoeffRef::Zero => theory.global_zero(),
                CoeffRef::One => theory.global_one(),
                CoeffRef::Slot(slot) => {
                    register_slot(slot, interner);
                    theory.make_param(dst_env, i64::from(slot))
                }
            }
        };

    for &(slot, info) in curves {
        if info.profile.len == 0 {
            theory.insert_curve_empty((dst_env, i64::from(slot)));
        } else if info.profile.flat {
            let t0 = coeff_term(info.slot0, theory, interner);
            let needs_finite = i64::from(info.profile.len != 1);
            theory.insert_curve_flat((dst_env, i64::from(slot), t0, needs_finite));
        } else if info.profile.len == 2 && info.profile.ordered {
            if let Some([a, b, base, slope]) = info.segment {
                let ta = coeff_term(a, theory, interner);
                let tb = coeff_term(b, theory, interner);
                let tbase = coeff_term(base, theory, interner);
                let tslope = coeff_term(slope, theory, interner);
                theory.insert_curve_segment((dst_env, i64::from(slot), ta, tb, tbase, tslope));
            }
            if let Some([bias, scale, lo, hi]) = info.crossing {
                let tbias = coeff_term(bias, theory, interner);
                let tscale = coeff_term(scale, theory, interner);
                let tlo = coeff_term(lo, theory, interner);
                let thi = coeff_term(hi, theory, interner);
                theory.insert_curve_crossing((dst_env, i64::from(slot), tbias, tscale, tlo, thi));
            }
        }
    }

    for &(slot, info) in gradients {
        if info.profile.flat {
            let t0 = coeff_term(info.slot0, theory, interner);
            let needs_finite = i64::from(info.profile.len > 1);
            theory.insert_grad_flat((dst_env, i64::from(slot), t0, needs_finite));
        } else if info.profile.len == 2
            && info.profile.ordered
            && let Some((true, [b_slot, start, inv])) = info.stops
        {
            let ta = coeff_term(info.slot0, theory, interner);
            let tb = coeff_term(b_slot, theory, interner);
            let tstart = coeff_term(start, theory, interner);
            let tinv = coeff_term(inv, theory, interner);
            theory.insert_grad_linear((dst_env, i64::from(slot), ta, tb, tstart, tinv));
        }
    }
}

/// Export a `TermStore` root into `theory`, optionally baking `bake` scalar
/// constants for `bake_env` directly into `Const` enodes.
#[allow(clippy::too_many_arguments)]
fn export_term(
    store: &TermStore,
    root: Applied<Term>,
    finite_nonneg: bool,
    bake_env: Env,
    bake: &[(usize, Constant)],
    theory: &mut Theory,
    interner: &mut SearchInterner,
    maps: &mut ExportMaps,
) -> Applied<Term> {
    let none_term = theory.global_none();
    if bake.is_empty() {
        let mut exporter = StoreExporter {
            store,
            none_term,
            finite_nonneg,
            bake_env,
            bake,
            theory,
            interner,
            closed_memo: &mut maps.closed_memo,
            open_memo: &mut maps.open_memo,
            envs: &mut maps.env_to_dst,
            env_rev: &mut maps.env_rev,
            copied_params: &mut maps.copied_params,
        };
        exporter.export_applied(root, &[])
    } else {
        let mut local_closed = HashMap::new();
        let mut local_open = HashMap::new();
        let mut exporter = StoreExporter {
            store,
            none_term,
            finite_nonneg,
            bake_env,
            bake,
            theory,
            interner,
            closed_memo: &mut local_closed,
            open_memo: &mut local_open,
            envs: &mut maps.env_to_dst,
            env_rev: &mut maps.env_rev,
            copied_params: &mut maps.copied_params,
        };
        exporter.export_applied(root, &[])
    }
}

/// Eliminate any `ScanSig($sig_black, dir, decay, body)` rows by substituting
/// `Neighbor -> $black` inside `body`, unioning with `black * decay + body'`,
/// and subsuming the black `ScanSig`.
pub(crate) fn eliminate_black_scans(theory: &mut Theory, interner: &mut SearchInterner) -> bool {
    let sig_black = theory.uf.signal_.find_imm(theory.global_sig_black());
    let mut black_scans = Vec::new();
    for (sig, dir, decay, body, out) in theory.scan_sig_.iter_all() {
        if theory.uf.signal_.find_imm(sig) == sig_black {
            black_scans.push((sig, dir, decay, body, out));
        }
    }
    if black_scans.is_empty() {
        return false;
    }

    let num_terms = theory.uf.term_.len();
    let mut enodes = vec![None; num_terms];
    for (i, slot) in enodes.iter_mut().enumerate() {
        if let Some((_, val, node)) = theory.best_term(Term(i as u32)) {
            *slot = Some(ShapeEnode {
                val_map: val.map,
                node,
            });
        }
    }

    let black = theory.global_black();
    let mut memo: HashMap<Applied<Term>, Applied<Term>> = HashMap::new();
    for (sig, dir, raw_decay, raw_body, raw_out) in black_scans {
        let decay = theory.find(raw_decay);
        let body = theory.find(raw_body);
        let out = theory.find(raw_out);
        let body_sub = subst_neighbor_black(theory, &enodes, body, black, &mut memo);
        let prod = theory.make_binary(Name::Multiply, black, decay);
        let sum = theory.make_binary(Name::Add, prod, body_sub);
        theory.union(out, sum);
        theory.subsume_scan_sig((sig, dir, raw_decay, raw_body));
    }
    theory.canonicalize(interner);
    true
}

fn subst_neighbor_black(
    theory: &mut Theory,
    enodes: &[Option<ShapeEnode>],
    t: Applied<Term>,
    black: Applied<Term>,
    memo: &mut HashMap<Applied<Term>, Applied<Term>>,
) -> Applied<Term> {
    let ct = theory.find(t);
    if let Some(&mapped) = memo.get(&ct) {
        return mapped;
    }
    let Some(shape) = enodes.get(ct.id.0 as usize).copied().flatten() else {
        return ct;
    };
    let node = lift_shape_enode(&mut theory.uf.slots, ct.map, shape);
    let out = match node {
        TermEnode::Neighbor(_) => black,
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_) => ct,
        TermEnode::Unary(op, a) => {
            let ca = theory.find(a);
            let na = subst_neighbor_black(theory, enodes, ca, black, memo);
            if na == ca {
                ct
            } else {
                theory.make_unary(op, na)
            }
        }
        TermEnode::Binary(op, a, b) => {
            let ca = theory.find(a);
            let cb = theory.find(b);
            let na = subst_neighbor_black(theory, enodes, ca, black, memo);
            let nb = subst_neighbor_black(theory, enodes, cb, black, memo);
            if na == ca && nb == cb {
                ct
            } else {
                theory.make_binary(op, na, nb)
            }
        }
        TermEnode::Ternary(op, a, b, c) => {
            let ca = theory.find(a);
            let cb = theory.find(b);
            let cc = theory.find(c);
            let na = subst_neighbor_black(theory, enodes, ca, black, memo);
            let nb = subst_neighbor_black(theory, enodes, cb, black, memo);
            let nc = subst_neighbor_black(theory, enodes, cc, black, memo);
            if na == ca && nb == cb && nc == cc {
                ct
            } else {
                theory.make_ternary(op, na, nb, nc)
            }
        }
        TermEnode::Quaternary(op, a, b, c, d) => {
            let ca = theory.find(a);
            let cb = theory.find(b);
            let cc = theory.find(c);
            let cd = theory.find(d);
            let na = subst_neighbor_black(theory, enodes, ca, black, memo);
            let nb = subst_neighbor_black(theory, enodes, cb, black, memo);
            let nc = subst_neighbor_black(theory, enodes, cc, black, memo);
            let nd = subst_neighbor_black(theory, enodes, cd, black, memo);
            if na == ca && nb == cb && nc == cc && nd == cd {
                ct
            } else {
                theory.make_quaternary(op, na, nb, nc, nd)
            }
        }
        TermEnode::Choose(c, a, b) => {
            let cc = theory.find(c);
            let ca = theory.find(a);
            let cb = theory.find(b);
            let nc = subst_neighbor_black(theory, enodes, cc, black, memo);
            let na = subst_neighbor_black(theory, enodes, ca, black, memo);
            let nb = subst_neighbor_black(theory, enodes, cb, black, memo);
            if nc == cc && na == ca && nb == cb {
                ct
            } else {
                theory.make_choose(nc, na, nb)
            }
        }
        _ => ct,
    };
    memo.insert(ct, out);
    out
}

fn seed_spec_roots(
    theory: &mut Theory,
    batch_roots: &[Applied<Term>],
    seeded: &mut HashSet<Term>,
) -> bool {
    let canon_roots: Vec<Applied<Term>> = batch_roots.iter().map(|&r| theory.find(r)).collect();
    let mut unseeded: HashSet<Term> = HashSet::new();
    for &c in &canon_roots {
        if !seeded.contains(&c.id) {
            unseeded.insert(c.id);
        }
    }
    if unseeded.is_empty() {
        return false;
    }

    let mut root_metas: HashMap<Term, TermMeta> = HashMap::new();
    let mut stage_of: HashMap<Term, u8> = HashMap::new();
    for (t, m) in theory.term_meta_.iter_all() {
        let ct = theory.uf.term_.find_root_imm(t.id);
        if unseeded.contains(&ct) {
            root_metas.insert(ct, m);
        }
        stage_of.insert(ct, m.min_stage);
    }

    let mut guarded_roots: HashSet<Term> = HashSet::new();
    for (c, _, _, out) in theory.choose_.iter_all() {
        let out_c = theory.uf.term_.find_root_imm(out.id);
        if unseeded.contains(&out_c)
            && stage_of
                .get(&theory.uf.term_.find_root_imm(c.id))
                .copied()
                .unwrap_or(4)
                <= 1
        {
            guarded_roots.insert(out_c);
        }
    }

    let mut inserted = false;
    for &canon in &canon_roots {
        if !seeded.insert(canon.id) {
            continue;
        }
        let Some(&meta) = root_metas.get(&canon.id) else {
            continue;
        };
        if meta.ty != TY_COLOR || meta.min_stage < 4 || guarded_roots.contains(&canon.id) {
            continue;
        }
        theory.insert_body_root((canon,));
        inserted = true;
    }
    inserted
}

fn resolve_fused_parent(fused_parent: &HashMap<Signal, Signal>, mut s: Signal) -> Signal {
    for _ in 0..64 {
        let Some(&p) = fused_parent.get(&s) else {
            break;
        };
        if p == s {
            break;
        }
        s = p;
    }
    s
}

/// Discover newly-exclusive `SigOp` and `SigMix` producers directly from
/// `theory.best_term(...)` and run one `step_fuse` inside the unified
/// saturation loop.
fn step_signal_fusion(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    cfg: &mut FuseConfig,
) -> bool {
    let uf = &theory.uf.signal_;
    let sig_black = uf.find_imm(theory.global_sig_black());
    let root_c = uf.find_imm(cfg.root_sig);
    if root_c == sig_black {
        return false;
    }

    // Re-canonicalize previously recorded fusion sets under any new Signal unions.
    cfg.op_fuse_targets = cfg
        .op_fuse_targets
        .iter()
        .map(|&s| uf.find_imm(s))
        .filter(|&s| s != sig_black)
        .collect();
    cfg.mix_fuse_targets = cfg
        .mix_fuse_targets
        .iter()
        .map(|&s| uf.find_imm(s))
        .filter(|&s| s != sig_black && !cfg.op_fuse_targets.contains(&s))
        .collect();
    let old_fp = std::mem::take(&mut cfg.fused_parent);
    for (k, v) in old_fp {
        let fk = uf.find_imm(k);
        let fv = uf.find_imm(v);
        if fk != sig_black && fv != sig_black && fk != fv {
            cfg.fused_parent.insert(fk, fv);
        }
    }

    let mut all_layers: HashSet<Signal> = HashSet::new();
    for (_idx, s) in theory.sig_layer_.iter_all() {
        let cs = uf.find_imm(s);
        if cs != sig_black {
            all_layers.insert(cs);
        }
    }

    let mut all_mixes: HashMap<Signal, Vec<(Signal, Signal)>> = HashMap::new();
    for (a, b, s) in theory.sig_mix_.iter_all() {
        let cs = uf.find_imm(s);
        let fa = uf.find_imm(a);
        let fb = uf.find_imm(b);
        if cs == sig_black || fa == sig_black || fb == sig_black || fa == cs || fb == cs {
            continue;
        }
        let pair = if fa <= fb { (fa, fb) } else { (fb, fa) };
        let entry = all_mixes.entry(cs).or_default();
        if !entry.contains(&pair) {
            entry.push(pair);
        }
    }

    let mut all_ops: HashMap<Signal, Vec<Term>> = HashMap::new();
    for (_op_id, body, s) in theory.sig_op_.iter_all() {
        let cs = uf.find_imm(s);
        if cs == sig_black {
            continue;
        }
        let cb = theory.uf.term_.find_root_imm(body.id);
        let entry = all_ops.entry(cs).or_default();
        if !entry.contains(&cb) {
            entry.push(cb);
        }
    }

    let list_shapes = collect_term_list_shapes(theory);
    let none_root = theory.uf.term_.find_root_imm(theory.global_none().id);

    let mut reachable: HashSet<Signal> = HashSet::new();
    let mut parents: HashMap<Signal, HashSet<Signal>> = HashMap::new();
    let mut non_current: HashSet<Signal> = HashSet::new();
    let mut stack = vec![root_c];
    let mut visited_terms: HashSet<Term> = HashSet::new();
    let mut term_stack: Vec<Term> = Vec::new();

    while let Some(c) = stack.pop() {
        if c == sig_black || !reachable.insert(c) {
            continue;
        }
        let eff_parent = resolve_fused_parent(&cfg.fused_parent, c);
        if let Some(ms) = all_mixes.get(&c) {
            for &(a, b) in ms {
                parents.entry(a).or_default().insert(eff_parent);
                parents.entry(b).or_default().insert(eff_parent);
                stack.push(a);
                stack.push(b);
            }
        }
        if let Some(bodies) = all_ops.get(&c) {
            for &body in bodies {
                visited_terms.clear();
                term_stack.clear();
                term_stack.push(body);
                while let Some(t) = term_stack.pop() {
                    let ct = theory.uf.term_.find_root_imm(t);
                    if !visited_terms.insert(ct) {
                        continue;
                    }
                    let Some((_, _, node)) = theory.best_term(ct) else {
                        continue;
                    };
                    match node {
                        TermEnode::ReadSig(src, mode, idx) => {
                            let sc = uf.find_imm(src);
                            if sc != sig_black {
                                parents.entry(sc).or_default().insert(eff_parent);
                                let idx_r = theory.uf.term_.find_root_imm(idx.id);
                                if mode != Name::Current || idx_r != none_root {
                                    non_current.insert(sc);
                                }
                                stack.push(sc);
                            }
                            term_stack.push(idx.id);
                        }
                        TermEnode::ScanSig(src, _, a, b) => {
                            let sc = uf.find_imm(src);
                            if sc != sig_black {
                                parents.entry(sc).or_default().insert(eff_parent);
                                non_current.insert(sc);
                                stack.push(sc);
                            }
                            term_stack.push(a.id);
                            term_stack.push(b.id);
                        }
                        TermEnode::TapSig(src, _, idx, w, sh, val) => {
                            let sc = uf.find_imm(src);
                            if sc != sig_black {
                                parents.entry(sc).or_default().insert(eff_parent);
                                non_current.insert(sc);
                                stack.push(sc);
                            }
                            term_stack.push(idx.id);
                            term_stack.push(w.id);
                            term_stack.push(sh.id);
                            term_stack.push(val.id);
                        }
                        other => {
                            super::dag_extract::for_each_enode_child(&list_shapes, other, |ch| {
                                term_stack.push(ch);
                            });
                        }
                    }
                }
            }
        }
    }

    let mut all_targets = cfg.all_targets();
    let mut inserted_any = false;

    // 1. Exclusive `SigOp -> SigOp` producers.
    let mut op_cands: Vec<(Signal, Signal)> = all_ops
        .keys()
        .copied()
        .filter_map(|sig_c| {
            if !reachable.contains(&sig_c)
                || sig_c == root_c
                || all_targets.contains(&sig_c)
                || all_layers.contains(&sig_c)
                || non_current.contains(&sig_c)
            {
                return None;
            }
            let ps = parents.get(&sig_c)?;
            if ps.len() != 1 {
                return None;
            }
            let &parent = ps.iter().next()?;
            (parent != sig_c && all_ops.contains_key(&parent) && !all_mixes.contains_key(&parent))
                .then_some((sig_c, parent))
        })
        .collect();
    op_cands.sort_unstable();
    for (sig_c, parent) in op_cands {
        if all_targets.len() >= cfg.max_fusions {
            break;
        }
        if all_targets.insert(sig_c) {
            cfg.op_fuse_targets.insert(sig_c);
            cfg.fused_parent.insert(sig_c, parent);
            theory.insert_fuse_target((sig_c,));
            inserted_any = true;
        }
    }

    // 2. Exclusive `SigMix` (and `SigOp` behind exclusive `SigMix`) producers.
    loop {
        if all_targets.len() >= cfg.max_fusions {
            break;
        }
        let mut added = false;
        let mut cands: Vec<(Signal, Signal)> = Vec::new();
        for &sig_c in all_mixes.keys().chain(all_ops.keys()) {
            if !reachable.contains(&sig_c)
                || sig_c == root_c
                || all_targets.contains(&sig_c)
                || all_layers.contains(&sig_c)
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
            let Some(&parent) = ps.iter().next() else {
                continue;
            };
            if parent == sig_c {
                continue;
            }
            let parent_ok = (all_ops.contains_key(&parent) && !all_mixes.contains_key(&parent))
                || (all_mixes.contains_key(&parent) && all_targets.contains(&parent));
            if parent_ok {
                cands.push((sig_c, parent));
            }
        }
        cands.sort_unstable();
        for (sig_c, parent) in cands {
            if all_targets.len() >= cfg.max_fusions {
                break;
            }
            if all_targets.insert(sig_c) {
                cfg.mix_fuse_targets.insert(sig_c);
                cfg.fused_parent.insert(sig_c, parent);
                theory.insert_fuse_target((sig_c,));
                inserted_any = true;
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    let fused = theory.step_fuse(interner);
    if fused || inserted_any {
        theory.canonicalize(interner);
    }
    fused
}

/// Saturate `batch_roots` inside ONE unified, unordered saturation loop where
/// loop tightening, black-scan elimination, signal fusion, `:best`-gated stage-1
/// specialization, affine distribution, in-e-graph culling/stencils/packing,
/// and `explore`/`derive` can all fire incrementally on any round.
pub(crate) fn saturate_roots(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    batch_roots: &[Applied<Term>],
    run_spec: bool,
    fuse_targets: &HashSet<Signal>,
    mut fuse_cfg: Option<&mut FuseConfig>,
) -> SaturatedRoots {
    theory.canonicalize(interner);
    let initial_term_count = theory.uf.term_.len() as u32;
    theory.sync_ranges();

    let batch_len = batch_roots.len().max(1);
    let initial_terms = theory.term_enode_count();
    let growth_cap = initial_terms.saturating_add(MAX_GROWTH_PER_BODY.saturating_mul(batch_len));
    let mut fuel = MAX_UNIONS_PER_BODY.saturating_mul(batch_len);
    let explore_cap = 2_048usize.saturating_mul(batch_len).max(8_192);

    let mut active_roots: Vec<Applied<Term>> =
        batch_roots.iter().map(|&r| theory.find(r)).collect();
    let mut raw_specs: Vec<SpecQuad> = Vec::new();
    let mut seen_specs: HashSet<(Term, Term, Term, Term)> = HashSet::new();
    let mut seen_spec_guards: HashSet<(Term, Term, Term)> = HashSet::new();
    let mut last_spec_root_cost: HashMap<Term, Option<u64>> = HashMap::new();
    let mut last_affine_root_cost: HashMap<Term, Option<u64>> = HashMap::new();
    let mut seen_affine: HashSet<(Term, TermEnode)> = HashSet::new();
    let mut seen_cull_folds: HashSet<(Term, u64)> = HashSet::new();
    let mut stenciled_folds: HashSet<Term> = HashSet::new();
    let mut last_loop_check = (0usize, 0usize);

    let mut rounds_used = 0usize;
    let mut low_yield_rounds = 0usize;
    let mut cull_ran = false;
    let mut best_paused = false;
    while rounds_used < MAX_ROUNDS && fuel > 0 {
        rounds_used += 1;
        let mut changed = false;

        // 1. Loop bound tightening, strip-shared upgrade, and width <= 1 collapse.
        let loop_key = (theory.fold_.len(), theory.uf.term_.total_uprooted());
        if theory.fold_.len() > 0 && (rounds_used == 1 || loop_key != last_loop_check) {
            if donder_esat::loops::tighten_loops(
                theory,
                interner,
                donder_language::vm::STRIP as u32,
                rounds_used == 1,
            ) {
                theory.canonicalize(interner);
                changed = true;
            }
            last_loop_check = (theory.fold_.len(), theory.uf.term_.total_uprooted());
        }

        // 2. Black ScanSig elimination.
        if theory.scan_sig_.len() > 0 && eliminate_black_scans(theory, interner) {
            changed = true;
        }

        // 3. Incremental non-subsuming exclusive-producer Signal fusion.
        if let Some(cfg) = fuse_cfg.as_deref_mut()
            && step_signal_fusion(theory, interner, cfg)
        {
            changed = true;
        }

        // Sync `:best` only when unpaused (round 1 / post-cull) or after
        // structural changes from loops/black-scans/signal-fusion.
        if best_paused && changed {
            theory.resume_best_term();
            theory.canonicalize(interner);
            best_paused = false;
        }

        // 4. Incremental `:best`-gated stage-1 conditional specialization.
        //    Only runs on roots whose `:best` cost changed since last spec pass,
        //    deduplicates already-specialized `(root, guard, val)` triples, and
        //    substitutes directly along `:best` via `subst_best_term`.
        if !best_paused && run_spec {
            let mut dirty_spec_roots: Vec<Applied<Term>> = Vec::new();
            for &raw_r in batch_roots {
                let c = theory.find(raw_r);
                let cost = theory.best_term(c.id).map(|(cost, _, _)| cost);
                let prev = last_spec_root_cost.get(&c.id).copied();
                if prev != Some(cost) {
                    last_spec_root_cost.insert(c.id, cost);
                    dirty_spec_roots.push(c);
                }
            }
            if !dirty_spec_roots.is_empty() {
                let mut seeded_now: HashSet<Term> = HashSet::new();
                if seed_spec_roots(theory, &dirty_spec_roots, &mut seeded_now) {
                    while theory.step_spec_cands(interner) {}
                    {
                        let uf = &theory.uf.term_;
                        theory.guard_cand_.retain_rows(|(r, g, val)| {
                            seen_spec_guards.insert((
                                uf.find_root_imm(r.id),
                                uf.find_root_imm(g.id),
                                uf.find_root_imm(val.id),
                            ))
                        });
                    }
                    if theory.guard_cand_.len() > 0 {
                        let cands: Vec<(Applied<Term>, Applied<Term>, Applied<Term>)> =
                            theory.guard_cand_.iter_all().collect();
                        let mut pending_specs = Vec::with_capacity(cands.len());
                        for (r, g, val) in cands {
                            let orig_c = theory.find(r);
                            let gc = theory.find(g);
                            let vc = theory.find(val);
                            let fast = theory.subst_best_term(orig_c, &[(gc, vc)]);
                            if fast != orig_c {
                                pending_specs.push((gc, vc, orig_c, fast));
                            }
                        }
                        if !pending_specs.is_empty() {
                            theory.canonicalize(interner);
                            for (gc, vc, orig_c, fast) in pending_specs {
                                let orig_c = theory.find(orig_c);
                                let fast_c = theory.find(fast);
                                if fast_c != orig_c {
                                    let gc = theory.find(gc);
                                    let vc = theory.find(vc);
                                    if seen_specs.insert((gc.id, vc.id, orig_c.id, fast_c.id)) {
                                        raw_specs.push((gc, vc, orig_c, fast_c));
                                        active_roots.push(fast_c);
                                        changed = true;
                                    }
                                }
                            }
                        }
                    }
                    theory.run_release_spec(interner);
                }
            }
        }

        // 5. Incremental affine distribution over single-use linear float regions
        //    (only visits roots whose `:best` cost changed or newly added fast roots).
        let affine_added = if !best_paused {
            let mut dirty_affine_roots: Vec<Applied<Term>> = Vec::new();
            for &raw_r in &active_roots {
                let c = theory.find(raw_r);
                let cost = theory.best_term(c.id).map(|(cost, _, _)| cost);
                let prev = last_affine_root_cost.get(&c.id).copied();
                if prev != Some(cost) {
                    last_affine_root_cost.insert(c.id, cost);
                    dirty_affine_roots.push(c);
                }
            }
            !dirty_affine_roots.is_empty()
                && donder_esat::affine::collect_affine_candidates(
                    theory,
                    &dirty_affine_roots,
                    &mut seen_affine,
                )
        } else {
            false
        };

        // Pause incremental `best_term` maintenance across step 6's internal
        // `canonicalize()` calls (`analyze`/`shapes`/`explore`/`derive`/
        // `settle`/`validate`/`admit`), since none of those rulesets read `:best`.
        if !best_paused {
            theory.pause_best_term();
            best_paused = true;
        }

        if affine_added {
            theory.canonicalize(interner);
            changed = true;
        }
        let early_changed = changed;

        // 6. Equality-saturation rulesets (`analyze`, `shapes`, capped `explore`,
        //    `derive`, `validate`, `admit_candidates`, `settle`).
        let fuel_before = fuel;
        theory.step_analyze(interner);
        theory.step_shapes(interner);
        let (explored, _hit_cap) = theory.step_explore_capped(explore_cap, interner);
        let mut derived = false;
        while theory.step_derive(interner) {
            derived = true;
        }
        changed |= explored | derived;
        if explored || derived {
            changed |= theory.run_settle(interner);
        }
        let validated = theory.step_validate(interner);
        changed |= validated;

        let admitted = admit_candidates(theory, interner, &mut fuel, growth_cap);
        changed |= admitted;
        if admitted || validated {
            changed |= theory.run_settle(interner);
        }
        let unions_admitted = fuel_before.saturating_sub(fuel);
        let low_yield = !early_changed && unions_admitted <= 1 && !derived && !validated;
        if low_yield {
            low_yield_rounds += 1;
        } else {
            low_yield_rounds = 0;
        }
        let mut tail_stop = rounds_used >= 5 && low_yield_rounds >= 2;

        // 7. Incremental in-e-graph stencil, guard, and prefix-packing recognition.
        //    Runs once the algebraic/loop/spec/affine rules settle locally (or
        //    before exiting a diminishing-returns tail) so guards are generated
        //    against simplified folds; any newly emitted `Tap`, `GuardedFold`,
        //    or `PackedFold` keeps the unified loop running!
        if (!changed || (tail_stop && !cull_ran)) && theory.fold_.len() > 0 {
            if best_paused {
                theory.resume_best_term();
                theory.canonicalize(interner);
                best_paused = false;
            }
            cull_ran = true;
            if run_cull_and_stencil_incremental(
                theory,
                interner,
                &active_roots,
                &mut seen_cull_folds,
                &mut stenciled_folds,
            ) {
                changed = true;
                low_yield_rounds = 0;
                tail_stop = false;
            }
        }

        if !changed || tail_stop {
            break;
        }
    }

    if best_paused {
        theory.resume_best_term();
    }
    theory.run_release_explore(interner);

    let mut extract_roots = active_roots;
    for &(g, val, _, _) in &raw_specs {
        extract_roots.push(g);
        extract_roots.push(val);
    }
    let extraction = prepare_extraction_with_fuse(
        theory,
        &extract_roots,
        initial_term_count,
        fuse_targets.clone(),
    );

    // Score stage-1 specializations against the single final extraction.
    let mut stage1_guards: HashMap<Term, Stage1GuardEntry> = HashMap::new();
    if !raw_specs.is_empty() {
        let black_c = theory.find(theory.global_black());
        let mut best_cost_for: HashMap<Term, u128> = HashMap::new();
        for (g, val, orig, fast) in raw_specs {
            let orig_c = theory.find(orig);
            let fast_c = theory.find(fast);
            if fast_c == orig_c {
                continue;
            }
            let Some((orig_cost, _)) = extraction.best.get(orig_c.id.0 as usize).and_then(|s| *s)
            else {
                continue;
            };
            let Some((fast_cost, fast_shape)) =
                extraction.best.get(fast_c.id.0 as usize).and_then(|s| *s)
            else {
                continue;
            };
            let total_collapse = fast_c == black_c
                || matches!(
                    fast_shape.node,
                    TermEnode::Read(_, _, Name::Current, _)
                        | TermEnode::ReadSig(_, Name::Current, _)
                );
            let major_win = fast_cost.saturating_mul(2) <= orig_cost
                && orig_cost.saturating_sub(fast_cost) >= 12 * 128;
            if !((total_collapse && orig_cost >= 4 * 128) || major_win) {
                continue;
            }
            if best_cost_for
                .get(&orig_c.id)
                .is_none_or(|&prev| fast_cost < prev)
            {
                best_cost_for.insert(orig_c.id, fast_cost);
                stage1_guards.insert(orig_c.id, (theory.find(g), theory.find(val), fast_c));
            }
        }
    }

    SaturatedRoots {
        extraction,
        stage1_guards,
        initial_term_count,
    }
}

/// Probe `dark` (`black_port = None`) and `black_ports[p]` (`black_port = Some(p)`)
/// directly from extracted operator [`Slots`] in one scratch [`Theory`] without
/// touching `ir::Arena`.
pub(crate) fn probe_slots_black_ports(
    state: &mut Option<(Theory, SearchInterner)>,
    requests: &[(&Slots, &[Constant], bool, Option<u32>)],
) -> Vec<PortProbe> {
    if requests.is_empty() {
        return Vec::new();
    }

    let (theory, interner) = open_theory(state);
    let mut probe_roots: Vec<Applied<Term>> = Vec::with_capacity(requests.len());
    for (req_idx, &(slots, values, finite_nonneg, black_port)) in requests.iter().enumerate() {
        let probe_env = theory.make();
        theory.insert_body_env((req_idx as i64, probe_env));
        interner.set_env_finite_nonneg(probe_env.0, finite_nonneg);
        for (slot, p) in slots.params.iter().enumerate() {
            if p.domain != Domain::PARAM {
                let ty_id = interner.intern_ty(&p.ty);
                let bounds = p
                    .range
                    .map_or(Band::ANY, |(lo, hi)| Band::scalar(lo, hi, false));
                interner.register_param(
                    probe_env.0,
                    slot as u32,
                    ty_id,
                    stage(p.domain),
                    is_varying_domain(p.domain),
                    bounds,
                );
            }
        }
        let root = export_slots_for_probe(slots, values, black_port, probe_env, theory, interner);
        probe_roots.push(root);
    }

    theory.canonicalize(interner);

    let black_c = theory.find(theory.global_black());
    let mut quick_meta = vec![TermMeta::default(); theory.uf.term_.len()];
    for (t, m) in theory.term_meta_.iter_all() {
        quick_meta[theory.uf.term_.find_root_imm(t.id).0 as usize] = m;
    }
    let mut read_port_of: HashMap<Term, u32> = HashMap::new();
    for (_, port, mode, _, out) in theory.read_.iter_all() {
        if mode == Name::Current {
            read_port_of.insert(theory.uf.term_.find_root_imm(out.id), port as u32);
        }
    }

    let mut unresolved: Vec<Applied<Term>> = Vec::new();
    for &r in &probe_roots {
        let c = theory.find(r);
        let settled = c == black_c
            || quick_meta[c.id.0 as usize].const_datum != NO_DATUM
            || read_port_of.contains_key(&c.id);
        if !settled {
            unresolved.push(c);
        }
    }

    if unresolved.is_empty() {
        return probe_roots
            .into_iter()
            .map(|r| {
                let c = theory.find(r);
                if c == black_c {
                    return PortProbe::Black;
                }
                let mt = quick_meta[c.id.0 as usize];
                if mt.const_datum != NO_DATUM
                    && let Value::Color(col) = interner.datum_value(mt.const_datum).value
                {
                    return if col == Color::BLACK {
                        PortProbe::Black
                    } else {
                        PortProbe::ConstColor(col)
                    };
                }
                if let Some(&port) = read_port_of.get(&c.id) {
                    return PortProbe::PassThrough(port);
                }
                PortProbe::Other
            })
            .collect();
    }

    let empty_fuse = HashSet::new();
    let sat = saturate_roots(theory, interner, &unresolved, false, &empty_fuse, None);
    let black_c = theory.find(theory.global_black());
    let mut meta = vec![TermMeta::default(); theory.uf.term_.len()];
    for (t, m) in theory.term_meta_.iter_all() {
        meta[theory.uf.term_.find_root_imm(t.id).0 as usize] = m;
    }
    let mut post_read_port_of: HashMap<Term, u32> = HashMap::new();
    for (_, port, mode, _, out) in theory.read_.iter_all() {
        if mode == Name::Current {
            post_read_port_of.insert(theory.uf.term_.find_root_imm(out.id), port as u32);
        }
    }

    probe_roots
        .into_iter()
        .map(|r| {
            let c = theory.find(r);
            if c == black_c {
                return PortProbe::Black;
            }
            let mt = meta[c.id.0 as usize];
            if mt.const_datum != NO_DATUM
                && let Value::Color(col) = interner.datum_value(mt.const_datum).value
            {
                return if col == Color::BLACK {
                    PortProbe::Black
                } else {
                    PortProbe::ConstColor(col)
                };
            }
            match sat.extraction.best[c.id.0 as usize].map(|(_, sh)| sh.node) {
                Some(TermEnode::Const(d)) => match interner.datum_value(d).value {
                    Value::Color(col) if col == Color::BLACK => PortProbe::Black,
                    Value::Color(col) => PortProbe::ConstColor(col),
                    _ => PortProbe::Other,
                },
                Some(TermEnode::Read(_, port, Name::Current, _)) => {
                    PortProbe::PassThrough(port as u32)
                }
                None => post_read_port_of
                    .get(&c.id)
                    .copied()
                    .map_or(PortProbe::Other, PortProbe::PassThrough),
                _ => PortProbe::Other,
            }
        })
        .collect()
}

struct ProbeExporter<'a> {
    slots: &'a Slots,
    values: &'a [Constant],
    black_port: Option<u32>,
    probe_env: Env,
    none_term: Applied<Term>,
    black_term: Applied<Term>,
    active_loops: HashMap<VReg, Applied<Term>>,
    memo: HashMap<(VReg, bool), Applied<Term>>,
    theory: &'a mut Theory,
    interner: &'a mut SearchInterner,
}

impl ProbeExporter<'_> {
    fn export(&mut self, v: VReg, replace_neighbor: bool) -> Applied<Term> {
        if let Some(&idx_t) = self.active_loops.get(&v) {
            return idx_t;
        }
        if let Some(&mapped) = self.memo.get(&(v, replace_neighbor)) {
            return mapped;
        }
        let g = self.slots.view();
        let args = g.args(v);
        let out = match g.form(v) {
            Name::Absent => self.none_term,
            Name::Const => {
                let d = self.interner.intern_datum(&g.literal(v));
                self.theory.make_const(d)
            }
            Name::Param => {
                let idx = g.param(v) as usize;
                if g.domain(v) == Domain::PARAM
                    && let Some(val) = self.values.get(idx)
                {
                    let d = self.interner.intern_datum(val);
                    self.theory.make_const(d)
                } else {
                    self.theory.make_param(self.probe_env, idx as i64)
                }
            }
            Name::Integral => self
                .theory
                .make_integral(self.probe_env, i64::from(g.param(v))),
            Name::Context => self.theory.make_context(g.tag(v)),
            Name::Neighbor => {
                if replace_neighbor {
                    self.black_term
                } else {
                    self.theory.make_neighbor(self.probe_env)
                }
            }
            Name::Unary => {
                let a = self.export(args[0], replace_neighbor);
                self.theory.make_unary(g.tag(v), a)
            }
            Name::Binary => {
                let a = self.export(args[0], replace_neighbor);
                let b = self.export(args[1], replace_neighbor);
                self.theory.make_binary(g.tag(v), a, b)
            }
            Name::Ternary => {
                let a = self.export(args[0], replace_neighbor);
                let b = self.export(args[1], replace_neighbor);
                let c = self.export(args[2], replace_neighbor);
                self.theory.make_ternary(g.tag(v), a, b, c)
            }
            Name::Quaternary => {
                let a = self.export(args[0], replace_neighbor);
                let b = self.export(args[1], replace_neighbor);
                let c = self.export(args[2], replace_neighbor);
                let d = self.export(args[3], replace_neighbor);
                self.theory.make_quaternary(g.tag(v), a, b, c, d)
            }
            Name::Choose => {
                let c = self.export(args[0], replace_neighbor);
                let a = self.export(args[1], replace_neighbor);
                let b = self.export(args[2], replace_neighbor);
                self.theory.make_choose(c, a, b)
            }
            Name::Switch | Name::Pick => {
                let x = self.export(args[0], replace_neighbor);
                let mut exs = Vec::with_capacity(args.len().saturating_sub(1));
                for &c in &args[1..] {
                    exs.push(self.export(c, replace_neighbor));
                }
                let tv = make_term_list(self.theory, &exs);
                let t = if g.form(v) == Name::Switch {
                    self.theory.make_switch(x, tv)
                } else {
                    self.theory.make_pick(x, tv)
                };
                let ty_id = self.interner.intern_ty(&g.ty(v));
                let dom = g.domain(v);
                let flags = if is_varying_domain(dom) {
                    META_HAS_VARYING
                } else {
                    0
                };
                self.theory.insert_term_meta((
                    t,
                    TermMeta::with_facts(ty_id, stage(dom), Band::ANY, flags),
                ));
                t
            }
            Name::Items => {
                let mut exs = Vec::with_capacity(args.len());
                for &c in &args {
                    exs.push(self.export(c, replace_neighbor));
                }
                let tv = make_term_list(self.theory, &exs);
                let t = self.theory.make_items(tv);
                let ty_id = self.interner.intern_ty(&g.ty(v));
                let dom = g.domain(v);
                let flags = if is_varying_domain(dom) {
                    META_HAS_VARYING
                } else {
                    0
                };
                self.theory.insert_term_meta((
                    t,
                    TermMeta::with_facts(ty_id, stage(dom), Band::ANY, flags),
                ));
                t
            }
            Name::Fold => {
                let lp_id = g
                    .fold(v)
                    .unwrap_or_else(|| unreachable!("missing fold loop"));
                let lp = g.loop_(lp_id);
                let lo = self.export(lp.start, replace_neighbor);
                let hi = self.export(lp.end, replace_neighbor);
                let s = self.theory.fresh_slot();
                let idx_t = self
                    .theory
                    .make_index(s, lo, hi, lp.shared, i64::from(lp.max_span));
                self.active_loops.insert(lp.index, idx_t);
                let body = self.export(lp.body, replace_neighbor);
                let filter = lp
                    .filter
                    .map_or(self.none_term, |f| self.export(f, replace_neighbor));
                let default = lp
                    .default
                    .map_or(self.none_term, |d| self.export(d, replace_neighbor));
                self.active_loops.remove(&lp.index);
                self.theory
                    .make_fold(g.tag(v), s, idx_t, body, filter, default)
            }
            Name::Read => {
                let port = g.slot(v);
                if self.black_port.is_none() || self.black_port == Some(port) {
                    self.black_term
                } else {
                    let idx = args
                        .first()
                        .map_or(self.none_term, |&a| self.export(a, replace_neighbor));
                    self.theory
                        .make_read(self.probe_env, i64::from(port), g.tag(v), idx)
                }
            }
            Name::Scan => {
                let port = g.slot(v);
                if self.black_port.is_none() || self.black_port == Some(port) {
                    let decay = self.export(args[0], replace_neighbor);
                    let body = self.export(args[1], true);
                    let prod = self
                        .theory
                        .make_binary(Name::Multiply, self.black_term, decay);
                    self.theory.make_binary(Name::Add, prod, body)
                } else {
                    let decay = self.export(args[0], replace_neighbor);
                    let body = self.export(args[1], replace_neighbor);
                    self.theory
                        .make_scan(self.probe_env, i64::from(port), g.tag(v), decay, body)
                }
            }
            Name::Tap => {
                let port = g.slot(v);
                let [w, sh, val] = g.tap(v).unwrap_or([None, None, None]);
                if self.black_port.is_none() || self.black_port == Some(port) {
                    let mut acc = self.black_term;
                    for opt_a in [w, sh, val].into_iter().flatten() {
                        let ea = self.export(opt_a, true);
                        acc = self.theory.make_binary(Name::Multiply, acc, ea);
                    }
                    acc
                } else {
                    let idx = self.export(args[0], replace_neighbor);
                    let ew = w.map_or(self.none_term, |x| self.export(x, replace_neighbor));
                    let es = sh.map_or(self.none_term, |x| self.export(x, replace_neighbor));
                    let ev = val.map_or(self.none_term, |x| self.export(x, replace_neighbor));
                    self.theory
                        .make_tap(self.probe_env, i64::from(port), g.tag(v), idx, ew, es, ev)
                }
            }
            Name::Binder => unreachable!("unbound loop binder in probe"),
            other => unreachable!("unexpected Slots form {other:?}"),
        };
        if self.active_loops.is_empty() {
            self.memo.insert((v, replace_neighbor), out);
        }
        out
    }
}

fn export_slots_for_probe(
    slots: &Slots,
    values: &[Constant],
    black_port: Option<u32>,
    probe_env: Env,
    theory: &mut Theory,
    interner: &mut SearchInterner,
) -> Applied<Term> {
    let none_term = theory.global_none();
    let black_term = theory.global_black();
    let mut exporter = ProbeExporter {
        slots,
        values,
        black_port,
        probe_env,
        none_term,
        black_term,
        active_loops: HashMap::new(),
        memo: HashMap::new(),
        theory,
        interner,
    };
    exporter.export(slots.root, false)
}

fn extract_jobs_from_theory(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    batch_roots: Vec<Applied<Term>>,
    jobs: &[CompileBodyJob<'_>],
    job_to_unique: &[usize],
) -> Vec<Vec<(Box<[usize]>, Slots)>> {
    let empty_fuse = HashSet::new();
    let sat = saturate_roots(theory, interner, &batch_roots, true, &empty_fuse, None);

    let mut meta = vec![TermMeta::default(); theory.uf.term_.len()];
    for (t, m) in theory.term_meta_.iter_all() {
        meta[theory.uf.term_.find_root_imm(t.id).0 as usize] = m;
    }

    let mut dag_scratch = DagScratch::new(&sat.extraction.best);
    struct PreparedRoot {
        canon: Applied<Term>,
        base_overrides: HashMap<Term, ShapeEnode>,
        guarded_overrides: Option<HashMap<Term, ShapeEnode>>,
        packed_overrides: Option<HashMap<Term, ShapeEnode>>,
        stage1_guard: Option<Stage1GuardWithOverrides>,
    }

    let mut prepared = Vec::with_capacity(batch_roots.len());
    for root in batch_roots {
        let canon = theory.find(root);
        let base_overrides = sat
            .extraction
            .refine_root_dag(theory, canon.id, &mut dag_scratch);
        let guarded_overrides =
            sat.extraction
                .guarded_overrides(theory, canon.id, &base_overrides, &mut dag_scratch);
        let packed_overrides =
            sat.extraction
                .packed_overrides(canon.id, &base_overrides, &mut dag_scratch);
        let stage1_guard = sat.stage1_guards.get(&canon.id).map(|&(g, val, fast_c)| {
            let fast_ov = sat
                .extraction
                .refine_root_dag(theory, fast_c.id, &mut dag_scratch);
            (g, val, fast_c, fast_ov)
        });
        prepared.push(PreparedRoot {
            canon,
            base_overrides,
            guarded_overrides,
            packed_overrides,
            stage1_guard,
        });
    }

    let view = TheoryExtractView {
        theory,
        interner,
        best: &sat.extraction.best,
        list_shapes: &sat.extraction.list_shapes,
        meta: &meta,
    };

    let mut out = Vec::with_capacity(jobs.len());
    for (job, &u_idx) in jobs.iter().zip(job_to_unique) {
        let prep = &prepared[u_idx];
        let guard = prep
            .stage1_guard
            .as_ref()
            .map(|(g, val, fast, fast_ov)| Stage1Guard {
                guard: *g,
                val: *val,
                fast: *fast,
                fast_overrides: fast_ov,
            });
        let (base_slots, base_keep) = Slots::assign_from_theory(
            &view,
            prep.canon,
            &prep.base_overrides,
            guard.as_ref(),
            job.params,
            job.inputs,
            job.keep_all,
        );
        let base_fp = base_slots.fingerprint;

        let mut witnesses: Vec<(Box<[usize]>, Slots)> = Vec::with_capacity(3);
        let mut fps: Vec<u128> = Vec::with_capacity(3);

        if let Some(ref guarded_ov) = prep.guarded_overrides {
            let (guarded_slots, guarded_keep) = Slots::assign_from_theory(
                &view,
                prep.canon,
                guarded_ov,
                guard.as_ref(),
                job.params,
                job.inputs,
                job.keep_all,
            );
            if guarded_slots.fingerprint != base_fp {
                fps.push(guarded_slots.fingerprint);
                witnesses.push((guarded_keep, guarded_slots));
            }
        }

        fps.push(base_fp);
        witnesses.push((base_keep, base_slots));

        if let Some(ref packed_ov) = prep.packed_overrides {
            let (packed_slots, packed_keep) = Slots::assign_from_theory(
                &view,
                prep.canon,
                packed_ov,
                guard.as_ref(),
                job.params,
                job.inputs,
                job.keep_all,
            );
            if !fps.contains(&packed_slots.fingerprint) {
                fps.push(packed_slots.fingerprint);
                witnesses.push((packed_keep, packed_slots));
            }
        }

        out.push(witnesses);
    }

    out
}

/// Run batched equality saturation on `jobs` and build VM [`Slots`] directly
/// from `Theory`.
pub(crate) fn compile_bodies_to_slots(
    store: &mut TermStore,
    state: &mut Option<(Theory, SearchInterner)>,
    jobs: &[CompileBodyJob<'_>],
) -> Vec<Vec<(Box<[usize]>, Slots)>> {
    compile_bodies_to_slots_with_exposure(store, state, jobs, None).0
}

/// Run batched equality saturation on `jobs`, optionally seeding show-level
/// `ClipExposure` facts into the live saturation `Theory` so `BodyExposure` /
/// `HotBody` aggregates automatically pool exposures across any bodies that
/// unify during saturation.
pub(crate) fn compile_bodies_to_slots_with_exposure(
    store: &mut TermStore,
    state: &mut Option<(Theory, SearchInterner)>,
    jobs: &[CompileBodyJob<'_>],
    exposures: Option<&[(Applied<Term>, i64)]>,
) -> (CompiledSlotsBatch, Vec<i64>) {
    if jobs.is_empty() {
        return (Vec::new(), Vec::new());
    }
    type UniqueBodyKey<'a> = (Applied<Term>, bool, Env, &'a [(usize, Constant)]);
    let mut unique: Vec<UniqueBodyKey<'_>> = Vec::new();
    let mut seen: HashMap<UniqueBodyKey<'_>, usize> = HashMap::new();
    let mut job_to_unique = Vec::with_capacity(jobs.len());
    for job in jobs {
        let key = (job.root, job.finite_nonneg, job.env, job.bake);
        let idx = match seen.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => *e.get(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let i = unique.len();
                e.insert(i);
                unique.push(key);
                i
            }
        };
        job_to_unique.push(idx);
    }

    let (theory, interner) = open_theory(state);
    let mut maps = ExportMaps::default();
    let mut batch_roots: Vec<Applied<Term>> = Vec::with_capacity(unique.len());
    for &(store_root, finite_nonneg, bake_env, bake) in &unique {
        let dst_root = export_term(
            store,
            store_root,
            finite_nonneg,
            bake_env,
            bake,
            theory,
            interner,
            &mut maps,
        );
        batch_roots.push(dst_root);
    }

    let mut exp_dst_roots: Vec<(Applied<Term>, i64)> = Vec::new();
    if let Some(exps) = exposures {
        theory.set_limit_hot_body(exps.len().max(1));
        exp_dst_roots.reserve(exps.len());
        for (clip_id, &(store_root, weight)) in exps.iter().enumerate() {
            let r = store.theory.uf.term_.find_root_imm(store_root.id);
            let dst = maps
                .closed_memo
                .get(&(r, false))
                .or_else(|| maps.closed_memo.get(&(r, true)))
                .copied();
            if let Some(dst_root) = dst {
                let canon = theory.find(dst_root);
                if weight > 0 {
                    theory.insert_clip_exposure((canon, clip_id as i64, weight));
                }
                exp_dst_roots.push((canon, weight));
            } else {
                exp_dst_roots.push((theory.global_none(), weight));
            }
        }
    }

    let out = extract_jobs_from_theory(theory, interner, batch_roots, jobs, &job_to_unique);

    let pooled = if !exp_dst_roots.is_empty() {
        let mut by_root: HashMap<Term, i64> = HashMap::new();
        for (b, total) in theory.body_exposure_.iter_all() {
            let cb = theory.uf.term_.find_root_imm(b.id);
            by_root
                .entry(cb)
                .and_modify(|v| *v = (*v).max(total))
                .or_insert(total);
        }
        exp_dst_roots
            .iter()
            .map(|&(dst, orig)| {
                let cb = theory.uf.term_.find_root_imm(dst.id);
                by_root.get(&cb).copied().unwrap_or(orig)
            })
            .collect()
    } else {
        Vec::new()
    };

    (out, pooled)
}

struct StoreExporter<'a> {
    store: &'a TermStore,
    none_term: Applied<Term>,
    finite_nonneg: bool,
    bake_env: Env,
    bake: &'a [(usize, Constant)],
    theory: &'a mut Theory,
    interner: &'a mut SearchInterner,
    closed_memo: &'a mut HashMap<(Term, bool), Applied<Term>>,
    open_memo: &'a mut OpenExportMemo,
    envs: &'a mut HashMap<(Env, bool), Env>,
    env_rev: &'a mut Vec<Env>,
    copied_params: &'a mut HashSet<(Env, u32)>,
}

impl StoreExporter<'_> {
    fn get_env(&mut self, env_id: Env) -> Env {
        if let Some(&dst_env) = self.envs.get(&(env_id, self.finite_nonneg)) {
            return dst_env;
        }
        let idx = self.env_rev.len() as i64;
        self.env_rev.push(env_id);
        let dst_env = self.theory.make();
        self.theory.insert_body_env((idx, dst_env));
        self.interner
            .set_env_finite_nonneg(dst_env.0, self.finite_nonneg);
        self.envs.insert((env_id, self.finite_nonneg), dst_env);
        register_env_shapes(
            self.store,
            env_id,
            dst_env,
            self.theory,
            self.interner,
            Some(self.copied_params),
        );
        dst_env
    }

    fn copy_param(&mut self, env_id: Env, dst_env: Env, slot: u32) {
        if !self.copied_params.insert((dst_env, slot)) {
            return;
        }
        let pk = self.store.param_key(env_id, slot);
        let ty_id = self.interner.intern_ty(&pk.ty);
        self.interner.register_param(
            dst_env.0,
            slot,
            ty_id,
            stage(pk.domain),
            is_varying_domain(pk.domain),
            pk.bounds,
        );
    }

    fn export_applied(&mut self, t: Applied<Term>, parent_env: &[(Slot, Slot)]) -> Applied<Term> {
        let cur_env = compose_env(&self.store.theory.uf.slots, t.map, parent_env);
        self.export_in_env(t.id, &cur_env)
    }

    fn export_in_env(&mut self, raw_id: Term, cur_env: &[(Slot, Slot)]) -> Applied<Term> {
        let r = self.store.theory.uf.term_.find_root_imm(raw_id);
        if cur_env.is_empty() {
            if let Some(&mapped) = self.closed_memo.get(&(r, self.finite_nonneg)) {
                return mapped;
            }
        } else if let Some(&mapped) = self
            .open_memo
            .get(&(r, self.finite_nonneg, cur_env.to_vec()))
        {
            return mapped;
        }

        let shape = self
            .store
            .shape_enode_by_root(r)
            .unwrap_or_else(|| unreachable!("missing shape for TermStore root"));
        let node_env = compose_shape_env(&self.store.theory.uf.slots, shape.val_map, cur_env);

        let out = match shape.node {
            TermEnode::Absent() => self.none_term,
            TermEnode::Const(d) => {
                let c = self.store.interner.datum_ref(d);
                let v = self.interner.intern_datum(c);
                self.theory.make_const(v)
            }
            TermEnode::Param(env_id, slot) => {
                let slot_u = slot as u32;
                if env_id == self.bake_env
                    && let Some((_, c)) = self.bake.iter().find(|&&(s, _)| s == slot_u as usize)
                {
                    let v = self.interner.intern_datum(c);
                    self.theory.make_const(v)
                } else {
                    let dst_env = self.get_env(env_id);
                    self.copy_param(env_id, dst_env, slot_u);
                    self.theory.make_param(dst_env, slot)
                }
            }
            TermEnode::Integral(env_id, slot) => {
                let dst_env = self.get_env(env_id);
                self.copy_param(env_id, dst_env, slot as u32);
                self.theory.make_integral(dst_env, slot)
            }
            TermEnode::Context(k) => self.theory.make_context(k),
            TermEnode::Unary(k, a) => {
                let ea = self.export_applied(a, &node_env);
                self.theory.make_unary(k, ea)
            }
            TermEnode::Binary(k, a, b) => {
                let ar = self.store.theory.uf.term_.find_root_imm(a.id);
                let br = self.store.theory.uf.term_.find_root_imm(b.id);
                let (a, b) = if matches!(
                    k,
                    Name::Add
                        | Name::Multiply
                        | Name::Min
                        | Name::Max
                        | Name::Equal
                        | Name::NotEqual
                ) && ar != br
                    && self.store.ty_of_root(ar) == self.store.ty_of_root(br)
                    && (
                        self.store.is_const(Applied::closed(ar)),
                        std::cmp::Reverse(self.store.meta_of_root(ar).min_stage),
                        ar,
                    ) > (
                        self.store.is_const(Applied::closed(br)),
                        std::cmp::Reverse(self.store.meta_of_root(br).min_stage),
                        br,
                    ) {
                    (b, a)
                } else {
                    (a, b)
                };
                let ea = self.export_applied(a, &node_env);
                let eb = self.export_applied(b, &node_env);
                self.theory.make_binary(k, ea, eb)
            }
            TermEnode::Ternary(k, a, b, c) => {
                let ea = self.export_applied(a, &node_env);
                let eb = self.export_applied(b, &node_env);
                let ec = self.export_applied(c, &node_env);
                self.theory.make_ternary(k, ea, eb, ec)
            }
            TermEnode::Quaternary(k, a, b, c, d) => {
                let ea = self.export_applied(a, &node_env);
                let eb = self.export_applied(b, &node_env);
                let ec = self.export_applied(c, &node_env);
                let ed = self.export_applied(d, &node_env);
                self.theory.make_quaternary(k, ea, eb, ec, ed)
            }
            TermEnode::Choose(a, b, c) => {
                let ea = self.export_applied(a, &node_env);
                let eb = self.export_applied(b, &node_env);
                let ec = self.export_applied(c, &node_env);
                self.theory.make_choose(ea, eb, ec)
            }
            TermEnode::Switch(x, xs) => {
                let ex = self.export_applied(x, &node_env);
                let elems = expand_term_list_readonly(
                    &self.store.theory.uf.slots,
                    &self.store.list_shapes,
                    xs,
                    &node_env,
                );
                let mut exs = Vec::with_capacity(elems.len());
                for (el_id, el_env) in elems {
                    exs.push(self.export_in_env(el_id, &el_env));
                }
                let v = make_term_list(self.theory, &exs);
                self.theory.make_switch(ex, v)
            }
            TermEnode::Items(xs) => {
                let elems = expand_term_list_readonly(
                    &self.store.theory.uf.slots,
                    &self.store.list_shapes,
                    xs,
                    &node_env,
                );
                let mut exs = Vec::with_capacity(elems.len());
                for (el_id, el_env) in elems {
                    exs.push(self.export_in_env(el_id, &el_env));
                }
                let v = make_term_list(self.theory, &exs);
                self.theory.make_items(v)
            }
            TermEnode::Pick(x, xs) => {
                let ex = self.export_applied(x, &node_env);
                let elems = expand_term_list_readonly(
                    &self.store.theory.uf.slots,
                    &self.store.list_shapes,
                    xs,
                    &node_env,
                );
                let mut exs = Vec::with_capacity(elems.len());
                for (el_id, el_env) in elems {
                    exs.push(self.export_in_env(el_id, &el_env));
                }
                let v = make_term_list(self.theory, &exs);
                self.theory.make_pick(ex, v)
            }
            TermEnode::Index(s, start, end, shared, limit) => {
                let lo = self.export_applied(start, &node_env);
                let hi = self.export_applied(end, &node_env);
                let dst_s = lookup_env(&node_env, s).unwrap_or_else(|| self.theory.fresh_slot());
                self.theory.make_index(dst_s, lo, hi, shared, limit)
            }
            TermEnode::Fold(op, s, j, body, filter, default) => {
                let dst_s = self.theory.fresh_slot();
                let mut inner_env = node_env;
                if let Some(pos) = inner_env.iter().position(|&(k, _)| k == s) {
                    inner_env[pos] = (s, dst_s);
                } else {
                    inner_env.push((s, dst_s));
                    inner_env.sort_unstable_by_key(|&(k, _)| k);
                }
                let ej = self.export_applied(j, &inner_env);
                let eb = self.export_applied(body, &inner_env);
                let ef = self.export_applied(filter, &inner_env);
                let ed = self.export_applied(default, &inner_env);
                self.theory.make_fold(op, dst_s, ej, eb, ef, ed)
            }
            TermEnode::Read(env_id, port, mode, index) => {
                let dst_env = self.get_env(env_id);
                let ei = self.export_applied(index, &node_env);
                self.theory.make_read(dst_env, port, mode, ei)
            }
            TermEnode::Neighbor(env_id) => {
                let dst_env = self.get_env(env_id);
                self.theory.make_neighbor(dst_env)
            }
            TermEnode::Scan(env_id, port, dir, decay, body) => {
                let dst_env = self.get_env(env_id);
                let ed = self.export_applied(decay, &node_env);
                let eb = self.export_applied(body, &node_env);
                self.theory.make_scan(dst_env, port, dir, ed, eb)
            }
            other => unreachable!("unexpected TermStore enode {other:?}"),
        };

        let needs_explicit_meta = match shape.node {
            TermEnode::Switch(..) | TermEnode::Items(..) | TermEnode::Pick(..) => true,
            TermEnode::Fold(Name::Sum, _, j, _, filter, _) => self.store.includes_center(j, filter),
            _ => false,
        };
        if needs_explicit_meta {
            copy_store_meta(self.store, r, out, self.theory, self.interner);
        }

        if cur_env.is_empty() {
            self.closed_memo.insert((r, self.finite_nonneg), out);
        } else {
            self.open_memo
                .insert((r, self.finite_nonneg, cur_env.to_vec()), out);
        }
        out
    }
}

fn admit_candidates(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    fuel: &mut usize,
    growth_cap: usize,
) -> bool {
    if *fuel == 0 {
        return false;
    }
    let current_terms = theory.term_enode_count();
    let raw_cands: Vec<(Applied<Term>, Applied<Term>, i64)> =
        theory.candidate_.iter_all().collect();
    let mut pending: Vec<(i64, Applied<Term>, Applied<Term>)> = Vec::new();
    for (a, b, pref) in raw_cands {
        let ra = theory.find(a);
        let rb = theory.find(b);
        if ra != rb {
            pending.push((pref, ra, rb));
        }
    }
    if pending.is_empty() {
        return false;
    }
    pending.sort_unstable();

    let mut any = false;
    for (pref, a, b) in pending {
        if *fuel == 0 {
            break;
        }
        if pref >= -1 && current_terms >= growth_cap {
            break;
        }
        let ra = theory.find(a);
        let rb = theory.find(b);
        if ra == rb {
            continue;
        }
        theory.union(ra, rb);
        *fuel -= 1;
        any = true;
    }
    let changed = if any {
        theory.canonicalize(interner)
    } else {
        false
    };
    if any {
        let uf = &theory.uf.term_;
        theory.candidate_.retain_rows(|(a, b, _)| {
            uf.find_root_imm(a.id) != uf.find_root_imm(b.id) || a.map != b.map
        });
    }
    changed
}
