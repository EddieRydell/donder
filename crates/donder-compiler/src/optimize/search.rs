//! Whole-show, subsumption-driven native equality saturation on `Term` and `Signal`.
//!
//! Pending searched bodies are exported from [`crate::ir::Arena`] (or directly
//! from [`Slots`] for dark/black-port probes), solved together inside
//! AOT-compiled `oatlog` theories (`donder-esat`), and extracted directly to
//! VM [`Slots`] without reconstructing back into `ir::Arena`.
use super::{
    Name,
    cull::{CullStep, run_cull_and_stencil},
    dag_extract::{DagScratch, ExtractionState, prepare_extraction_with_fuse},
};
use crate::{
    ir::{Arena, EnvId, Op, ReadMode, TermId as ArenaTermId, normalize::CoeffRef},
    vm::{Slots, Stage1Guard, TheoryExtractView, VReg},
};
use donder_esat::{
    Band,
    engine::{
        Env, META_FREE_OVERFLOW, META_HAS_ORDERED, META_HAS_VARYING, NO_DATUM, SearchInterner,
        Signal, TY_COLOR, Term, TermEnode, TermMeta, Theory, is_varying_domain,
    },
    runtime::{EclassProvider, Relation},
    stage,
};
use donder_language::{
    ir::{Binary, Constant, Domain, Param, Reducer, Unary},
    values::{Color, Type, Value},
};
use std::collections::{HashMap, HashSet};

const MAX_ROUNDS: usize = 20;
const MAX_UNIONS_PER_BODY: usize = 64;
const MAX_GROWTH_PER_BODY: usize = 512;

/// Reusable scratch maps for exporting `Arena` terms and environments into a `Theory`.
#[derive(Default)]
struct ExportMaps {
    env_to_dst: HashMap<(EnvId, bool), Env>,
    env_rev: Vec<EnvId>,
    copied_params: HashSet<(Env, u32)>,
    arena_to_dst: HashMap<(ArenaTermId, bool), Term>,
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
    pub(crate) root: ArenaTermId,
    pub(crate) finite_nonneg: bool,
    pub(crate) env: EnvId,
    pub(crate) params: &'a [Param],
    pub(crate) inputs: u32,
    pub(crate) keep_all: bool,
    pub(crate) bake: &'a [(usize, Constant)],
}

/// Saturation + extraction artifacts for a batch of roots in an open [`Theory`].
pub(crate) struct SaturatedRoots {
    pub(crate) extraction: ExtractionState,
    pub(crate) reused_overrides: Option<Vec<HashMap<Term, TermEnode>>>,
    pub(crate) stage1_guards: HashMap<Term, (Term, Term, Term)>,
}

struct SignalExporter<'a> {
    arena: &'a Arena,
    none_term: Term,
    black_term: Term,
    sig_black: Signal,
    op_env: Env,
    signals: &'a [Signal],
    scope_offset: u32,
    bake_scalars: Option<&'a [Constant]>,
    theory: &'a mut Theory,
    interner: &'a mut SearchInterner,
    memo: HashMap<(ArenaTermId, bool), Term>,
}

