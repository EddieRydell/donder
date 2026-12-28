//! In-e-graph neighborhood stencil recognition, vanishing-tail support guards,
//! strip-extent guards, and prefix-packed fold compaction operating directly on
//! [`donder_esat::engine::Theory`] inside the equality-saturation loop.
use super::{
    Name,
    dag_extract::{
        DagScratch, ExtractionState, for_each_enode_child, prepare_extraction_with_fuse,
    },
};
use donder_esat::{
    Band,
    engine::{
        self as esat_engine, NO_DATUM, SearchInterner, Signal, TY_COLOR, TY_FLOAT, TY_INT, TY_VOID,
        Term, TermEnode, TermMeta, Theory, binary_range_impl, context_bounds_impl,
        ternary_range_impl, unary_range_impl,
    },
    runtime::{EclassProvider, Relation},
};
use donder_language::{
    ir::{Constant, Reducer},
    sampling::EXP_ZERO,
    scalar,
    values::Value,
    vm::STRIP,
};
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) type ReusedExtraction = (ExtractionState, Vec<HashMap<Term, TermEnode>>);

/// Result of one in-e-graph stencil, guard, and prefix-packing pass.
pub(super) enum CullStep {
    /// No new `Tap`, `GuardedFold`, or `PackedFold` enodes were emitted.
    /// Carries the already-computed extraction state and per-root base overrides
    /// when `theory.fold_.len() > 0` so final extraction can reuse them directly.
    Unchanged(Option<Box<ReusedExtraction>>),
    /// At least one new `Tap`, `GuardedFold`, or `PackedFold` enode was unioned
    /// and canonicalized into `theory`.
    Changed,
}

/// Run one in-e-graph stencil, guard, and prefix-packing pass over all canonical
/// `Fold` e-classes reachable from `batch_roots`.
pub(super) fn run_cull_and_stencil(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    batch_roots: &[Term],
    initial_term_count: u32,
    fuse_targets: &HashSet<Signal>,
) -> CullStep {
    if theory.fold_.len() == 0 {
        return CullStep::Unchanged(None);
    }

    let extraction = prepare_extraction_with_fuse(theory, initial_term_count, fuse_targets.clone());
    let num_terms = theory.uf.term_.len();
    let mut meta = vec![TermMeta::default(); num_terms];
    for (t, m) in theory.term_meta_.iter_all() {
        let idx = t.0 as usize;
        if idx < num_terms {
            meta[idx] = m;
        }
    }

    let mut scratch = DagScratch::new(&extraction.best);
    let mut seen_folds: HashSet<(Name, Term, Term, Term, Term)> = HashSet::new();
    let mut stenciled: HashSet<Term> = HashSet::new();
    let mut all_overrides: Vec<HashMap<Term, TermEnode>> = Vec::with_capacity(batch_roots.len());
    let mut any = false;

    for &raw_root in batch_roots {
        let root = theory.find(raw_root);
        let overrides = extraction.refine_root_dag(theory, root, &mut scratch);
        for (&t, &node) in &overrides {
            scratch.chosen[t.0 as usize] = Some(node);
        }

        let folds = collect_reachable_folds(theory, &scratch.chosen, root);
        for (fold_t, op, j, body, filter, default) in folds {
            let fold_key = (op, j, body, filter, default);
            if !seen_folds.insert(fold_key) {
                continue;
            }
            if stenciled.contains(&fold_t)
                || matches!(
                    scratch.chosen[body.0 as usize],
                    Some(TermEnode::Tap(..) | TermEnode::TapSig(..))
                )
            {
                stenciled.insert(fold_t);
                continue;
            }

            if try_emit_stencil(
                theory,
                &scratch.chosen,
                &meta,
                fold_t,
                op,
                j,
                body,
                filter,
                default,
            ) {
                stenciled.insert(fold_t);
                any = true;
                continue;
            }

            if try_emit_guards(
                theory,
                interner,
                &scratch.chosen,
                &meta,
                fold_t,
                op,
                j,
                body,
                filter,
                default,
            ) {
                any = true;
            }

            if try_emit_pack(
                theory,
                interner,
                &scratch.chosen,
                &meta,
                fold_t,
                op,
                j,
                body,
                filter,
                default,
            ) {
                any = true;
            }
        }

        for &t in overrides.keys() {
            let ti = t.0 as usize;
            scratch.chosen[ti] = extraction.best[ti].map(|(_, node)| node);
        }
        all_overrides.push(overrides);
    }

    if any {
        theory.canonicalize(interner);
        CullStep::Changed
    } else {
        CullStep::Unchanged(Some(Box::new((extraction, all_overrides))))
    }
}

fn collect_reachable_folds(
    theory: &Theory,
    chosen: &[Option<TermEnode>],
    root: Term,
) -> Vec<(Term, Name, Term, Term, Term, Term)> {
    let mut visited = vec![false; chosen.len()];
    let mut stack = vec![root];
    let mut folds = Vec::new();
    while let Some(t) = stack.pop() {
        let ti = t.0 as usize;
        if ti >= visited.len() || visited[ti] {
            continue;
        }
        visited[ti] = true;
        let Some(node) = chosen[ti] else {
            continue;
        };
        if let TermEnode::Fold(op, j, body, filter, default) = node {
            folds.push((t, op, j, body, filter, default));
        }
        for_each_enode_child(theory, node, |c| {
            if (c.0 as usize) < visited.len() && !visited[c.0 as usize] {
                stack.push(c);
            }
        });
    }
    folds
}

#[inline]
fn mk_const(theory: &mut Theory, interner: &mut SearchInterner, value: Value) -> Term {
    let d = interner.intern_datum(&Constant {
        ty: scalar::value_type(&value),
        value: scalar::numeric(value),
    });
    let t = theory.make();
    theory.insert_const((d, t));
    t
}

#[inline]
fn mk_unary(theory: &mut Theory, op: Name, a: Term) -> Term {
    let t = theory.make();
    theory.insert_unary((op, a, t));
    t
}

#[inline]
fn mk_binary(theory: &mut Theory, op: Name, a: Term, b: Term) -> Term {
    let t = theory.make();
    theory.insert_binary((op, a, b, t));
    t
}

#[inline]
fn mk_choose(theory: &mut Theory, c: Term, a: Term, b: Term) -> Term {
    let t = theory.make();
    theory.insert_choose((c, a, b, t));
    t
}