impl SignalExporter<'_> {
    fn export(&mut self, id: ArenaTermId, replace_neighbor: bool) -> Term {
        if let Some(&mapped) = self.memo.get(&(id, replace_neighbor)) {
            return mapped;
        }

        let out = match self.arena.op(id) {
            Op::Absent => self.none_term,
            Op::Const(c) => {
                let v = self.interner.intern_datum(c);
                let t = self.theory.make();
                self.theory.insert_const((v, t));
                t
            }
            Op::Param(env_id, slot) => {
                if let Some(vals) = self.bake_scalars {
                    let pk = self.arena.param_key(*env_id, *slot);
                    if pk.domain == Domain::PARAM
                        && let Some(val) = vals.get(*slot as usize)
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
                            let t = self.theory.make();
                            self.theory.insert_const((v, t));
                            self.memo.insert((id, replace_neighbor), t);
                            return t;
                        }
                    }
                }
                let t = self.theory.make();
                self.theory.insert_param((self.op_env, i64::from(*slot), t));
                t
            }
            Op::Integral(_, slot) => {
                let t = self.theory.make();
                self.theory
                    .insert_integral((self.op_env, i64::from(*slot), t));
                t
            }
            Op::Context(k) => {
                let t = self.theory.make();
                self.theory.insert_context((Name::from(*k), t));
                t
            }
            Op::Unary(k, a) => {
                let ea = self.export(*a, replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_unary((Name::from(*k), ea, t));
                t
            }
            Op::Binary(k, a, b) => {
                let (a, b) = if matches!(
                    k,
                    Binary::Add
                        | Binary::Multiply
                        | Binary::Min
                        | Binary::Max
                        | Binary::Equal
                        | Binary::NotEqual
                ) && a != b
                    && self.arena.ty(*a) == self.arena.ty(*b)
                    && (
                        self.arena.is_const(*a),
                        std::cmp::Reverse(self.arena.stage(*a)),
                        *a,
                    ) > (
                        self.arena.is_const(*b),
                        std::cmp::Reverse(self.arena.stage(*b)),
                        *b,
                    ) {
                    (b, a)
                } else {
                    (a, b)
                };
                let ea = self.export(*a, replace_neighbor);
                let eb = self.export(*b, replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_binary((Name::from(*k), ea, eb, t));
                t
            }
            Op::Ternary(k, a, b, c) => {
                let ea = self.export(*a, replace_neighbor);
                let eb = self.export(*b, replace_neighbor);
                let ec = self.export(*c, replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_ternary((Name::from(*k), ea, eb, ec, t));
                t
            }
            Op::Quaternary(k, a, b, c, d) => {
                let ea = self.export(*a, replace_neighbor);
                let eb = self.export(*b, replace_neighbor);
                let ec = self.export(*c, replace_neighbor);
                let ed = self.export(*d, replace_neighbor);
                let t = self.theory.make();
                self.theory
                    .insert_quaternary((Name::from(*k), ea, eb, ec, ed, t));
                t
            }
            Op::Choose(a, b, c) => {
                let ea = self.export(*a, replace_neighbor);
                let eb = self.export(*b, replace_neighbor);
                let ec = self.export(*c, replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_choose((ea, eb, ec, t));
                t
            }
            Op::Switch(x, xs) => {
                let ex = self.export(*x, replace_neighbor);
                let mut exs = Vec::with_capacity(xs.len());
                for &c in xs.iter() {
                    exs.push(self.export(c, replace_neighbor));
                }
                let t = self.theory.make();
                for &elem in &exs {
                    self.theory.insert_vec_child((t, elem));
                }
                let v = self.theory.intern_term_vec(exs);
                self.theory.insert_switch((ex, v, t));
                t
            }
            Op::Items(xs) => {
                let mut exs = Vec::with_capacity(xs.len());
                for &c in xs.iter() {
                    exs.push(self.export(c, replace_neighbor));
                }
                let t = self.theory.make();
                for &elem in &exs {
                    self.theory.insert_vec_child((t, elem));
                }
                let v = self.theory.intern_term_vec(exs);
                self.theory.insert_items((v, t));
                t
            }
            Op::Pick(x, xs) => {
                let ex = self.export(*x, replace_neighbor);
                let mut exs = Vec::with_capacity(xs.len());
                for &c in xs.iter() {
                    exs.push(self.export(c, replace_neighbor));
                }
                let t = self.theory.make();
                for &elem in &exs {
                    self.theory.insert_vec_child((t, elem));
                }
                let v = self.theory.intern_term_vec(exs);
                self.theory.insert_pick((ex, v, t));
                t
            }
            Op::Index {
                scope,
                binder,
                start,
                end,
                shared,
                limit,
            } => {
                let lo = self.export(*start, replace_neighbor);
                let hi = self.export(*end, replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_index((
                    i64::from(scope.saturating_add(self.scope_offset)),
                    i64::from(*binder),
                    lo,
                    hi,
                    *shared,
                    i64::from(*limit),
                    t,
                ));
                t
            }
            Op::Fold {
                reducer,
                index,
                body,
                filter,
                default,
            } => {
                let ej = self.export(*index, replace_neighbor);
                let eb = self.export(*body, replace_neighbor);
                let ef = self.export(*filter, replace_neighbor);
                let ed = self.export(*default, replace_neighbor);
                let t = self.theory.make();
                self.theory
                    .insert_fold((Name::from(*reducer), ej, eb, ef, ed, t));
                t
            }
            Op::Read {
                port, mode, index, ..
            } => {
                let sig = self.signals[*port as usize];
                if sig == self.sig_black {
                    self.black_term
                } else {
                    let ei = self.export(*index, replace_neighbor);
                    let t = self.theory.make();
                    self.theory
                        .insert_read_sig((sig, read_mode_to_name(*mode), ei, t));
                    t
                }
            }
            Op::Neighbor(_) => {
                if replace_neighbor {
                    self.black_term
                } else {
                    let t = self.theory.make();
                    self.theory.insert_neighbor((self.op_env, t));
                    t
                }
            }
            Op::Scan {
                port,
                direction,
                decay,
                body,
                ..
            } => {
                let sig = self.signals[*port as usize];
                let ed = self.export(*decay, replace_neighbor);
                if sig == self.sig_black {
                    let eb = self.export(*body, true);
                    let prod = self.theory.make();
                    self.theory
                        .insert_binary((Name::Multiply, self.black_term, ed, prod));
                    let sum = self.theory.make();
                    self.theory.insert_binary((Name::Add, prod, eb, sum));
                    sum
                } else {
                    let eb = self.export(*body, replace_neighbor);
                    let t = self.theory.make();
                    self.theory
                        .insert_scan_sig((sig, Name::from(*direction), ed, eb, t));
                    t
                }
            }
        };

        let needs_explicit_meta = match self.arena.op(id) {
            Op::Switch(..) | Op::Items(..) | Op::Pick(..) => true,
            Op::Binary(Binary::Subtract, a, b) => {
                matches!(self.arena.op(*b), Op::Unary(Unary::Floor, inner) if inner == a)
            }
            Op::Fold {
                reducer: Reducer::Sum,
                index,
                filter,
                ..
            } => crate::ir::analysis::includes_center(self.arena, *index, *filter),
            _ => false,
        };
        if needs_explicit_meta {
            let ty_id = self.interner.intern_ty(self.arena.ty(id));
            let (flags, free_indices) =
                arena_meta_facts(self.arena, id, self.scope_offset, self.interner);
            self.theory.insert_term_meta((
                out,
                TermMeta::with_facts(
                    ty_id,
                    self.arena.stage(id),
                    self.arena.bounds(id),
                    flags,
                    free_indices,
                ),
            ));
        }

        self.memo.insert((id, replace_neighbor), out);
        out
    }
}

/// Export an `Arena` operator body into a unified `Signal` + `Term` [`Theory`],
/// rewriting `Read`/`Scan` into `ReadSig`/`ScanSig`, folding black ports directly,
/// offsetting `Index` scopes by `scope_offset` so fused operators never collide,
/// and optionally baking `Domain::PARAM` scalar (`Int` / finite `Float`) values as
/// constants.
#[allow(clippy::too_many_arguments)]
pub(crate) fn export_term_signal(
    arena: &Arena,
    arena_root: ArenaTermId,
    op_env: Env,
    signals: &[Signal],
    scope_offset: u32,
    bake_scalars: Option<&[Constant]>,
    theory: &mut Theory,
    interner: &mut SearchInterner,
) -> Term {
    let none_term = theory.global_none();
    let black_term = theory.global_black();
    let sig_black = theory.find(theory.global_sig_black());
    let mut exporter = SignalExporter {
        arena,
        none_term,
        black_term,
        sig_black,
        op_env,
        signals,
        scope_offset,
        bake_scalars,
        theory,
        interner,
        memo: HashMap::new(),
    };
    exporter.export(arena_root, false)
}

/// Register per-environment resource-shape facts (`CurveEmpty`, `CurveFlat`,
/// `CurveSegment`, `CurveCrossing`, `GradFlat`, `GradLinear`) on `theory` and
/// register their coefficient parameter slots on `interner`.
pub(crate) fn register_env_shapes(
    arena: &Arena,
    env_id: EnvId,
    dst_env: Env,
    theory: &mut Theory,
    interner: &mut SearchInterner,
    copied_params: Option<&mut HashSet<(Env, u32)>>,
) {
    let Some(shapes) = arena.env_shapes(env_id) else {
        return;
    };
    let mut copied_params = copied_params;
    let mut coeff_term =
        |c: CoeffRef, theory: &mut Theory, interner: &mut SearchInterner| -> Term {
            match c {
                CoeffRef::NegOne => theory.global_neg_one(),
                CoeffRef::Zero => theory.global_zero(),
                CoeffRef::One => theory.global_one(),
                CoeffRef::Slot(slot) => {
                    if let Some(set) = copied_params.as_deref_mut()
                        && set.insert((dst_env, slot))
                    {
                        let pk = arena.param_key(env_id, slot);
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
                    let t = theory.make();
                    theory.insert_param((dst_env, i64::from(slot), t));
                    t
                }
            }
        };

    for &(slot, info) in shapes.curves.iter() {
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

    for &(slot, info) in shapes.gradients.iter() {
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

/// Export an `Arena` root into `theory`, optionally baking `bake` scalar
/// constants for `bake_env` directly into `Const` enodes.
#[allow(clippy::too_many_arguments)]
fn export_term(
    arena: &Arena,
    arena_root: ArenaTermId,
    finite_nonneg: bool,
    bake_env: EnvId,
    bake: &[(usize, Constant)],
    theory: &mut Theory,
    interner: &mut SearchInterner,
    maps: &mut ExportMaps,
) -> Term {
    let none_term = theory.global_none();
    if bake.is_empty() {
        export_seeded_to_search(
            arena,
            arena_root,
            none_term,
            finite_nonneg,
            bake_env,
            bake,
            theory,
            interner,
            &mut maps.arena_to_dst,
            &mut maps.env_to_dst,
            &mut maps.env_rev,
            &mut maps.copied_params,
        )
    } else {
        let mut local_memo = HashMap::new();
        export_seeded_to_search(
            arena,
            arena_root,
            none_term,
            finite_nonneg,
            bake_env,
            bake,
            theory,
            interner,
            &mut local_memo,
            &mut maps.env_to_dst,
            &mut maps.env_rev,
            &mut maps.copied_params,
        )
    }
}

/// Run bounded equality-saturation rounds on `Term`s inside `theory`.
fn run_term_saturation(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    fuel: &mut usize,
    growth_cap: usize,
    rounds_used: &mut usize,
    max_rounds: usize,
) -> bool {
    let mut any_changed = false;
    while *rounds_used < max_rounds && *fuel > 0 {
        *rounds_used += 1;
        theory.step_analyze(interner);
        theory.step_shapes(interner);
        let explored = theory.step_explore(interner);
        let mut derived = false;
        while theory.step_derive(interner) {
            derived = true;
        }
        let mut changed = explored | derived;
        if explored || derived {
            changed |= theory.run_settle(interner);
        }
        let validated = theory.step_validate(interner);
        changed |= validated;

        let admitted = admit_candidates(theory, interner, fuel, growth_cap);
        changed |= admitted;
        if admitted || validated {
            changed |= theory.run_settle(interner);
        }
        any_changed |= changed;
        if !changed {
            break;
        }
    }
    any_changed
}

/// Eliminate any `ScanSig($sig_black, dir, decay, body)` rows by substituting
/// `Neighbor -> $black` inside `body`, unioning with `black * decay + body'`,
/// and subsuming the black `ScanSig`.
pub(crate) fn eliminate_black_scans(theory: &mut Theory, interner: &mut SearchInterner) -> bool {
    let sig_black = theory.uf.signal_.find_imm(theory.global_sig_black());
    let mut black_scans: Vec<(Signal, Name, Term, Term, Term)> = Vec::new();
    for (sig, dir, decay, body, out) in theory.scan_sig_.iter_all() {
        if theory.uf.signal_.find_imm(sig) == sig_black {
            black_scans.push((
                sig,
                dir,
                theory.uf.term_.find_imm(decay),
                theory.uf.term_.find_imm(body),
                theory.uf.term_.find_imm(out),
            ));
        }
    }
    if black_scans.is_empty() {
        return false;
    }

    let num_terms = theory.uf.term_.len();
    let mut enodes = vec![None; num_terms];
    let uf = &theory.uf.term_;
    let mut put = |t: Term, node: TermEnode| {
        let ct = uf.find_imm(t);
        if let Some(slot) = enodes.get_mut(ct.0 as usize)
            && slot.is_none()
        {
            *slot = Some(node);
        }
    };
    theory.for_each_term_enode(&mut put);

    let black = theory.global_black();
    let mut memo: HashMap<Term, Term> = HashMap::new();
    for (sig, dir, decay, body, out) in black_scans {
        let body_sub = subst_neighbor_black(theory, &enodes, body, black, &mut memo);
        let prod = theory.make();
        theory.insert_binary((Name::Multiply, black, decay, prod));
        let sum = theory.make();
        theory.insert_binary((Name::Add, prod, body_sub, sum));
        theory.union(out, sum);
        theory.subsume_scan_sig((sig, dir, decay, body));
    }
    theory.canonicalize(interner);
    true
}

fn subst_neighbor_black(
    theory: &mut Theory,
    enodes: &[Option<TermEnode>],
    t: Term,
    black: Term,
    memo: &mut HashMap<Term, Term>,
) -> Term {
    let ct = theory.uf.term_.find_imm(t);
    if let Some(&mapped) = memo.get(&ct) {
        return mapped;
    }
    let Some(node) = enodes.get(ct.0 as usize).copied().flatten() else {
        return ct;
    };
    let out = match node {
        TermEnode::Neighbor(_) => black,
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_) => ct,
        TermEnode::Unary(op, a) => {
            let na = subst_neighbor_black(theory, enodes, a, black, memo);
            if na == theory.uf.term_.find_imm(a) {
                ct
            } else {
                let r = theory.make();
                theory.insert_unary((op, na, r));
                r
            }
        }
        TermEnode::Binary(op, a, b) => {
            let na = subst_neighbor_black(theory, enodes, a, black, memo);
            let nb = subst_neighbor_black(theory, enodes, b, black, memo);
            if na == theory.uf.term_.find_imm(a) && nb == theory.uf.term_.find_imm(b) {
                ct
            } else {
                let r = theory.make();
                theory.insert_binary((op, na, nb, r));
                r
            }
        }
        TermEnode::Ternary(op, a, b, c) => {
            let na = subst_neighbor_black(theory, enodes, a, black, memo);
            let nb = subst_neighbor_black(theory, enodes, b, black, memo);
            let nc = subst_neighbor_black(theory, enodes, c, black, memo);
            if na == theory.uf.term_.find_imm(a)
                && nb == theory.uf.term_.find_imm(b)
                && nc == theory.uf.term_.find_imm(c)
            {
                ct
            } else {
                let r = theory.make();
                theory.insert_ternary((op, na, nb, nc, r));
                r
            }
        }
        TermEnode::Quaternary(op, a, b, c, d) => {
            let na = subst_neighbor_black(theory, enodes, a, black, memo);
            let nb = subst_neighbor_black(theory, enodes, b, black, memo);
            let nc = subst_neighbor_black(theory, enodes, c, black, memo);
            let nd = subst_neighbor_black(theory, enodes, d, black, memo);
            if na == theory.uf.term_.find_imm(a)
                && nb == theory.uf.term_.find_imm(b)
                && nc == theory.uf.term_.find_imm(c)
                && nd == theory.uf.term_.find_imm(d)
            {
                ct
            } else {
                let r = theory.make();
                theory.insert_quaternary((op, na, nb, nc, nd, r));
                r
            }
        }
        TermEnode::Choose(c, a, b) => {
            let nc = subst_neighbor_black(theory, enodes, c, black, memo);
            let na = subst_neighbor_black(theory, enodes, a, black, memo);
            let nb = subst_neighbor_black(theory, enodes, b, black, memo);
            if nc == theory.uf.term_.find_imm(c)
                && na == theory.uf.term_.find_imm(a)
                && nb == theory.uf.term_.find_imm(b)
            {
                ct
            } else {
                let r = theory.make();
                theory.insert_choose((nc, na, nb, r));
                r
            }
        }
        _ => ct,
    };
    memo.insert(ct, out);
    out
}

/// Saturate `batch_roots` in an already-populated [`Theory`] (shared by effect
/// batch compilation and unified `Signal` + `Term` operator compilation).
pub(crate) fn saturate_roots(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    batch_roots: &[Term],
    run_spec: bool,
    fuse_targets: &HashSet<Signal>,
) -> SaturatedRoots {
    theory.canonicalize(interner);

    // Tighten `Fold` loop bounds, mark small pixel-dependent indices as
    // strip-shared, and collapse `width <= 1` scalar folds directly in `theory`
    // before stage-1 conditional specialization so collapsed loops already
    // expose their stage-1 guards.
    if donder_esat::loops::tighten_loops(theory, interner, donder_language::vm::STRIP as u32, true)
    {
        theory.canonicalize(interner);
    }

    // Pre-explore in-e-graph stage-1 conditional specialization: runs while
    // every e-class still has a single canonical enode (avoiding multi-enode
    // fanout and a second Bellman-Ford extraction), then immediately releases
    // all spec scratch tables before `explore` runs on both original and fast
    // path roots.
    let mut raw_specs: Vec<(Term, Term, Term, Term)> = Vec::new();
    if run_spec {
        let canon_roots: Vec<Term> = batch_roots.iter().map(|&r| theory.find(r)).collect();
        let canon_root_set: HashSet<Term> = canon_roots.iter().copied().collect();
        let mut root_metas: HashMap<Term, TermMeta> = HashMap::new();
        let mut stage_of: HashMap<Term, u8> = HashMap::new();
        for (t, m) in theory.term_meta_.iter_all() {
            let ct = theory.uf.term_.find_imm(t);
            if canon_root_set.contains(&ct) {
                root_metas.insert(ct, m);
            }
            stage_of.insert(ct, m.min_stage);
        }
        let mut guarded_roots: HashSet<Term> = HashSet::new();
        for (c, _, _, out) in theory.choose_.iter_all() {
            let out_c = theory.uf.term_.find_imm(out);
            if canon_root_set.contains(&out_c)
                && stage_of
                    .get(&theory.uf.term_.find_imm(c))
                    .copied()
                    .unwrap_or(4)
                    <= 1
            {
                guarded_roots.insert(out_c);
            }
        }
        let mut any_spec_root = false;
        for &canon in &canon_roots {
            let Some(&meta) = root_metas.get(&canon) else {
                continue;
            };
            if meta.ty != TY_COLOR || meta.min_stage < 4 || guarded_roots.contains(&canon) {
                continue;
            }
            theory.insert_body_root((canon,));
            any_spec_root = true;
        }
        if any_spec_root {
            theory.run_run_spec(interner);
            for (g, val, orig, fast) in theory.spec_val_.iter_all() {
                let orig_c = theory.uf.term_.find_imm(orig);
                let fast_c = theory.uf.term_.find_imm(fast);
                if canon_root_set.contains(&orig_c) && fast_c != orig_c {
                    raw_specs.push((
                        theory.uf.term_.find_imm(g),
                        theory.uf.term_.find_imm(val),
                        orig_c,
                        fast_c,
                    ));
                }
            }
            theory.release_spec_val();
        }
    }

    // Tighten any loops newly exposed inside stage-1 specialized `fast` paths.
    if !raw_specs.is_empty()
        && donder_esat::loops::tighten_loops(
            theory,
            interner,
            donder_language::vm::STRIP as u32,
            true,
        )
    {
        theory.canonicalize(interner);
    }

    // Discover finite linear float regions directly in the e-graph across both
    // original and pre-explore specialized roots, then settle eager confluent
    // hooks before `explore`.
    let mut affine_roots: Vec<Term> = Vec::with_capacity(batch_roots.len() + raw_specs.len());
    affine_roots.extend_from_slice(batch_roots);
    for &(_, _, _, fast) in &raw_specs {
        affine_roots.push(fast);
    }
    let any_affine = donder_esat::affine::collect_affine_candidates(theory, &affine_roots);
    if any_affine {
        theory.canonicalize(interner);
    }

    let initial_term_count = theory.uf.term_.len() as u32;

    // All imported (and pre-explore specialized) terms already have eager
    // `term-meta` and confluent `simplify` settled inside `canonicalize()`, so
    // advance `ranges` past the seeded tick.
    theory.sync_ranges();

    if any_affine {
        theory.step_validate(interner);
    }

    let batch_len = batch_roots.len().max(1);
    let initial_terms = theory.term_enode_count();
    let growth_cap = initial_terms.saturating_add(MAX_GROWTH_PER_BODY.saturating_mul(batch_len));
    let mut fuel = MAX_UNIONS_PER_BODY.saturating_mul(batch_len);

    if admit_candidates(theory, interner, &mut fuel, growth_cap) {
        theory.run_settle(interner);
    }

    let mut rounds_used = 0usize;
    run_term_saturation(
        theory,
        interner,
        &mut fuel,
        growth_cap,
        &mut rounds_used,
        MAX_ROUNDS,
    );

    if donder_esat::loops::tighten_loops(theory, interner, donder_language::vm::STRIP as u32, false)
    {
        theory.canonicalize(interner);
    }

    eliminate_black_scans(theory, interner);

    let (extraction, reused_overrides) = match run_cull_and_stencil(
        theory,
        interner,
        batch_roots,
        initial_term_count,
        fuse_targets,
    ) {
        CullStep::Unchanged(Some(boxed)) => {
            let (ext, overrides) = *boxed;
            theory.run_release_explore(interner);
            (ext, Some(overrides))
        }
        CullStep::Unchanged(None) => {
            theory.run_release_explore(interner);
            (
                prepare_extraction_with_fuse(theory, initial_term_count, fuse_targets.clone()),
                None,
            )
        }
        CullStep::Changed => {
            theory.run_settle(interner);
            run_term_saturation(
                theory,
                interner,
                &mut fuel,
                growth_cap,
                &mut rounds_used,
                MAX_ROUNDS,
            );
            theory.run_release_explore(interner);
            (
                prepare_extraction_with_fuse(theory, initial_term_count, fuse_targets.clone()),
                None,
            )
        }
    };

    // Score pre-explore stage-1 specializations against the single final
    // Bellman-Ford extraction (both original and fast paths have now been
    // saturated by `explore`).
    let mut stage1_guards: HashMap<Term, (Term, Term, Term)> = HashMap::new();
    if !raw_specs.is_empty() {
        let black_c = theory.find(theory.global_black());
        let mut best_cost_for: HashMap<Term, u128> = HashMap::new();
        for (g, val, orig, fast) in raw_specs {
            let orig_c = theory.find(orig);
            let fast_c = theory.find(fast);
            if fast_c == orig_c {
                continue;
            }
            let Some((orig_cost, _)) = extraction.best.get(orig_c.0 as usize).and_then(|s| *s)
            else {
                continue;
            };
            let Some((fast_cost, fast_node)) =
                extraction.best.get(fast_c.0 as usize).and_then(|s| *s)
            else {
                continue;
            };
            let total_collapse = fast_c == black_c
                || matches!(
                    fast_node,
                    TermEnode::Read(_, _, Name::Current, _)
                        | TermEnode::ReadSig(_, Name::Current, _)
                );
            let major_win = fast_cost.saturating_mul(2) <= orig_cost
                && orig_cost.saturating_sub(fast_cost) >= 12 * 128;
            if !((total_collapse && orig_cost >= 4 * 128) || major_win) {
                continue;
            }
            if best_cost_for
                .get(&orig_c)
                .is_none_or(|&prev| fast_cost < prev)
            {
                best_cost_for.insert(orig_c, fast_cost);
                stage1_guards.insert(orig_c, (theory.find(g), theory.find(val), fast_c));
            }
        }
    }

    SaturatedRoots {
        extraction,
        reused_overrides,
        stage1_guards,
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
    let mut probe_roots: Vec<Term> = Vec::with_capacity(requests.len());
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
        let root = export_slots_for_probe(
            slots,
            values,
            black_port,
            probe_env,
            req_idx as u32,
            theory,
            interner,
        );
        probe_roots.push(root);
    }

    theory.canonicalize(interner);

    let black_c = theory.find(theory.global_black());
    let mut quick_meta = vec![TermMeta::default(); theory.uf.term_.len()];
    for (t, m) in theory.term_meta_.iter_all() {
        quick_meta[theory.uf.term_.find_imm(t).0 as usize] = m;
    }
    let mut read_port_of: HashMap<Term, u32> = HashMap::new();
    for (_, port, mode, _, out) in theory.read_.iter_all() {
        if mode == Name::Current {
            read_port_of.insert(theory.uf.term_.find_imm(out), port as u32);
        }
    }

    let mut unresolved: Vec<Term> = Vec::new();
    for &r in &probe_roots {
        let c = theory.find(r);
        let settled = c == black_c
            || quick_meta[c.0 as usize].const_datum != NO_DATUM
            || read_port_of.contains_key(&c);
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
                let mt = quick_meta[c.0 as usize];
                if mt.const_datum != NO_DATUM
                    && let Value::Color(col) = interner.datum_value(mt.const_datum).value
                {
                    return if col == Color::BLACK {
                        PortProbe::Black
                    } else {
                        PortProbe::ConstColor(col)
                    };
                }
                if let Some(&port) = read_port_of.get(&c) {
                    return PortProbe::PassThrough(port);
                }
                PortProbe::Other
            })
            .collect();
    }

    let empty_fuse = HashSet::new();
    let sat = saturate_roots(theory, interner, &unresolved, false, &empty_fuse);
    let black_c = theory.find(theory.global_black());
    let mut meta = vec![TermMeta::default(); theory.uf.term_.len()];
    for (t, m) in theory.term_meta_.iter_all() {
        meta[theory.uf.term_.find_imm(t).0 as usize] = m;
    }

    probe_roots
        .into_iter()
        .map(|r| {
            let c = theory.find(r);
            if c == black_c {
                return PortProbe::Black;
            }
            let mt = meta[c.0 as usize];
            if mt.const_datum != NO_DATUM
                && let Value::Color(col) = interner.datum_value(mt.const_datum).value
            {
                return if col == Color::BLACK {
                    PortProbe::Black
                } else {
                    PortProbe::ConstColor(col)
                };
            }
            match sat.extraction.best[c.0 as usize].map(|(_, n)| n) {
                Some(TermEnode::Const(d)) => match interner.datum_value(d).value {
                    Value::Color(col) if col == Color::BLACK => PortProbe::Black,
                    Value::Color(col) => PortProbe::ConstColor(col),
                    _ => PortProbe::Other,
                },
                Some(TermEnode::Read(_, port, Name::Current, _)) => {
                    PortProbe::PassThrough(port as u32)
                }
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
    probe_scope: u32,
    none_term: Term,
    black_term: Term,
    active_loops: HashMap<VReg, Term>,
    memo: HashMap<(VReg, bool), Term>,
    theory: &'a mut Theory,
    interner: &'a mut SearchInterner,
}

impl ProbeExporter<'_> {
    fn export(&mut self, v: VReg, replace_neighbor: bool) -> Term {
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
                let t = self.theory.make();
                self.theory.insert_const((d, t));
                t
            }
            Name::Param => {
                let idx = g.param(v) as usize;
                if g.domain(v) == Domain::PARAM
                    && let Some(val) = self.values.get(idx)
                {
                    let d = self.interner.intern_datum(val);
                    let t = self.theory.make();
                    self.theory.insert_const((d, t));
                    t
                } else {
                    let t = self.theory.make();
                    self.theory.insert_param((self.probe_env, idx as i64, t));
                    t
                }
            }
            Name::Integral => {
                let t = self.theory.make();
                self.theory
                    .insert_integral((self.probe_env, i64::from(g.param(v)), t));
                t
            }
            Name::Context => {
                let t = self.theory.make();
                self.theory.insert_context((g.tag(v), t));
                t
            }
            Name::Neighbor => {
                if replace_neighbor {
                    self.black_term
                } else {
                    let t = self.theory.make();
                    self.theory.insert_neighbor((self.probe_env, t));
                    t
                }
            }
            Name::Unary => {
                let a = self.export(args[0], replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_unary((g.tag(v), a, t));
                t
            }
            Name::Binary => {
                let a = self.export(args[0], replace_neighbor);
                let b = self.export(args[1], replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_binary((g.tag(v), a, b, t));
                t
            }
            Name::Ternary => {
                let a = self.export(args[0], replace_neighbor);
                let b = self.export(args[1], replace_neighbor);
                let c = self.export(args[2], replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_ternary((g.tag(v), a, b, c, t));
                t
            }
            Name::Quaternary => {
                let a = self.export(args[0], replace_neighbor);
                let b = self.export(args[1], replace_neighbor);
                let c = self.export(args[2], replace_neighbor);
                let d = self.export(args[3], replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_quaternary((g.tag(v), a, b, c, d, t));
                t
            }
            Name::Choose => {
                let c = self.export(args[0], replace_neighbor);
                let a = self.export(args[1], replace_neighbor);
                let b = self.export(args[2], replace_neighbor);
                let t = self.theory.make();
                self.theory.insert_choose((c, a, b, t));
                t
            }
            Name::Switch | Name::Pick => {
                let x = self.export(args[0], replace_neighbor);
                let mut exs = Vec::with_capacity(args.len().saturating_sub(1));
                for &c in &args[1..] {
                    exs.push(self.export(c, replace_neighbor));
                }
                let t = self.theory.make();
                let tv = self.theory.intern_term_vec(exs);
                if g.form(v) == Name::Switch {
                    self.theory.insert_switch((x, tv, t));
                } else {
                    self.theory.insert_pick((x, tv, t));
                }
                let ty_id = self.interner.intern_ty(&g.ty(v));
                let dom = g.domain(v);
                let flags = if is_varying_domain(dom) {
                    META_HAS_VARYING
                } else {
                    0
                } | META_FREE_OVERFLOW;
                self.theory.insert_term_meta((
                    t,
                    TermMeta::with_facts(ty_id, stage(dom), Band::ANY, flags, 0),
                ));
                t
            }
            Name::Items => {
                let mut exs = Vec::with_capacity(args.len());
                for &c in &args {
                    exs.push(self.export(c, replace_neighbor));
                }
                let t = self.theory.make();
                let tv = self.theory.intern_term_vec(exs);
                self.theory.insert_items((tv, t));
                let ty_id = self.interner.intern_ty(&g.ty(v));
                let dom = g.domain(v);
                let flags = if is_varying_domain(dom) {
                    META_HAS_VARYING
                } else {
                    0
                } | META_FREE_OVERFLOW;
                self.theory.insert_term_meta((
                    t,
                    TermMeta::with_facts(ty_id, stage(dom), Band::ANY, flags, 0),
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
                let idx_t = self.theory.make();
                self.theory.insert_index((
                    i64::from(self.probe_scope),
                    i64::from(lp_id.0),
                    lo,
                    hi,
                    lp.shared,
                    i64::from(lp.max_span),
                    idx_t,
                ));
                self.active_loops.insert(lp.index, idx_t);
                let body = self.export(lp.body, replace_neighbor);
                let filter = lp
                    .filter
                    .map_or(self.none_term, |f| self.export(f, replace_neighbor));
                let default = lp
                    .default
                    .map_or(self.none_term, |d| self.export(d, replace_neighbor));
                self.active_loops.remove(&lp.index);
                let t = self.theory.make();
                self.theory
                    .insert_fold((g.tag(v), idx_t, body, filter, default, t));
                t
            }
            Name::Read => {
                let port = g.slot(v);
                if self.black_port.is_none() || self.black_port == Some(port) {
                    self.black_term
                } else {
                    let idx = args
                        .first()
                        .map_or(self.none_term, |&a| self.export(a, replace_neighbor));
                    let t = self.theory.make();
                    self.theory
                        .insert_read((self.probe_env, i64::from(port), g.tag(v), idx, t));
                    t
                }
            }
            Name::Scan => {
                let port = g.slot(v);
                if self.black_port.is_none() || self.black_port == Some(port) {
                    let decay = self.export(args[0], replace_neighbor);
                    let body = self.export(args[1], true);
                    let prod = self.theory.make();
                    self.theory
                        .insert_binary((Name::Multiply, self.black_term, decay, prod));
                    let sum = self.theory.make();
                    self.theory.insert_binary((Name::Add, prod, body, sum));
                    sum
                } else {
                    let decay = self.export(args[0], replace_neighbor);
                    let body = self.export(args[1], replace_neighbor);
                    let t = self.theory.make();
                    self.theory.insert_scan((
                        self.probe_env,
                        i64::from(port),
                        g.tag(v),
                        decay,
                        body,
                        t,
                    ));
                    t
                }
            }
            Name::Tap => {
                let port = g.slot(v);
                let [w, sh, val] = g.tap(v).unwrap_or([None, None, None]);
                if self.black_port.is_none() || self.black_port == Some(port) {
                    let mut acc = self.black_term;
                    for opt_a in [w, sh, val].into_iter().flatten() {
                        let ea = self.export(opt_a, true);
                        let p = self.theory.make();
                        self.theory.insert_binary((Name::Multiply, acc, ea, p));
                        acc = p;
                    }
                    acc
                } else {
                    let idx = self.export(args[0], replace_neighbor);
                    let ew = w.map_or(self.none_term, |x| self.export(x, replace_neighbor));
                    let es = sh.map_or(self.none_term, |x| self.export(x, replace_neighbor));
                    let ev = val.map_or(self.none_term, |x| self.export(x, replace_neighbor));
                    let t = self.theory.make();
                    self.theory.insert_tap((
                        self.probe_env,
                        i64::from(port),
                        g.tag(v),
                        idx,
                        ew,
                        es,
                        ev,
                        t,
                    ));
                    t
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
    probe_scope: u32,
    theory: &mut Theory,
    interner: &mut SearchInterner,
) -> Term {
    let none_term = theory.global_none();
    let black_term = theory.global_black();
    let mut exporter = ProbeExporter {
        slots,
        values,
        black_port,
        probe_env,
        probe_scope,
        none_term,
        black_term,
        active_loops: HashMap::new(),
        memo: HashMap::new(),
        theory,
        interner,
    };
    exporter.export(slots.root, false)
}

/// Run batched equality saturation on `jobs` and build VM [`Slots`] directly
/// from `Theory` without reconstructing back into `ir::Arena`.
///
/// Returns `(keep_bindings, candidate_slots)` per candidate in `[guarded?, base, packed?]` order.
pub(crate) fn compile_bodies_to_slots(
    arena: &Arena,
    state: &mut Option<(Theory, SearchInterner)>,
    jobs: &[CompileBodyJob<'_>],
) -> Vec<Vec<(Box<[usize]>, Slots)>> {
    if jobs.is_empty() {
        return Vec::new();
    }
    type UniqueBodyKey<'a> = (ArenaTermId, bool, EnvId, &'a [(usize, Constant)]);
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
    let mut batch_roots: Vec<Term> = Vec::with_capacity(unique.len());
    for &(arena_root, finite_nonneg, bake_env, bake) in &unique {
        let dst_root = export_term(
            arena,
            arena_root,
            finite_nonneg,
            bake_env,
            bake,
            theory,
            interner,
            &mut maps,
        );
        batch_roots.push(dst_root);
    }

    let empty_fuse = HashSet::new();
    let mut sat = saturate_roots(theory, interner, &batch_roots, true, &empty_fuse);

    let mut meta = vec![TermMeta::default(); theory.uf.term_.len()];
    for (t, m) in theory.term_meta_.iter_all() {
        meta[theory.uf.term_.find_imm(t).0 as usize] = m;
    }

    let mut dag_scratch = DagScratch::new(&sat.extraction.best);
    struct PreparedRoot {
        canon: Term,
        base_overrides: HashMap<Term, TermEnode>,
        guarded_overrides: Option<HashMap<Term, TermEnode>>,
        packed_overrides: Option<HashMap<Term, TermEnode>>,
        stage1_guard: Option<(Term, Term, Term, HashMap<Term, TermEnode>)>,
    }

    let mut prepared = Vec::with_capacity(unique.len());
    for (root_i, root) in batch_roots.into_iter().enumerate() {
        let canon = theory.find(root);
        let base_overrides = match sat.reused_overrides.as_mut() {
            Some(list) => std::mem::take(&mut list[root_i]),
            None => sat
                .extraction
                .refine_root_dag(theory, canon, &mut dag_scratch),
        };
        let guarded_overrides =
            sat.extraction
                .guarded_overrides(theory, canon, &base_overrides, &mut dag_scratch);
        let packed_overrides =
            sat.extraction
                .packed_overrides(theory, canon, &base_overrides, &mut dag_scratch);
        let stage1_guard = sat.stage1_guards.get(&canon).map(|&(g, val, fast_c)| {
            let fast_ov = sat
                .extraction
                .refine_root_dag(theory, fast_c, &mut dag_scratch);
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
        meta: &meta,
    };

    let mut out = Vec::with_capacity(jobs.len());
    for (job, u_idx) in jobs.iter().zip(job_to_unique) {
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

#[allow(clippy::too_many_arguments)]
fn export_seeded_to_search(
    arena: &Arena,
    id: ArenaTermId,
    none_term: Term,
    finite_nonneg: bool,
    bake_env: EnvId,
    bake: &[(usize, Constant)],
    theory: &mut Theory,
    interner: &mut SearchInterner,
    memo: &mut HashMap<(ArenaTermId, bool), Term>,
    envs: &mut HashMap<(EnvId, bool), Env>,
    env_rev: &mut Vec<EnvId>,
    copied_params: &mut HashSet<(Env, u32)>,
) -> Term {
    if let Some(&mapped) = memo.get(&(id, finite_nonneg)) {
        return mapped;
    }

    let get_env = |theory: &mut Theory,
                   interner: &mut SearchInterner,
                   env_id: EnvId,
                   envs: &mut HashMap<(EnvId, bool), Env>,
                   env_rev: &mut Vec<EnvId>,
                   copied_params: &mut HashSet<(Env, u32)>|
     -> Env {
        if let Some(&dst_env) = envs.get(&(env_id, finite_nonneg)) {
            return dst_env;
        }
        let idx = env_rev.len() as i64;
        env_rev.push(env_id);
        let dst_env = theory.make();
        theory.insert_body_env((idx, dst_env));
        interner.set_env_finite_nonneg(dst_env.0, finite_nonneg);
        envs.insert((env_id, finite_nonneg), dst_env);
        register_env_shapes(
            arena,
            env_id,
            dst_env,
            theory,
            interner,
            Some(copied_params),
        );
        dst_env
    };

    let copy_param = |interner: &mut SearchInterner,
                      env_id: EnvId,
                      dst_env: Env,
                      slot: u32,
                      copied_params: &mut HashSet<(Env, u32)>| {
        if !copied_params.insert((dst_env, slot)) {
            return;
        }
        let pk = arena.param_key(env_id, slot);
        let ty_id = interner.intern_ty(&pk.ty);
        interner.register_param(
            dst_env.0,
            slot,
            ty_id,
            stage(pk.domain),
            is_varying_domain(pk.domain),
            pk.bounds,
        );
    };

    let out = match arena.op(id) {
        Op::Absent => none_term,
        Op::Const(c) => {
            let v = interner.intern_datum(c);
            let t = theory.make();
            theory.insert_const((v, t));
            t
        }
        Op::Param(env_id, slot) => {
            if *env_id == bake_env
                && let Some((_, c)) = bake.iter().find(|&&(s, _)| s == *slot as usize)
            {
                let v = interner.intern_datum(c);
                let t = theory.make();
                theory.insert_const((v, t));
                t
            } else {
                let dst_env = get_env(theory, interner, *env_id, envs, env_rev, copied_params);
                copy_param(interner, *env_id, dst_env, *slot, copied_params);
                let t = theory.make();
                theory.insert_param((dst_env, i64::from(*slot), t));
                t
            }
        }
        Op::Integral(env_id, slot) => {
            let dst_env = get_env(theory, interner, *env_id, envs, env_rev, copied_params);
            copy_param(interner, *env_id, dst_env, *slot, copied_params);
            let t = theory.make();
            theory.insert_integral((dst_env, i64::from(*slot), t));
            t
        }
        Op::Context(k) => {
            let t = theory.make();
            theory.insert_context((Name::from(*k), t));
            t
        }
        Op::Unary(k, a) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_unary((Name::from(*k), ea, t));
            t
        }
        Op::Binary(k, a, b) => {
            let (a, b) = if matches!(
                k,
                Binary::Add
                    | Binary::Multiply
                    | Binary::Min
                    | Binary::Max
                    | Binary::Equal
                    | Binary::NotEqual
            ) && a != b
                && arena.ty(*a) == arena.ty(*b)
                && (arena.is_const(*a), std::cmp::Reverse(arena.stage(*a)), *a)
                    > (arena.is_const(*b), std::cmp::Reverse(arena.stage(*b)), *b)
            {
                (b, a)
            } else {
                (a, b)
            };
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_binary((Name::from(*k), ea, eb, t));
            t
        }
        Op::Ternary(k, a, b, c) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ec = export_seeded_to_search(
                arena,
                *c,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_ternary((Name::from(*k), ea, eb, ec, t));
            t
        }
        Op::Quaternary(k, a, b, c, d) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ec = export_seeded_to_search(
                arena,
                *c,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ed = export_seeded_to_search(
                arena,
                *d,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_quaternary((Name::from(*k), ea, eb, ec, ed, t));
            t
        }
        Op::Choose(a, b, c) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ec = export_seeded_to_search(
                arena,
                *c,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_choose((ea, eb, ec, t));
            t
        }
        Op::Switch(x, xs) => {
            let ex = export_seeded_to_search(
                arena,
                *x,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    none_term,
                    finite_nonneg,
                    bake_env,
                    bake,
                    theory,
                    interner,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                ));
            }
            let t = theory.make();
            for &elem in &exs {
                theory.insert_vec_child((t, elem));
            }
            let v = theory.intern_term_vec(exs);
            theory.insert_switch((ex, v, t));
            t
        }
        Op::Items(xs) => {
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    none_term,
                    finite_nonneg,
                    bake_env,
                    bake,
                    theory,
                    interner,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                ));
            }
            let t = theory.make();
            for &elem in &exs {
                theory.insert_vec_child((t, elem));
            }
            let v = theory.intern_term_vec(exs);
            theory.insert_items((v, t));
            t
        }
        Op::Pick(x, xs) => {
            let ex = export_seeded_to_search(
                arena,
                *x,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    none_term,
                    finite_nonneg,
                    bake_env,
                    bake,
                    theory,
                    interner,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                ));
            }
            let t = theory.make();
            for &elem in &exs {
                theory.insert_vec_child((t, elem));
            }
            let v = theory.intern_term_vec(exs);
            theory.insert_pick((ex, v, t));
            t
        }
        Op::Index {
            scope,
            binder,
            start,
            end,
            shared,
            limit,
        } => {
            let lo = export_seeded_to_search(
                arena,
                *start,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let hi = export_seeded_to_search(
                arena,
                *end,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_index((
                i64::from(*scope),
                i64::from(*binder),
                lo,
                hi,
                *shared,
                i64::from(*limit),
                t,
            ));
            t
        }
        Op::Fold {
            reducer,
            index,
            body,
            filter,
            default,
        } => {
            let ej = export_seeded_to_search(
                arena,
                *index,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *body,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ef = export_seeded_to_search(
                arena,
                *filter,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ed = export_seeded_to_search(
                arena,
                *default,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_fold((Name::from(*reducer), ej, eb, ef, ed, t));
            t
        }
        Op::Read {
            env,
            port,
            mode,
            index,
        } => {
            let dst_env = get_env(theory, interner, *env, envs, env_rev, copied_params);
            let ei = export_seeded_to_search(
                arena,
                *index,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_read((dst_env, i64::from(*port), read_mode_to_name(*mode), ei, t));
            t
        }
        Op::Neighbor(env) => {
            let dst_env = get_env(theory, interner, *env, envs, env_rev, copied_params);
            let t = theory.make();
            theory.insert_neighbor((dst_env, t));
            t
        }
        Op::Scan {
            env,
            port,
            direction,
            decay,
            body,
        } => {
            let dst_env = get_env(theory, interner, *env, envs, env_rev, copied_params);
            let ed = export_seeded_to_search(
                arena,
                *decay,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *body,
                none_term,
                finite_nonneg,
                bake_env,
                bake,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_scan((dst_env, i64::from(*port), Name::from(*direction), ed, eb, t));
            t
        }
    };

    let needs_explicit_meta = match arena.op(id) {
        Op::Switch(..) | Op::Items(..) | Op::Pick(..) => true,
        Op::Binary(Binary::Subtract, a, b) => {
            matches!(arena.op(*b), Op::Unary(Unary::Floor, inner) if inner == a)
        }
        Op::Fold {
            reducer: Reducer::Sum,
            index,
            filter,
            ..
        } => crate::ir::analysis::includes_center(arena, *index, *filter),
        _ => false,
    };
    if needs_explicit_meta {
        let ty_id = interner.intern_ty(arena.ty(id));
        let (flags, free_indices) = arena_meta_facts(arena, id, 0, interner);
        theory.insert_term_meta((
            out,
            TermMeta::with_facts(
                ty_id,
                arena.stage(id),
                arena.bounds(id),
                flags,
                free_indices,
            ),
        ));
    }

    memo.insert((id, finite_nonneg), out);
    out
}

fn arena_has_ordered(arena: &Arena, root: ArenaTermId) -> bool {
    let mut visited = HashSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        match arena.op(id) {
            Op::Fold { .. } | Op::Scan { .. } => return true,
            Op::Unary(_, a) | Op::Read { index: a, .. } => stack.push(*a),
            Op::Binary(_, a, b)
            | Op::Index {
                start: a, end: b, ..
            } => {
                stack.push(*a);
                stack.push(*b);
            }
            Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => {
                stack.push(*a);
                stack.push(*b);
                stack.push(*c);
            }
            Op::Quaternary(_, a, b, c, d) => {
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
            Op::Absent
            | Op::Const(_)
            | Op::Param(..)
            | Op::Integral(..)
            | Op::Context(_)
            | Op::Neighbor(_) => {}
        }
    }
    false
}

fn arena_meta_facts(
    arena: &Arena,
    id: ArenaTermId,
    scope_offset: u32,
    interner: &mut SearchInterner,
) -> (u8, u64) {
    let mut flags = 0u8;
    if arena_has_ordered(arena, id) {
        flags |= META_HAS_ORDERED;
    }
    if is_varying_domain(arena.domain(id)) {
        flags |= META_HAS_VARYING;
    }
    let mut free_indices = 0u64;
    for &idx_id in arena.free(id) {
        if let Op::Index { scope, binder, .. } = *arena.op(idx_id) {
            let bit = interner.index_bit(
                i64::from(scope.saturating_add(scope_offset)),
                i64::from(binder),
            );
            if bit < 64 {
                free_indices |= 1u64 << bit;
            } else {
                flags |= META_FREE_OVERFLOW;
                free_indices = 0;
                break;
            }
        }
    }
    (flags, free_indices)
}

fn read_mode_to_name(m: ReadMode) -> Name {
    match m {
        ReadMode::Current => Name::Current,
        ReadMode::Local => Name::Local,
        ReadMode::Shifted(e) => e.into(),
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
    let mut pending: Vec<(i64, Term, Term)> = Vec::new();
    for (a, b, pref) in theory.candidate_.iter_all() {
        let ra = theory.uf.term_.find(a);
        let rb = theory.uf.term_.find(b);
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
        theory
            .candidate_
            .retain_rows(|(a, b, _)| uf.find_imm(a) != uf.find_imm(b));
    }
    changed
}