fn includes_center(chosen: &[Option<TermEnode>], j: Term, filter: Term) -> bool {
    let Some(TermEnode::Choose(cond, then_arm, else_arm)) = chosen[filter.0 as usize] else {
        return false;
    };
    if !matches!(
        chosen[else_arm.0 as usize],
        Some(TermEnode::Const(d)) if d == esat_engine::DATUM_NO
    ) {
        return false;
    }
    let Some(TermEnode::Binary(Name::GreaterEqual, at1, zero)) = chosen[cond.0 as usize] else {
        return false;
    };
    if !matches!(
        chosen[zero.0 as usize],
        Some(TermEnode::Const(d)) if d == esat_engine::DATUM_IZ
    ) {
        return false;
    }
    let Some(TermEnode::Binary(Name::Less, at2, count)) = chosen[then_arm.0 as usize] else {
        return false;
    };
    if at1 != at2
        || !matches!(
            chosen[count.0 as usize],
            Some(TermEnode::Context(Name::TargetCount))
        )
    {
        return false;
    }
    match chosen[at1.0 as usize] {
        Some(TermEnode::Binary(Name::Add, a, b)) => {
            (a == j
                && matches!(
                    chosen[b.0 as usize],
                    Some(TermEnode::Context(Name::PixelIndex))
                ))
                || (b == j
                    && matches!(
                        chosen[a.0 as usize],
                        Some(TermEnode::Context(Name::PixelIndex))
                    ))
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// 1. Neighborhood stencil recognition (`Tap`)
// ---------------------------------------------------------------------------

fn check_weight(
    theory: &Theory,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    read: Term,
    index: Term,
    y: Term,
    memo: &mut HashMap<Term, (bool, bool)>,
) -> (bool, bool) {
    if let Some(&res) = memo.get(&y) {
        return res;
    }
    if y == read {
        memo.insert(y, (true, true));
        return (true, true);
    }
    let my = meta[y.0 as usize];
    let mj = meta[index.0 as usize];
    let base_allowed = my.is_invariant_in(mj) && !my.has_varying();

    let Some(node) = chosen[y.0 as usize] else {
        memo.insert(y, (base_allowed, false));
        return (base_allowed, false);
    };

    let mut all_children_allowed = true;
    let mut uses_sample = false;
    let mut children = Vec::new();
    for_each_enode_child(theory, node, |c| children.push(c));
    for c in children {
        let (ca, cu) = check_weight(theory, chosen, meta, read, index, c, memo);
        all_children_allowed &= ca;
        uses_sample |= cu;
    }

    let op_allowed = matches!(
        node,
        TermEnode::Unary(..)
            | TermEnode::Binary(..)
            | TermEnode::Ternary(..)
            | TermEnode::Quaternary(..)
            | TermEnode::Choose(..)
            | TermEnode::Switch(..)
    );
    let allowed = base_allowed || (op_allowed && all_children_allowed);
    memo.insert(y, (allowed, uses_sample));
    (allowed, uses_sample)
}

fn substitute_in_theory(
    theory: &mut Theory,
    chosen: &[Option<TermEnode>],
    id: Term,
    target: Term,
    replacement: Term,
    memo: &mut HashMap<Term, Term>,
) -> Term {
    if id == target {
        return replacement;
    }
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let Some(node) = chosen[id.0 as usize] else {
        return id;
    };
    let out = match node {
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => id,
        TermEnode::Unary(k, a) => {
            let na = substitute_in_theory(theory, chosen, a, target, replacement, memo);
            if na == a { id } else { mk_unary(theory, k, na) }
        }
        TermEnode::Binary(k, a, b) => {
            let na = substitute_in_theory(theory, chosen, a, target, replacement, memo);
            let nb = substitute_in_theory(theory, chosen, b, target, replacement, memo);
            if na == a && nb == b {
                id
            } else {
                mk_binary(theory, k, na, nb)
            }
        }
        TermEnode::Ternary(k, a, b, c) => {
            let na = substitute_in_theory(theory, chosen, a, target, replacement, memo);
            let nb = substitute_in_theory(theory, chosen, b, target, replacement, memo);
            let nc = substitute_in_theory(theory, chosen, c, target, replacement, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                let t = theory.make();
                theory.insert_ternary((k, na, nb, nc, t));
                t
            }
        }
        TermEnode::Quaternary(k, a, b, c, d) => {
            let na = substitute_in_theory(theory, chosen, a, target, replacement, memo);
            let nb = substitute_in_theory(theory, chosen, b, target, replacement, memo);
            let nc = substitute_in_theory(theory, chosen, c, target, replacement, memo);
            let nd = substitute_in_theory(theory, chosen, d, target, replacement, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                let t = theory.make();
                theory.insert_quaternary((k, na, nb, nc, nd, t));
                t
            }
        }
        TermEnode::Choose(c, a, b) => {
            let nc = substitute_in_theory(theory, chosen, c, target, replacement, memo);
            let na = substitute_in_theory(theory, chosen, a, target, replacement, memo);
            let nb = substitute_in_theory(theory, chosen, b, target, replacement, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                mk_choose(theory, nc, na, nb)
            }
        }
        TermEnode::Switch(i, xs) => {
            let elems: Vec<Term> = theory.get_term_vec(xs).to_vec();
            let ni = substitute_in_theory(theory, chosen, i, target, replacement, memo);
            let nxs: Vec<Term> = elems
                .iter()
                .map(|&x| substitute_in_theory(theory, chosen, x, target, replacement, memo))
                .collect();
            if ni == i && nxs == elems {
                id
            } else {
                let v = theory.intern_term_vec(nxs);
                let t = theory.make();
                theory.insert_switch((ni, v, t));
                t
            }
        }
        _ => id,
    };
    memo.insert(id, out);
    out
}

#[allow(clippy::too_many_arguments)]
fn try_emit_stencil(
    theory: &mut Theory,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    fold_t: Term,
    reducer: Name,
    index: Term,
    body: Term,
    filter: Term,
    default: Term,
) -> bool {
    if !matches!(reducer, Name::Sum | Name::Max) {
        return false;
    }
    let Some(TermEnode::Index(_, _, start, end, _, _)) = chosen[index.0 as usize] else {
        return false;
    };
    let mj = meta[index.0 as usize];
    if mj.min_stage >= 4
        || Band::cardinality(meta[start.0 as usize].bounds, meta[end.0 as usize].bounds).upper_int()
            > STRIP as u32
    {
        return false;
    }

    let none = theory.global_none();
    let is_read_at = |t: Term| {
        matches!(
            chosen[t.0 as usize],
            Some(TermEnode::Read(_, _, _, ridx) | TermEnode::ReadSig(_, _, ridx)) if ridx == index
        )
    };
    let (read, factor) = match chosen[body.0 as usize] {
        _ if is_read_at(body) => (body, none),
        Some(TermEnode::Binary(Name::Multiply, x, y))
            if is_read_at(x) && meta[y.0 as usize].ty == TY_FLOAT =>
        {
            (x, y)
        }
        _ => return false,
    };

    enum StencilSrc {
        Port(esat_engine::Env, i64, Name),
        Sig(esat_engine::Signal, Name),
    }
    let src = match chosen[read.0 as usize] {
        Some(TermEnode::Read(read_env, port, mode, _)) => StencilSrc::Port(read_env, port, mode),
        Some(TermEnode::ReadSig(sig, mode, _)) => StencilSrc::Sig(sig, mode),
        _ => return false,
    };
    let mode = match src {
        StencilSrc::Port(_, _, m) | StencilSrc::Sig(_, m) => m,
    };

    let half = (STRIP / 2) as f64;
    let jb = mj.bounds;
    let windowed = match mode {
        Name::Skip => includes_center(chosen, index, filter) || (filter == none && jb.zero_range()),
        Name::Extend | Name::Mirror => {
            filter == none
                && Band::scalar(-half, -half, false).entirely_le(jb)
                && jb.entirely_le(Band::scalar(half, half, false))
        }
        _ => false,
    };
    if !windowed {
        return false;
    }

    let mut memo = HashMap::new();
    let (allowed, uses_sample) = check_weight(theory, chosen, meta, read, index, factor, &mut memo);
    let mf = meta[factor.0 as usize];
    let (weight, shift, value) = if uses_sample && allowed {
        let nb_env = match src {
            StencilSrc::Port(read_env, _, _) => read_env,
            StencilSrc::Sig(_, _) => theory.make(),
        };
        let nb = theory.make();
        theory.insert_neighbor((nb_env, nb));
        let mut sub_memo = HashMap::new();
        let w = substitute_in_theory(theory, chosen, factor, read, nb, &mut sub_memo);
        (w, none, none)
    } else if !uses_sample && mf.contains_index(mj) && mf.min_stage < 4 {
        (none, factor, none)
    } else if !uses_sample && mf.is_invariant_in(mj) {
        (none, none, factor)
    } else {
        return false;
    };

    let tap = theory.make();
    match src {
        StencilSrc::Port(read_env, port, mode) => {
            theory.insert_tap((read_env, port, mode, index, weight, shift, value, tap));
        }
        StencilSrc::Sig(sig, mode) => {
            theory.insert_tap_sig((sig, mode, index, weight, shift, value, tap));
        }
    }
    let tap_fold = theory.make();
    theory.insert_fold((reducer, index, tap, none, default, tap_fold));
    theory.union(fold_t, tap_fold);
    true
}

// ---------------------------------------------------------------------------
// 2. Prefix-packed fold compaction (`PackedFold`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn try_emit_pack(
    theory: &mut Theory,
    interner: &SearchInterner,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    fold_t: Term,
    reducer: Name,
    index: Term,
    body: Term,
    filter: Term,
    default: Term,
) -> bool {
    let none = theory.global_none();
    if default != none
        || !matches!(reducer, Name::Sum | Name::Min | Name::Max)
        || meta[fold_t.0 as usize].has_any_free()
        || meta[index.0 as usize].has_ordered()
        || meta[body.0 as usize].has_ordered()
        || meta[filter.0 as usize].has_ordered()
    {
        return false;
    }

    let Some(TermEnode::Index(_, _, start, end, _, _)) = chosen[index.0 as usize] else {
        return false;
    };
    let lo_d = meta[start.0 as usize].const_datum;
    let hi_d = meta[end.0 as usize].const_datum;
    if lo_d == NO_DATUM || hi_d == NO_DATUM {
        return false;
    }
    let (Some(lo), Some(hi)) = (
        scalar::as_int(&interner.datum_ref(lo_d).value),
        scalar::as_int(&interner.datum_ref(hi_d).value),
    ) else {
        return false;
    };
    let n = i64::from(hi) - i64::from(lo);
    if !(2..STRIP as i64).contains(&n) {
        return false;
    }

    let no = theory.global_no();
    let Some(TermEnode::Choose(test, a, b)) = chosen[filter.0 as usize] else {
        return false;
    };
    let (rest, negated) = if b == no {
        (a, false)
    } else if a == no && b != no {
        (b, true)
    } else {
        return false;
    };

    let mtest = meta[test.0 as usize];
    let mrest = meta[rest.0 as usize];
    let mj = meta[index.0 as usize];
    if mrest.min_stage != 4 || !mtest.only_free_index(mj) || mtest.min_stage > 2 {
        return false;
    }

    let pf = theory.make();
    theory.insert_packed_fold((reducer, index, body, test, rest, negated, pf));
    theory.union(fold_t, pf);
    true
}

// ---------------------------------------------------------------------------
// 3. Strip-extent & vanishing-tail guards (`GuardedFold`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn try_emit_guards(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    fold_t: Term,
    reducer: Name,
    index: Term,
    body: Term,
    filter: Term,
    default: Term,
) -> bool {
    let none = theory.global_none();
    let yes = theory.global_yes();
    let no = theory.global_no();
    let zero = theory.global_zero();
    let black = theory.global_black();

    let mut best_rank = i64::MAX;
    let mut best_masks: Vec<Term> = Vec::new();
    let mut consider = |rank: i64, mask: Term| {
        if rank < best_rank {
            best_rank = rank;
            best_masks.clear();
            best_masks.push(mask);
        } else if rank == best_rank && !best_masks.contains(&mask) {
            best_masks.push(mask);
        }
    };

    let mut ep_memo: HashMap<Term, Option<(Term, Term)>> = HashMap::new();
    let initial_test = if filter == none {
        yes
    } else if meta[filter.0 as usize].min_stage < 4 {
        filter
    } else {
        let m = may_pass(theory, interner, chosen, meta, filter, &mut ep_memo);
        if m == yes {
            filter
        } else {
            let t = mk_choose(theory, m, filter, no);
            consider(4, t);
            t
        }
    };

    let zero_identity = reducer == Name::Sum
        || (reducer == Name::Max
            && meta[body.0 as usize].ty == TY_COLOR
            && (default == none || default == black));
    if zero_identity {
        let make_cut = |theory: &mut Theory,
                        base_test: Term,
                        valid: Term,
                        positive: Term,
                        axis: Term,
                        end: Term|
         -> Term {
            let eq_end = mk_binary(theory, Name::Equal, end, end);
            let pos_ok = mk_choose(theory, positive, eq_end, no);
            let ok = mk_choose(theory, valid, pos_ok, no);
            let le = mk_binary(theory, Name::LessEqual, axis, end);
            let inside = mk_choose(theory, ok, le, yes);
            mk_choose(theory, base_test, inside, no)
        };

        // Scaled zero-weight skip.
        if let Some(TermEnode::Binary(Name::Multiply, a, b)) = chosen[body.0 as usize]
            && meta[a.0 as usize].ty == TY_COLOR
            && meta[b.0 as usize].ty == TY_FLOAT
            && meta[b.0 as usize].has_any_free()
            && is_saturating(chosen, b, 5)
            && is_hot(theory, chosen, meta, a)
            && let Some(check) = safe_when(theory, interner, chosen, meta, a)
        {
            let ne_zero = mk_binary(theory, Name::NotEqual, b, zero);
            let keep_inner = mk_choose(theory, check, ne_zero, yes);
            let keep = mk_choose(theory, initial_test, keep_inner, no);
            consider(2, keep);

            let b_tails = find_tails(theory, interner, chosen, meta, b);
            if !b_tails.is_empty()
                && let Some(valid_body) = safe_when(theory, interner, chosen, meta, body)
            {
                for (axis, positive, end) in b_tails {
                    let mask = make_cut(theory, initial_test, valid_body, positive, axis, end);
                    consider(0, mask);
                }
            }

            let a_tails = find_tails(theory, interner, chosen, meta, a);
            if !a_tails.is_empty() {
                let b_fin = mk_binary(theory, Name::Equal, b, b);
                for (axis, positive, end) in a_tails {
                    let pos = mk_choose(theory, b_fin, positive, no);
                    let mask = make_cut(theory, keep, check, pos, axis, end);
                    consider(1, mask);
                }
            }
        }

        // Direct body tail.
        let body_tails = find_tails(theory, interner, chosen, meta, body);
        if !body_tails.is_empty()
            && let Some(valid) = safe_when(theory, interner, chosen, meta, body)
        {
            for (axis, positive, end) in body_tails {
                let mask = make_cut(theory, initial_test, valid, positive, axis, end);
                consider(3, mask);
            }
        }
    }

    if best_masks.is_empty() {
        return false;
    }

    for mask in best_masks {
        let gf = theory.make();
        theory.insert_guarded_fold((reducer, index, body, mask, default, best_rank, gf));
        theory.union(fold_t, gf);
    }
    true
}

fn may_pass(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    t: Term,
    ep_memo: &mut HashMap<Term, Option<(Term, Term)>>,
) -> Term {
    if meta[t.0 as usize].min_stage < 4 {
        return t;
    }
    let yes = theory.global_yes();
    let no = theory.global_no();
    match chosen[t.0 as usize] {
        Some(TermEnode::Choose(c, a, b)) => {
            if b == no {
                let x = may_pass(theory, interner, chosen, meta, c, ep_memo);
                let y = may_pass(theory, interner, chosen, meta, a, ep_memo);
                if x == yes {
                    y
                } else if y == yes {
                    x
                } else {
                    mk_choose(theory, x, y, no)
                }
            } else if a == yes && b != no {
                let x = may_pass(theory, interner, chosen, meta, c, ep_memo);
                let y = may_pass(theory, interner, chosen, meta, b, ep_memo);
                if x == yes || y == yes {
                    yes
                } else {
                    mk_choose(theory, x, yes, y)
                }
            } else {
                yes
            }
        }
        Some(TermEnode::Binary(
            k @ (Name::Less | Name::LessEqual | Name::Greater | Name::GreaterEqual),
            a,
            b,
        )) => {
            let Some((l, h)) = endpoints(theory, interner, chosen, meta, a, ep_memo) else {
                return yes;
            };
            let Some((x, y)) = endpoints(theory, interner, chosen, meta, b, ep_memo) else {
                return yes;
            };
            let disjoint = match k {
                Name::Less => mk_binary(theory, Name::GreaterEqual, l, y),
                Name::LessEqual => mk_binary(theory, Name::Greater, l, y),
                Name::Greater => mk_binary(theory, Name::LessEqual, h, x),
                Name::GreaterEqual => mk_binary(theory, Name::Less, h, x),
                _ => unreachable!(),
            };
            mk_unary(theory, Name::Not, disjoint)
        }
        _ => yes,
    }
}

fn endpoints(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    t: Term,
    memo: &mut HashMap<Term, Option<(Term, Term)>>,
) -> Option<(Term, Term)> {
    if let Some(&cached) = memo.get(&t) {
        return cached;
    }
    let mt = meta[t.0 as usize];
    let res = if mt.min_stage < 4 {
        matches!(mt.ty, TY_INT | TY_FLOAT).then_some((t, t))
    } else {
        let zero = theory.global_zero();
        let one = theory.global_one();
        let neg_one = theory.global_neg_one();
        let is_float = mt.ty == TY_FLOAT;
        match chosen[t.0 as usize] {
            Some(TermEnode::Context(
                Name::PixelIndex
                | Name::PixelX
                | Name::PixelY
                | Name::PixelZ
                | Name::PixelMember
                | Name::PixelStrand
                | Name::PixelAlong,
            )) => {
                let lo = mk_unary(theory, Name::GroupMin, t);
                let hi = mk_unary(theory, Name::GroupMax, t);
                Some((lo, hi))
            }
            Some(TermEnode::Unary(
                k @ (Name::IntToFloat | Name::Floor | Name::Ceil | Name::Round | Name::Sqrt),
                a,
            )) => endpoints(theory, interner, chosen, meta, a, memo)
                .map(|(l, h)| (mk_unary(theory, k, l), mk_unary(theory, k, h))),
            Some(TermEnode::Unary(Name::Negate, a)) if is_float => {
                endpoints(theory, interner, chosen, meta, a, memo).map(|(l, h)| {
                    (
                        mk_unary(theory, Name::Negate, h),
                        mk_unary(theory, Name::Negate, l),
                    )
                })
            }
            Some(TermEnode::Unary(Name::Abs, a)) if is_float => {
                endpoints(theory, interner, chosen, meta, a, memo).map(|(l, h)| {
                    let neg_h = mk_unary(theory, Name::Negate, h);
                    let neg_l = mk_unary(theory, Name::Negate, l);
                    let m1 = mk_binary(theory, Name::Max, l, neg_h);
                    let lo = mk_binary(theory, Name::Max, m1, zero);
                    let hi = mk_binary(theory, Name::Max, neg_l, h);
                    (lo, hi)
                })
            }
            Some(TermEnode::Unary(Name::Sin | Name::Cos, _)) => Some((neg_one, one)),
            Some(TermEnode::Binary(Name::Atan2, _, _)) => {
                let pi = mk_const(theory, interner, Value::Float(std::f32::consts::PI));
                let neg_pi = mk_unary(theory, Name::Negate, pi);
                Some((neg_pi, pi))
            }
            Some(TermEnode::Binary(Name::Add, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                Some((
                    mk_binary(theory, Name::Add, l, x),
                    mk_binary(theory, Name::Add, h, y),
                ))
            }
            Some(TermEnode::Binary(Name::Subtract, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                Some((
                    mk_binary(theory, Name::Subtract, l, y),
                    mk_binary(theory, Name::Subtract, h, x),
                ))
            }
            Some(TermEnode::Binary(Name::Min, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                Some((
                    mk_binary(theory, Name::Min, l, x),
                    mk_binary(theory, Name::Min, h, y),
                ))
            }
            Some(TermEnode::Binary(Name::Max, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                Some((
                    mk_binary(theory, Name::Max, l, x),
                    mk_binary(theory, Name::Max, h, y),
                ))
            }
            Some(TermEnode::Binary(Name::Multiply, a, b)) if is_float && a == b => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let x = mk_binary(theory, Name::Multiply, l, l);
                let y = mk_binary(theory, Name::Multiply, h, h);
                let gt0 = mk_binary(theory, Name::Greater, l, zero);
                let lt0 = mk_binary(theory, Name::Less, h, zero);
                let inner = mk_choose(theory, lt0, y, zero);
                let lo = mk_choose(theory, gt0, x, inner);
                let hi = mk_binary(theory, Name::Max, x, y);
                Some((lo, hi))
            }
            Some(TermEnode::Binary(Name::Multiply, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                let c0 = mk_binary(theory, Name::Multiply, l, x);
                let c1 = mk_binary(theory, Name::Multiply, l, y);
                let c2 = mk_binary(theory, Name::Multiply, h, x);
                let c3 = mk_binary(theory, Name::Multiply, h, y);
                let mn1 = mk_binary(theory, Name::Min, c0, c1);
                let mn2 = mk_binary(theory, Name::Min, mn1, c2);
                let lo = mk_binary(theory, Name::Min, mn2, c3);
                let mx1 = mk_binary(theory, Name::Max, c0, c1);
                let mx2 = mk_binary(theory, Name::Max, mx1, c2);
                let hi = mk_binary(theory, Name::Max, mx2, c3);
                Some((lo, hi))
            }
            Some(TermEnode::Binary(Name::Divide, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                if x != y {
                    return None;
                }
                let u = mk_binary(theory, Name::Divide, l, x);
                let v = mk_binary(theory, Name::Divide, h, x);
                Some((
                    mk_binary(theory, Name::Min, u, v),
                    mk_binary(theory, Name::Max, u, v),
                ))
            }
            Some(TermEnode::Binary(Name::Remainder, a, b))
                if is_float && meta[b.0 as usize].min_stage < 4 =>
            {
                let (l, _) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let y = mk_unary(theory, Name::Abs, b);
                let ge0 = mk_binary(theory, Name::GreaterEqual, l, zero);
                let neg_y = mk_unary(theory, Name::Negate, y);
                let lo = mk_choose(theory, ge0, zero, neg_y);
                Some((lo, y))
            }
            Some(TermEnode::Ternary(Name::Clamp, a, b, c)) => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                let (u, v) = endpoints(theory, interner, chosen, meta, c, memo)?;
                let m1 = mk_binary(theory, Name::Max, l, x);
                let lo = mk_binary(theory, Name::Min, m1, u);
                let m2 = mk_binary(theory, Name::Max, h, y);
                let hi = mk_binary(theory, Name::Min, m2, v);
                Some((lo, hi))
            }
            Some(TermEnode::Choose(c, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                if meta[c.0 as usize].min_stage == 4 {
                    Some((
                        mk_binary(theory, Name::Min, l, x),
                        mk_binary(theory, Name::Max, h, y),
                    ))
                } else {
                    Some((mk_choose(theory, c, l, x), mk_choose(theory, c, h, y)))
                }
            }
            _ => None,
        }
    };
    memo.insert(t, res);
    res
}

fn find_tails(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    t: Term,
) -> Vec<(Term, Term, Term)> {
    let mut out = Vec::new();
    let zero = theory.global_zero();
    let one = theory.global_one();
    let yes = theory.global_yes();
    let no = theory.global_no();

    let push_tail = |theory: &mut Theory,
                     out: &mut Vec<(Term, Term, Term)>,
                     axis: Term,
                     pos: Term,
                     end: Term| {
        if let Some(TermEnode::Unary(Name::Sqrt, u)) = chosen[axis.0 as usize]
            && meta[u.0 as usize].min_stage == 4
            && meta[u.0 as usize].bounds.nonnegative()
        {
            let nonneg = mk_binary(theory, Name::GreaterEqual, end, zero);
            let ok = mk_choose(theory, pos, nonneg, no);
            let end2 = mk_binary(theory, Name::Multiply, end, end);
            out.push((u, ok, end2));
        } else {
            out.push((axis, pos, end));
        }
    };

    if meta[t.0 as usize].min_stage == 4 {
        let ramp_arg = match chosen[t.0 as usize] {
            Some(TermEnode::Binary(Name::Max, a, b)) if b == zero => Some(a),
            Some(TermEnode::Binary(Name::Max, a, b)) if a == zero => Some(b),
            Some(TermEnode::Ternary(Name::Clamp, a, lo, hi))
                if lo == zero && meta[hi.0 as usize].bounds.nonnegative() =>
            {
                Some(a)
            }
            Some(TermEnode::Unary(Name::Smoothstep, a)) => Some(a),
            _ => None,
        };
        if let Some(arg) = ramp_arg {
            match chosen[arg.0 as usize] {
                Some(TermEnode::Binary(Name::Subtract, lhs, rhs)) => {
                    if lhs == one
                        && let Some(TermEnode::Binary(Name::Divide, axis, w)) =
                            chosen[rhs.0 as usize]
                        && meta[axis.0 as usize].min_stage == 4
                        && meta[w.0 as usize].min_stage < 4
                    {
                        let pos = mk_binary(theory, Name::Greater, w, zero);
                        push_tail(theory, &mut out, axis, pos, w);
                    } else if meta[lhs.0 as usize].ty == TY_FLOAT
                        && meta[lhs.0 as usize].min_stage < 4
                        && meta[rhs.0 as usize].min_stage == 4
                    {
                        if let Some(TermEnode::Binary(Name::Multiply, x, y)) =
                            chosen[rhs.0 as usize]
                        {
                            let pair = if meta[x.0 as usize].min_stage == 4
                                && meta[y.0 as usize].min_stage < 4
                            {
                                Some((x, y))
                            } else if meta[y.0 as usize].min_stage == 4
                                && meta[x.0 as usize].min_stage < 4
                            {
                                Some((y, x))
                            } else {
                                None
                            };
                            if let Some((axis, k)) = pair {
                                let k_pos = mk_binary(theory, Name::Greater, k, zero);
                                let l_pos = mk_binary(theory, Name::Greater, lhs, zero);
                                let pos = mk_choose(theory, k_pos, l_pos, no);
                                let end = mk_binary(theory, Name::Divide, lhs, k);
                                push_tail(theory, &mut out, axis, pos, end);
                            }
                        } else {
                            let pos = mk_binary(theory, Name::Greater, lhs, zero);
                            push_tail(theory, &mut out, rhs, pos, lhs);
                        }
                    }
                }
                Some(TermEnode::Binary(Name::Add, a, b)) => {
                    let pair = if meta[a.0 as usize].min_stage == 4
                        && meta[b.0 as usize].min_stage < 4
                    {
                        Some((a, b))
                    } else if meta[b.0 as usize].min_stage == 4 && meta[a.0 as usize].min_stage < 4
                    {
                        Some((b, a))
                    } else {
                        None
                    };
                    if let Some((prod, c)) = pair
                        && let Some(TermEnode::Binary(Name::Multiply, x, y)) =
                            chosen[prod.0 as usize]
                    {
                        let scaled = if meta[x.0 as usize].min_stage == 4
                            && meta[y.0 as usize].min_stage < 4
                        {
                            Some((x, y))
                        } else if meta[y.0 as usize].min_stage == 4
                            && meta[x.0 as usize].min_stage < 4
                        {
                            Some((y, x))
                        } else {
                            None
                        };
                        if let Some((axis, neg_k)) = scaled {
                            let neg = mk_binary(theory, Name::Less, neg_k, zero);
                            let c_pos = mk_binary(theory, Name::Greater, c, zero);
                            let pos = mk_choose(theory, neg, c_pos, no);
                            let neg_c = mk_unary(theory, Name::Negate, c);
                            let end = mk_binary(theory, Name::Divide, neg_c, neg_k);
                            push_tail(theory, &mut out, axis, pos, end);
                        }
                    }
                }
                Some(TermEnode::Binary(Name::Multiply, a, b)) => {
                    let pair = if meta[a.0 as usize].min_stage == 4
                        && meta[b.0 as usize].min_stage < 4
                    {
                        Some((a, b))
                    } else if meta[b.0 as usize].min_stage == 4 && meta[a.0 as usize].min_stage < 4
                    {
                        Some((b, a))
                    } else {
                        None
                    };
                    if let Some((diff, k)) = pair
                        && let Some(TermEnode::Binary(Name::Subtract, lhs, rhs)) =
                            chosen[diff.0 as usize]
                    {
                        if meta[lhs.0 as usize].min_stage == 4 && meta[rhs.0 as usize].min_stage < 4
                        {
                            let neg = mk_binary(theory, Name::Less, k, zero);
                            push_tail(theory, &mut out, lhs, neg, rhs);
                        } else if meta[lhs.0 as usize].min_stage < 4
                            && meta[rhs.0 as usize].min_stage == 4
                        {
                            let pos = mk_binary(theory, Name::Greater, k, zero);
                            push_tail(theory, &mut out, rhs, pos, lhs);
                        }
                    }
                }
                Some(TermEnode::Binary(Name::Divide, num, w))
                    if meta[num.0 as usize].min_stage == 4 && meta[w.0 as usize].min_stage < 4 =>
                {
                    if let Some(TermEnode::Binary(Name::Subtract, lhs, rhs)) =
                        chosen[num.0 as usize]
                    {
                        if meta[lhs.0 as usize].min_stage == 4 && meta[rhs.0 as usize].min_stage < 4
                        {
                            let neg = mk_binary(theory, Name::Less, w, zero);
                            push_tail(theory, &mut out, lhs, neg, rhs);
                        } else if meta[lhs.0 as usize].min_stage < 4
                            && meta[rhs.0 as usize].min_stage == 4
                        {
                            let pos = mk_binary(theory, Name::Greater, w, zero);
                            push_tail(theory, &mut out, rhs, pos, lhs);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(TermEnode::Unary(Name::Exp, inner)) = chosen[t.0 as usize] {
            match chosen[inner.0 as usize] {
                Some(TermEnode::Binary(Name::Divide, num, w))
                    if matches!(
                        chosen[num.0 as usize],
                        Some(TermEnode::Unary(Name::Negate, _))
                    ) && meta[w.0 as usize].min_stage < 4 =>
                {
                    let Some(TermEnode::Unary(Name::Negate, axis)) = chosen[num.0 as usize] else {
                        unreachable!()
                    };
                    let cutoff = mk_const(theory, interner, Value::Float(1.0 - EXP_ZERO));
                    let pos = mk_binary(theory, Name::Greater, w, zero);
                    let end = mk_binary(theory, Name::Multiply, w, cutoff);
                    push_tail(theory, &mut out, axis, pos, end);
                }
                Some(TermEnode::Unary(Name::Negate, prod)) => {
                    if let Some(TermEnode::Binary(Name::Multiply, x, y)) = chosen[prod.0 as usize] {
                        let scaled = if meta[x.0 as usize].min_stage == 4
                            && meta[y.0 as usize].min_stage < 4
                        {
                            Some((x, y))
                        } else if meta[y.0 as usize].min_stage == 4
                            && meta[x.0 as usize].min_stage < 4
                        {
                            Some((y, x))
                        } else {
                            None
                        };
                        if let Some((axis, k)) = scaled {
                            let cutoff = mk_const(theory, interner, Value::Float(1.0 - EXP_ZERO));
                            let pos = mk_binary(theory, Name::Greater, k, zero);
                            let end = mk_binary(theory, Name::Divide, cutoff, k);
                            push_tail(theory, &mut out, axis, pos, end);
                        }
                    } else if meta[prod.0 as usize].min_stage == 4 {
                        let cutoff = mk_const(theory, interner, Value::Float(1.0 - EXP_ZERO));
                        push_tail(theory, &mut out, prod, yes, cutoff);
                    }
                }
                Some(TermEnode::Binary(Name::Multiply, x, y)) => {
                    let scaled = if meta[x.0 as usize].min_stage == 4
                        && meta[y.0 as usize].min_stage < 4
                    {
                        Some((x, y))
                    } else if meta[y.0 as usize].min_stage == 4 && meta[x.0 as usize].min_stage < 4
                    {
                        Some((y, x))
                    } else {
                        None
                    };
                    if let Some((axis, neg_k)) = scaled {
                        if let Some(TermEnode::Unary(Name::Negate, raw)) = chosen[axis.0 as usize] {
                            let cutoff = mk_const(theory, interner, Value::Float(1.0 - EXP_ZERO));
                            let pos = mk_binary(theory, Name::Greater, neg_k, zero);
                            let end = mk_binary(theory, Name::Divide, cutoff, neg_k);
                            push_tail(theory, &mut out, raw, pos, end);
                        } else {
                            let pos = mk_binary(theory, Name::Less, neg_k, zero);
                            let neg_cutoff =
                                mk_const(theory, interner, Value::Float(EXP_ZERO - 1.0));
                            let end = mk_binary(theory, Name::Divide, neg_cutoff, neg_k);
                            push_tail(theory, &mut out, axis, pos, end);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    match chosen[t.0 as usize] {
        Some(TermEnode::Binary(Name::Multiply, a, b)) if meta[t.0 as usize].min_stage == 4 => {
            out.extend(find_tails(theory, interner, chosen, meta, a));
            out.extend(find_tails(theory, interner, chosen, meta, b));
        }
        Some(TermEnode::Binary(Name::Add | Name::Subtract, a, b))
            if meta[t.0 as usize].min_stage == 4 =>
        {
            let ta = find_tails(theory, interner, chosen, meta, a);
            let tb = find_tails(theory, interner, chosen, meta, b);
            for (ax1, v, x) in &ta {
                for (ax2, w, y) in &tb {
                    if ax1 == ax2 {
                        let pos = mk_choose(theory, *v, *w, no);
                        let end = mk_binary(theory, Name::Max, *x, *y);
                        out.push((*ax1, pos, end));
                    }
                }
            }
        }
        _ => {}
    }

    out
}

fn is_saturating(chosen: &[Option<TermEnode>], t: Term, depth: u8) -> bool {
    match chosen[t.0 as usize] {
        Some(TermEnode::Unary(Name::Smoothstep | Name::Exp, _)) => true,
        Some(TermEnode::Binary(Name::Subtract, a, b))
            if matches!(
                chosen[a.0 as usize],
                Some(TermEnode::Const(d)) if d == esat_engine::DATUM_ONE
            ) && matches!(
                chosen[b.0 as usize],
                Some(TermEnode::Unary(Name::Smoothstep, _))
            ) =>
        {
            true
        }
        Some(TermEnode::Ternary(Name::Clamp, _, lo, _))
            if matches!(
                chosen[lo.0 as usize],
                Some(TermEnode::Const(d)) if d == esat_engine::DATUM_ZERO
            ) =>
        {
            true
        }
        Some(TermEnode::Binary(Name::Multiply, a, b)) if depth > 1 => {
            is_saturating(chosen, a, depth - 1) || is_saturating(chosen, b, depth - 1)
        }
        _ => false,
    }
}

fn is_barrier_enode(node: TermEnode) -> bool {
    matches!(
        node,
        TermEnode::Fold(..)
            | TermEnode::GuardedFold(..)
            | TermEnode::PackedFold(..)
            | TermEnode::Read(..)
            | TermEnode::Scan(..)
            | TermEnode::Tap(..)
            | TermEnode::ReadSig(..)
            | TermEnode::ScanSig(..)
            | TermEnode::TapSig(..)
    )
}

fn is_costly_enode(node: TermEnode) -> bool {
    matches!(
        node,
        TermEnode::Unary(Name::Exp | Name::Log | Name::Tan, _)
            | TermEnode::Binary(
                Name::Atan2 | Name::Power | Name::GradientSample | Name::CurveIntegral,
                _,
                _
            )
            | TermEnode::Ternary(
                Name::Hsv | Name::CurveFirstCrossing | Name::CurveLastCrossing | Name::TrackAt,
                _,
                _,
                _
            )
            | TermEnode::Quaternary(Name::GlyphCoverage | Name::ImageColor, _, _, _, _)
    )
}

fn is_hot(theory: &Theory, chosen: &[Option<TermEnode>], meta: &[TermMeta], root: Term) -> bool {
    let mut visited: HashSet<Term> = HashSet::new();
    let mut stack = vec![root];
    while let Some(x) = stack.pop() {
        let mx = meta[x.0 as usize];
        if visited.contains(&x) || mx.min_stage < 4 || !mx.has_any_free() {
            continue;
        }
        let Some(node) = chosen[x.0 as usize] else {
            continue;
        };
        if is_barrier_enode(node) {
            continue;
        }
        if visited.len() >= 16 || is_costly_enode(node) {
            return true;
        }
        visited.insert(x);
        for_each_enode_child(theory, node, |c| stack.push(c));
    }
    false
}

fn bounds_under_theory(
    theory: &Theory,
    interner: &SearchInterner,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    root: Term,
    hypotheses: &HashMap<Term, Band>,
) -> Band {
    if hypotheses.is_empty() {
        return meta[root.0 as usize].bounds;
    }
    let mut memo: HashMap<Term, Band> = HashMap::new();
    under_rec(theory, interner, chosen, meta, root, hypotheses, &mut memo)
}

fn under_rec(
    theory: &Theory,
    interner: &SearchInterner,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    id: Term,
    hypotheses: &HashMap<Term, Band>,
    memo: &mut HashMap<Term, Band>,
) -> Band {
    if let Some(&b) = hypotheses.get(&id) {
        return b;
    }
    if let Some(&b) = memo.get(&id) {
        return b;
    }
    let Some(node) = chosen[id.0 as usize] else {
        return meta[id.0 as usize].bounds;
    };
    let mt = meta[id.0 as usize];
    let b = match node {
        TermEnode::Const(d) => Band::datum(&interner.datum_ref(d).value),
        TermEnode::Param(e, slot) => interner.param_bounds(e.0, slot),
        TermEnode::Context(k) => context_bounds_impl(k),
        TermEnode::Absent()
        | TermEnode::Integral(..)
        | TermEnode::Read(..)
        | TermEnode::Scan(..)
        | TermEnode::Tap(..)
        | TermEnode::ReadSig(..)
        | TermEnode::ScanSig(..)
        | TermEnode::TapSig(..)
        | TermEnode::Neighbor(_)
        | TermEnode::Quaternary(..) => Band::ANY,
        TermEnode::Unary(k, a) => {
            let x = under_rec(theory, interner, chosen, meta, a, hypotheses, memo);
            unary_range_impl(k, x, mt.ty)
        }
        TermEnode::Binary(k, a, b) => {
            let x = under_rec(theory, interner, chosen, meta, a, hypotheses, memo);
            let y = under_rec(theory, interner, chosen, meta, b, hypotheses, memo);
            let mut res = binary_range_impl(k, x, y, meta[a.0 as usize].ty, mt.ty);
            if k == Name::Subtract
                && matches!(chosen[b.0 as usize], Some(TermEnode::Unary(Name::Floor, inner)) if inner == a)
            {
                res = res.intersect(Band::scalar(0.0, 1.0, !x.is_finite()));
            }
            if k == Name::Multiply && a == b && meta[a.0 as usize].ty != TY_INT {
                let abs = x.abs();
                res = res.intersect(abs.times(abs));
            }
            res
        }
        TermEnode::Ternary(k, a, b, c) => {
            let x = under_rec(theory, interner, chosen, meta, a, hypotheses, memo);
            let y = under_rec(theory, interner, chosen, meta, b, hypotheses, memo);
            let z = under_rec(theory, interner, chosen, meta, c, hypotheses, memo);
            ternary_range_impl(k, x, y, z)
        }
        TermEnode::Choose(_, a, b) => {
            let x = under_rec(theory, interner, chosen, meta, a, hypotheses, memo);
            let y = under_rec(theory, interner, chosen, meta, b, hypotheses, memo);
            x.union(y)
        }
        TermEnode::Switch(_, xs) | TermEnode::Pick(_, xs) => {
            let elems = theory.get_term_vec(xs);
            let Some((&first, rest)) = elems.split_first() else {
                return Band::ANY;
            };
            let init = under_rec(theory, interner, chosen, meta, first, hypotheses, memo);
            rest.iter().fold(init, |acc, &x| {
                acc.union(under_rec(
                    theory, interner, chosen, meta, x, hypotheses, memo,
                ))
            })
        }
        TermEnode::Items(xs) => {
            let elems = theory.get_term_vec(xs);
            let Some((&first, rest)) = elems.split_first() else {
                return Band::array(0, Band::ANY);
            };
            let init = under_rec(theory, interner, chosen, meta, first, hypotheses, memo);
            let env = rest.iter().fold(init, |acc, &x| {
                acc.union(under_rec(
                    theory, interner, chosen, meta, x, hypotheses, memo,
                ))
            });
            Band::array(elems.len(), env)
        }
        TermEnode::Index(_, _, start, end, _, _) => {
            let lo = under_rec(theory, interner, chosen, meta, start, hypotheses, memo);
            let hi = under_rec(theory, interner, chosen, meta, end, hypotheses, memo);
            Band::half_open(lo, hi)
        }
        TermEnode::Fold(op, index, body, filter, _)
        | TermEnode::GuardedFold(op, index, body, filter, _, _) => {
            let Some(TermEnode::Index(_, _, start, end, _, _)) = chosen[index.0 as usize] else {
                return Band::ANY;
            };
            let lo = under_rec(theory, interner, chosen, meta, start, hypotheses, memo);
            let hi = under_rec(theory, interner, chosen, meta, end, hypotheses, memo);
            let count = Band::cardinality(lo, hi);
            let reducer = Reducer::from(op);
            let contribs = if meta[filter.0 as usize].ty == TY_VOID {
                count
            } else if reducer == Reducer::Sum
                && includes_center(chosen, index, filter)
                && Band::includes_origin(lo, hi)
            {
                count.zero_to().intersect(count.one_to())
            } else {
                count.zero_to()
            };
            let x = under_rec(theory, interner, chosen, meta, body, hypotheses, memo);
            let body_ty = meta[body.0 as usize].ty;
            match reducer {
                Reducer::Sum if body_ty == TY_INT && x.is_finite() => x.times(contribs).wrap(),
                Reducer::Min | Reducer::Max if body_ty == TY_FLOAT => {
                    if Band::scalar(1.0, 1.0, false).entirely_le(contribs) {
                        x
                    } else {
                        x.optional()
                    }
                }
                Reducer::Table => Band::list_range(count, x.union(Band::scalar(0.0, 0.0, false))),
                Reducer::RunningSum => {
                    let len = count.plus(Band::scalar(1.0, 1.0, false));
                    let entries = if body_ty == TY_INT && x.is_finite() {
                        x.times(count.zero_to()).wrap()
                    } else {
                        Band::ANY
                    };
                    Band::list_range(len, entries)
                }
                _ => Band::ANY,
            }
        }
        TermEnode::PackedFold(..) => Band::ANY,
    };
    memo.insert(id, b);
    b
}

fn safe_when(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    chosen: &[Option<TermEnode>],
    meta: &[TermMeta],
    r: Term,
) -> Option<Term> {
    let yes = theory.global_yes();
    let no = theory.global_no();
    if meta[r.0 as usize].bounds.is_finite() {
        return Some(yes);
    }

    // Collect hoistable float subexpressions whose parent depends on a loop index.
    let mut seen = HashSet::new();
    let mut stack = vec![r];
    let mut hoistable = BTreeSet::new();
    while let Some(t) = stack.pop() {
        if !seen.insert(t) {
            continue;
        }
        let Some(node) = chosen[t.0 as usize] else {
            continue;
        };
        let t_has_free = meta[t.0 as usize].has_any_free();
        for_each_enode_child(theory, node, |x| {
            let mx = meta[x.0 as usize];
            if mx.has_any_free() {
                stack.push(x);
            } else if t_has_free && mx.ty == TY_FLOAT {
                hoistable.insert(x);
            }
        });
    }

    let eps = 1.0f32 / 65536.0f32;
    let eps_band = Band::datum(&Value::Float(eps));
    let zero_band = Band::datum(&Value::Float(0.0));
    let mag_band = Band::scalar(-65536.0, 65536.0, false);
    let pos_band = Band::scalar(f64::from(eps), 65536.0, false);

    let mut checks: Vec<(Term, Band, bool)> = Vec::new();
    for x in hoistable {
        let b = meta[x.0 as usize].bounds;
        if !b.covers(-65536.0, 65536.0) {
            checks.push((x, mag_band, true));
        } else if b.covers(0.0, 65536.0)
            && !zero_band.entirely_less(b)
            && !b.entirely_less(eps_band)
        {
            checks.push((x, b.intersect(pos_band), false));
        }
    }

    if checks.is_empty() || checks.len() > 16 {
        return None;
    }

    let mut hyps: HashMap<Term, Band> = checks.iter().map(|&(x, b, _)| (x, b)).collect();
    if !bounds_under_theory(theory, interner, chosen, meta, r, &hyps).is_finite() {
        return None;
    }

    // Omit unnecessary hypotheses one at a time in reverse order.
    for &(x, b, _) in checks.iter().rev() {
        hyps.remove(&x);
        if !bounds_under_theory(theory, interner, chosen, meta, r, &hyps).is_finite() {
            hyps.insert(x, b);
        }
    }

    let limit = mk_const(theory, interner, Value::Float(65536.0));
    let small = mk_const(theory, interner, Value::Float(eps));
    let mut acc = yes;
    for (x, _, is_mag) in checks {
        if !hyps.contains_key(&x) {
            continue;
        }
        let guard = if is_mag {
            let abs_x = mk_unary(theory, Name::Abs, x);
            let lhs = if meta[x.0 as usize].min_stage < 4 {
                abs_x
            } else {
                mk_unary(theory, Name::GroupMax, abs_x)
            };
            mk_binary(theory, Name::LessEqual, lhs, limit)
        } else {
            let lhs = if meta[x.0 as usize].min_stage < 4 {
                x
            } else {
                mk_unary(theory, Name::GroupMin, x)
            };
            mk_binary(theory, Name::GreaterEqual, lhs, small)
        };
        acc = mk_choose(theory, acc, guard, no);
    }
    Some(acc)
}
