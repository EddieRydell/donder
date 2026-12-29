//! In-e-graph neighborhood stencil recognition, vanishing-tail support guards,
//! strip-extent guards, and prefix-packed fold compaction operating directly on
//! [`donder_esat::engine::Theory`] inside the equality-saturation loop.
use super::Name;
use donder_esat::{
    Band,
    engine::{
        self as esat_engine, NO_DATUM, SearchInterner, ShapeEnode, TY_COLOR, TY_FLOAT, TY_INT,
        TY_VOID, Term, TermEnode, TermListEnode, TermMeta, Theory, binary_range_impl,
        collect_term_list_shapes, context_bounds_impl, expand_term_list, lift_shape_enode,
        make_term_list, ternary_range_impl, unary_range_impl,
    },
    runtime::{Applied, EclassProvider, Relation, Slot, SlotMapId},
};
use donder_language::{
    ir::{Constant, Reducer},
    sampling::EXP_ZERO,
    scalar,
    values::Value,
    vm::STRIP,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

#[inline]
fn lifted_chosen(
    theory: &mut Theory,
    chosen: &[Option<ShapeEnode>],
    t: Applied<Term>,
) -> Option<TermEnode> {
    let sh = chosen.get(t.id.0 as usize).copied().flatten()?;
    Some(lift_shape_enode(&mut theory.uf.slots, t.map, sh))
}

fn for_each_lifted_child(
    theory: &mut Theory,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    node: TermEnode,
    mut f: impl FnMut(Applied<Term>),
) {
    match node {
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => {}
        TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) | TermEnode::ReadSig(_, _, a) => f(a),
        TermEnode::Binary(_, a, b)
        | TermEnode::Index(_, a, b, _, _)
        | TermEnode::Scan(_, _, _, a, b)
        | TermEnode::ScanSig(_, _, a, b) => {
            f(a);
            f(b);
        }
        TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
            f(a);
            f(b);
            f(c);
        }
        TermEnode::Quaternary(_, a, b, c, d)
        | TermEnode::Fold(_, _, a, b, c, d)
        | TermEnode::GuardedFold(_, _, a, b, c, d, _)
        | TermEnode::PackedFold(_, _, a, b, c, d, _) => {
            f(a);
            f(b);
            f(c);
            f(d);
        }
        TermEnode::Tap(_, _, _, _idx, w, sh, val) | TermEnode::TapSig(_, _, _idx, w, sh, val) => {
            f(w);
            f(sh);
            f(val);
        }
        TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
            f(x);
            for child in expand_term_list(list_shapes, &mut theory.uf.slots, xs) {
                f(child);
            }
        }
        TermEnode::Items(xs) => {
            for child in expand_term_list(list_shapes, &mut theory.uf.slots, xs) {
                f(child);
            }
        }
    }
}

fn subtree_shape_hash(
    theory: &mut Theory,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    root: Applied<Term>,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut visited: HashSet<Term> = HashSet::new();
    let mut stack = vec![root];
    while let Some(t) = stack.pop() {
        let ct = theory.uf.term_.find_root_imm(t.id);
        if !visited.insert(ct) {
            continue;
        }
        ct.hash(&mut hasher);
        if let Some(sh) = chosen.get(ct.0 as usize).copied().flatten() {
            sh.node.hash(&mut hasher);
            let lifted = lift_shape_enode(&mut theory.uf.slots, t.map, sh);
            for_each_lifted_child(theory, list_shapes, lifted, |c| {
                stack.push(c);
            });
        }
    }
    hasher.finish()
}

/// Run one incremental in-e-graph stencil, guard, and prefix-packing pass over
/// canonical `Fold` e-classes reachable from `active_roots`, reading chosen
/// representatives directly from incremental `theory.best_term(...)` without
/// running a Bellman-Ford pass.
///
/// Returns `true` iff any new `Tap`, `GuardedFold`, `PackedFold`, or union was
/// introduced into `theory`.
pub(super) fn run_cull_and_stencil_incremental(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    active_roots: &[Applied<Term>],
    seen_folds: &mut HashSet<(Term, u64)>,
    stenciled: &mut HashSet<Term>,
) -> bool {
    if theory.fold_.len() == 0 {
        return false;
    }

    let num_terms = theory.uf.term_.len();
    let mut chosen = vec![None; num_terms];
    for (i, slot) in chosen.iter_mut().enumerate() {
        if let Some((_, val, node)) = theory.best_term(Term(i as u32)) {
            *slot = Some(ShapeEnode {
                val_map: val.map,
                node,
            });
        }
    }
    let list_shapes = collect_term_list_shapes(theory);
    let mut meta = vec![TermMeta::default(); num_terms];
    for (t, m) in theory.term_meta_.iter_all() {
        let idx = theory.uf.term_.find_root_imm(t.id).0 as usize;
        if idx < num_terms {
            meta[idx] = m;
        }
    }

    let before_guarded = theory.guarded_fold_.len();
    let before_packed = theory.packed_fold_.len();
    let before_tap = theory.tap_.len() + theory.tap_sig_.len();
    let before_uprooted = theory.uf.term_.total_uprooted();

    let mut visited_roots: HashSet<Term> = HashSet::new();
    let mut attempted = false;

    for &raw_root in active_roots {
        let root = theory.find(raw_root);
        if !visited_roots.insert(root.id) {
            continue;
        }

        let folds = collect_reachable_folds(theory, &list_shapes, &chosen, root);
        for (fold_t, op, s, j, body, filter, default) in folds {
            if stenciled.contains(&fold_t.id)
                || matches!(
                    chosen[body.id.0 as usize].map(|sh| sh.node),
                    Some(TermEnode::Tap(..) | TermEnode::TapSig(..))
                )
            {
                stenciled.insert(fold_t.id);
                continue;
            }

            let sig = subtree_shape_hash(theory, &list_shapes, &chosen, fold_t);
            if !seen_folds.insert((fold_t.id, sig)) {
                continue;
            }

            if try_emit_stencil(
                theory,
                &list_shapes,
                &chosen,
                &meta,
                fold_t,
                op,
                s,
                j,
                body,
                filter,
                default,
            ) {
                stenciled.insert(fold_t.id);
                attempted = true;
                continue;
            }

            if try_emit_guards(
                theory,
                interner,
                &list_shapes,
                &chosen,
                &meta,
                fold_t,
                op,
                s,
                j,
                body,
                filter,
                default,
            ) {
                attempted = true;
            }

            if try_emit_pack(
                theory, interner, &chosen, &meta, fold_t, op, s, j, body, filter, default,
            ) {
                attempted = true;
            }
        }
    }

    if !attempted {
        return false;
    }

    let canon_changed = theory.canonicalize(interner);
    canon_changed
        || theory.guarded_fold_.len() > before_guarded
        || theory.packed_fold_.len() > before_packed
        || (theory.tap_.len() + theory.tap_sig_.len()) > before_tap
        || theory.uf.term_.total_uprooted() > before_uprooted
}

type ReachableFold = (
    Applied<Term>,
    Name,
    Slot,
    Applied<Term>,
    Applied<Term>,
    Applied<Term>,
    Applied<Term>,
);

fn collect_reachable_folds(
    theory: &mut Theory,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    root: Applied<Term>,
) -> Vec<ReachableFold> {
    let mut visited = vec![false; chosen.len()];
    let mut stack = vec![root];
    let mut folds = Vec::new();
    while let Some(t) = stack.pop() {
        let ti = t.id.0 as usize;
        if ti >= visited.len() || visited[ti] {
            continue;
        }
        visited[ti] = true;
        let Some(node) = lifted_chosen(theory, chosen, t) else {
            continue;
        };
        if let TermEnode::Fold(op, s, j, body, filter, default) = node {
            folds.push((t, op, s, j, body, filter, default));
        }
        for_each_lifted_child(theory, list_shapes, node, |c| {
            if (c.id.0 as usize) < visited.len() && !visited[c.id.0 as usize] {
                stack.push(c);
            }
        });
    }
    folds
}

#[inline]
fn mk_const(theory: &mut Theory, interner: &mut SearchInterner, value: Value) -> Applied<Term> {
    let d = interner.intern_datum(&Constant {
        ty: scalar::value_type(&value),
        value: scalar::numeric(value),
    });
    theory.make_const(d)
}

fn includes_center(
    theory: &mut Theory,
    chosen: &[Option<ShapeEnode>],
    j: Applied<Term>,
    filter: Applied<Term>,
) -> bool {
    let Some(TermEnode::Choose(cond, then_arm, else_arm)) = lifted_chosen(theory, chosen, filter)
    else {
        return false;
    };
    if !matches!(
        chosen[else_arm.id.0 as usize].map(|s| s.node),
        Some(TermEnode::Const(d)) if d == esat_engine::DATUM_NO
    ) {
        return false;
    }
    let Some(TermEnode::Binary(Name::GreaterEqual, at1, zero)) =
        lifted_chosen(theory, chosen, cond)
    else {
        return false;
    };
    if !matches!(
        chosen[zero.id.0 as usize].map(|s| s.node),
        Some(TermEnode::Const(d)) if d == esat_engine::DATUM_IZ
    ) {
        return false;
    }
    let Some(TermEnode::Binary(Name::Less, at2, count)) = lifted_chosen(theory, chosen, then_arm)
    else {
        return false;
    };
    if at1 != at2
        || !matches!(
            chosen[count.id.0 as usize].map(|s| s.node),
            Some(TermEnode::Context(Name::TargetCount))
        )
    {
        return false;
    }
    match lifted_chosen(theory, chosen, at1) {
        Some(TermEnode::Binary(Name::Add, a, b)) => {
            (a == j
                && matches!(
                    chosen[b.id.0 as usize].map(|s| s.node),
                    Some(TermEnode::Context(Name::PixelIndex))
                ))
                || (b == j
                    && matches!(
                        chosen[a.id.0 as usize].map(|s| s.node),
                        Some(TermEnode::Context(Name::PixelIndex))
                    ))
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// 1. Neighborhood stencil recognition (`Tap`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn check_weight(
    theory: &mut Theory,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    read: Applied<Term>,
    s: Slot,
    y: Applied<Term>,
    memo: &mut HashMap<Applied<Term>, (bool, bool)>,
) -> (bool, bool) {
    if let Some(&res) = memo.get(&y) {
        return res;
    }
    if y == read {
        memo.insert(y, (true, true));
        return (true, true);
    }
    let my = meta[y.id.0 as usize];
    let base_allowed = !theory.uf.slots.contains_value(y.map, s) && !my.has_varying();

    let Some(node) = lifted_chosen(theory, chosen, y) else {
        memo.insert(y, (base_allowed, false));
        return (base_allowed, false);
    };

    let mut all_children_allowed = true;
    let mut uses_sample = false;
    let mut children = Vec::new();
    for_each_lifted_child(theory, list_shapes, node, |c| children.push(c));
    for c in children {
        let (ca, cu) = check_weight(theory, list_shapes, chosen, meta, read, s, c, memo);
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

#[allow(clippy::too_many_arguments)]
fn substitute_in_theory(
    theory: &mut Theory,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    id: Applied<Term>,
    target: Applied<Term>,
    replacement: Applied<Term>,
    memo: &mut HashMap<Applied<Term>, Applied<Term>>,
) -> Applied<Term> {
    if id == target {
        return replacement;
    }
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let Some(node) = lifted_chosen(theory, chosen, id) else {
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
            let na =
                substitute_in_theory(theory, list_shapes, chosen, a, target, replacement, memo);
            if na == a {
                id
            } else {
                theory.make_unary(k, na)
            }
        }
        TermEnode::Binary(k, a, b) => {
            let na =
                substitute_in_theory(theory, list_shapes, chosen, a, target, replacement, memo);
            let nb =
                substitute_in_theory(theory, list_shapes, chosen, b, target, replacement, memo);
            if na == a && nb == b {
                id
            } else {
                theory.make_binary(k, na, nb)
            }
        }
        TermEnode::Ternary(k, a, b, c) => {
            let na =
                substitute_in_theory(theory, list_shapes, chosen, a, target, replacement, memo);
            let nb =
                substitute_in_theory(theory, list_shapes, chosen, b, target, replacement, memo);
            let nc =
                substitute_in_theory(theory, list_shapes, chosen, c, target, replacement, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                theory.make_ternary(k, na, nb, nc)
            }
        }
        TermEnode::Quaternary(k, a, b, c, d) => {
            let na =
                substitute_in_theory(theory, list_shapes, chosen, a, target, replacement, memo);
            let nb =
                substitute_in_theory(theory, list_shapes, chosen, b, target, replacement, memo);
            let nc =
                substitute_in_theory(theory, list_shapes, chosen, c, target, replacement, memo);
            let nd =
                substitute_in_theory(theory, list_shapes, chosen, d, target, replacement, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                theory.make_quaternary(k, na, nb, nc, nd)
            }
        }
        TermEnode::Choose(c, a, b) => {
            let nc =
                substitute_in_theory(theory, list_shapes, chosen, c, target, replacement, memo);
            let na =
                substitute_in_theory(theory, list_shapes, chosen, a, target, replacement, memo);
            let nb =
                substitute_in_theory(theory, list_shapes, chosen, b, target, replacement, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                theory.make_choose(nc, na, nb)
            }
        }
        TermEnode::Switch(i, xs) => {
            let elems = expand_term_list(list_shapes, &mut theory.uf.slots, xs);
            let ni =
                substitute_in_theory(theory, list_shapes, chosen, i, target, replacement, memo);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| {
                    substitute_in_theory(theory, list_shapes, chosen, x, target, replacement, memo)
                })
                .collect();
            if ni == i && nxs == elems {
                id
            } else {
                let v = make_term_list(theory, &nxs);
                theory.make_switch(ni, v)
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
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    fold_t: Applied<Term>,
    reducer: Name,
    s: Slot,
    index: Applied<Term>,
    body: Applied<Term>,
    filter: Applied<Term>,
    default: Applied<Term>,
) -> bool {
    if !matches!(reducer, Name::Sum | Name::Max) {
        return false;
    }
    let Some(TermEnode::Index(_, start, end, _, _)) = lifted_chosen(theory, chosen, index) else {
        return false;
    };
    let mj = meta[index.id.0 as usize];
    if mj.min_stage >= 4
        || Band::cardinality(
            meta[start.id.0 as usize].bounds,
            meta[end.id.0 as usize].bounds,
        )
        .upper_int()
            > STRIP as u32
    {
        return false;
    }

    let none = theory.global_none();
    let is_read_at = |theory: &mut Theory, t: Applied<Term>| {
        matches!(
            lifted_chosen(theory, chosen, t),
            Some(TermEnode::Read(_, _, _, ridx) | TermEnode::ReadSig(_, _, ridx)) if ridx == index
        )
    };
    let (read, factor) = if is_read_at(theory, body) {
        (body, none)
    } else if let Some(TermEnode::Binary(Name::Multiply, x, y)) =
        lifted_chosen(theory, chosen, body)
        && is_read_at(theory, x)
        && meta[y.id.0 as usize].ty == TY_FLOAT
    {
        (x, y)
    } else {
        return false;
    };

    enum StencilSrc {
        Port(esat_engine::Env, i64, Name),
        Sig(esat_engine::Signal, Name),
    }
    let src = match lifted_chosen(theory, chosen, read) {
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
        Name::Skip => {
            includes_center(theory, chosen, index, filter) || (filter == none && jb.zero_range())
        }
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
    let (allowed, uses_sample) = check_weight(
        theory,
        list_shapes,
        chosen,
        meta,
        read,
        s,
        factor,
        &mut memo,
    );
    let mf = meta[factor.id.0 as usize];
    let factor_uses_s = theory.uf.slots.contains_value(factor.map, s);
    let (weight, shift, value) = if uses_sample && allowed {
        let nb_env = match src {
            StencilSrc::Port(read_env, _, _) => read_env,
            StencilSrc::Sig(_, _) => theory.make(),
        };
        let nb = theory.make_neighbor(nb_env);
        let mut sub_memo = HashMap::new();
        let w = substitute_in_theory(theory, list_shapes, chosen, factor, read, nb, &mut sub_memo);
        (w, none, none)
    } else if !uses_sample && factor_uses_s && mf.min_stage < 4 {
        (none, factor, none)
    } else if !uses_sample && !factor_uses_s {
        (none, none, factor)
    } else {
        return false;
    };

    let tap = match src {
        StencilSrc::Port(read_env, port, mode) => {
            theory.make_tap(read_env, port, mode, index, weight, shift, value)
        }
        StencilSrc::Sig(sig, mode) => theory.make_tap_sig(sig, mode, index, weight, shift, value),
    };
    let tap_fold = theory.make_fold(reducer, s, index, tap, none, default);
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
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    fold_t: Applied<Term>,
    reducer: Name,
    s: Slot,
    index: Applied<Term>,
    body: Applied<Term>,
    filter: Applied<Term>,
    default: Applied<Term>,
) -> bool {
    let none = theory.global_none();
    if default != none
        || !matches!(reducer, Name::Sum | Name::Min | Name::Max)
        || fold_t.map != SlotMapId::EMPTY
        || meta[index.id.0 as usize].has_ordered()
        || meta[body.id.0 as usize].has_ordered()
        || meta[filter.id.0 as usize].has_ordered()
    {
        return false;
    }

    let Some(TermEnode::Index(_, start, end, _, _)) = lifted_chosen(theory, chosen, index) else {
        return false;
    };
    let lo_d = meta[start.id.0 as usize].const_datum;
    let hi_d = meta[end.id.0 as usize].const_datum;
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
    let Some(TermEnode::Choose(test, a, b)) = lifted_chosen(theory, chosen, filter) else {
        return false;
    };
    let (rest, negated) = if b == no {
        (a, false)
    } else if a == no && b != no {
        (b, true)
    } else {
        return false;
    };

    let mtest = meta[test.id.0 as usize];
    let mrest = meta[rest.id.0 as usize];
    let test_slots = theory.uf.slots.get(test.map);
    let only_s = test_slots.len() == 1 && test_slots[0].1 == s;
    if mrest.min_stage != 4 || !only_s || mtest.min_stage > 2 {
        return false;
    }

    let pf = theory.make_packed_fold(reducer, s, index, body, test, rest, negated);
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
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    fold_t: Applied<Term>,
    reducer: Name,
    s: Slot,
    index: Applied<Term>,
    body: Applied<Term>,
    filter: Applied<Term>,
    default: Applied<Term>,
) -> bool {
    let none = theory.global_none();
    let yes = theory.global_yes();
    let no = theory.global_no();
    let zero = theory.global_zero();
    let black = theory.global_black();

    let mut best_rank = i64::MAX;
    let mut best_masks: Vec<Applied<Term>> = Vec::new();
    let mut consider = |rank: i64, mask: Applied<Term>| {
        if rank < best_rank {
            best_rank = rank;
            best_masks.clear();
            best_masks.push(mask);
        } else if rank == best_rank && !best_masks.contains(&mask) {
            best_masks.push(mask);
        }
    };

    let mut ep_memo: EndpointMemo = HashMap::new();
    let initial_test = if filter == none {
        yes
    } else if meta[filter.id.0 as usize].min_stage < 4 {
        filter
    } else {
        let m = may_pass(theory, interner, chosen, meta, filter, &mut ep_memo);
        if m == yes {
            filter
        } else {
            let t = theory.make_choose(m, filter, no);
            consider(4, t);
            t
        }
    };

    let zero_identity = reducer == Name::Sum
        || (reducer == Name::Max
            && meta[body.id.0 as usize].ty == TY_COLOR
            && (default == none || default == black));
    if zero_identity {
        let make_cut = |theory: &mut Theory,
                        base_test: Applied<Term>,
                        valid: Applied<Term>,
                        positive: Applied<Term>,
                        axis: Applied<Term>,
                        end: Applied<Term>|
         -> Applied<Term> {
            let eq_end = theory.make_binary(Name::Equal, end, end);
            let pos_ok = theory.make_choose(positive, eq_end, no);
            let ok = theory.make_choose(valid, pos_ok, no);
            let le = theory.make_binary(Name::LessEqual, axis, end);
            let inside = theory.make_choose(ok, le, yes);
            theory.make_choose(base_test, inside, no)
        };

        // Scaled zero-weight skip.
        if let Some(TermEnode::Binary(Name::Multiply, a, b)) = lifted_chosen(theory, chosen, body)
            && meta[a.id.0 as usize].ty == TY_COLOR
            && meta[b.id.0 as usize].ty == TY_FLOAT
            && b.map != SlotMapId::EMPTY
            && is_saturating(chosen, b.id, 5)
            && is_hot(theory, list_shapes, chosen, meta, a)
            && let Some(check) = safe_when(theory, interner, list_shapes, chosen, meta, a)
        {
            let ne_zero = theory.make_binary(Name::NotEqual, b, zero);
            let keep_inner = theory.make_choose(check, ne_zero, yes);
            let keep = theory.make_choose(initial_test, keep_inner, no);
            consider(2, keep);

            let b_tails = find_tails(theory, interner, chosen, meta, b);
            if !b_tails.is_empty()
                && let Some(valid_body) =
                    safe_when(theory, interner, list_shapes, chosen, meta, body)
            {
                for (axis, positive, end) in b_tails {
                    let mask = make_cut(theory, initial_test, valid_body, positive, axis, end);
                    consider(0, mask);
                }
            }

            let a_tails = find_tails(theory, interner, chosen, meta, a);
            if !a_tails.is_empty() {
                let b_fin = theory.make_binary(Name::Equal, b, b);
                for (axis, positive, end) in a_tails {
                    let pos = theory.make_choose(b_fin, positive, no);
                    let mask = make_cut(theory, keep, check, pos, axis, end);
                    consider(1, mask);
                }
            }
        }

        // Direct body tail.
        let body_tails = find_tails(theory, interner, chosen, meta, body);
        if !body_tails.is_empty()
            && let Some(valid) = safe_when(theory, interner, list_shapes, chosen, meta, body)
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
        let gf = theory.make_guarded_fold(reducer, s, index, body, mask, default, best_rank);
        theory.union(fold_t, gf);
    }
    true
}

type EndpointMemo = HashMap<Applied<Term>, Option<(Applied<Term>, Applied<Term>)>>;

fn may_pass(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    t: Applied<Term>,
    ep_memo: &mut EndpointMemo,
) -> Applied<Term> {
    if meta[t.id.0 as usize].min_stage < 4 {
        return t;
    }
    let yes = theory.global_yes();
    let no = theory.global_no();
    match lifted_chosen(theory, chosen, t) {
        Some(TermEnode::Choose(c, a, b)) => {
            if b == no {
                let x = may_pass(theory, interner, chosen, meta, c, ep_memo);
                let y = may_pass(theory, interner, chosen, meta, a, ep_memo);
                if x == yes {
                    y
                } else if y == yes {
                    x
                } else {
                    theory.make_choose(x, y, no)
                }
            } else if a == yes && b != no {
                let x = may_pass(theory, interner, chosen, meta, c, ep_memo);
                let y = may_pass(theory, interner, chosen, meta, b, ep_memo);
                if x == yes || y == yes {
                    yes
                } else {
                    theory.make_choose(x, yes, y)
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
                Name::Less => theory.make_binary(Name::GreaterEqual, l, y),
                Name::LessEqual => theory.make_binary(Name::Greater, l, y),
                Name::Greater => theory.make_binary(Name::LessEqual, h, x),
                Name::GreaterEqual => theory.make_binary(Name::Less, h, x),
                _ => unreachable!(),
            };
            theory.make_unary(Name::Not, disjoint)
        }
        _ => yes,
    }
}

fn endpoints(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    t: Applied<Term>,
    memo: &mut EndpointMemo,
) -> Option<(Applied<Term>, Applied<Term>)> {
    if let Some(&cached) = memo.get(&t) {
        return cached;
    }
    let mt = meta[t.id.0 as usize];
    let res = if mt.min_stage < 4 {
        matches!(mt.ty, TY_INT | TY_FLOAT).then_some((t, t))
    } else {
        let zero = theory.global_zero();
        let one = theory.global_one();
        let neg_one = theory.global_neg_one();
        let is_float = mt.ty == TY_FLOAT;
        match lifted_chosen(theory, chosen, t) {
            Some(TermEnode::Context(
                Name::PixelIndex
                | Name::PixelX
                | Name::PixelY
                | Name::PixelZ
                | Name::PixelMember
                | Name::PixelStrand
                | Name::PixelAlong,
            )) => {
                let lo = theory.make_unary(Name::GroupMin, t);
                let hi = theory.make_unary(Name::GroupMax, t);
                Some((lo, hi))
            }
            Some(TermEnode::Unary(
                k @ (Name::IntToFloat | Name::Floor | Name::Ceil | Name::Round | Name::Sqrt),
                a,
            )) => endpoints(theory, interner, chosen, meta, a, memo)
                .map(|(l, h)| (theory.make_unary(k, l), theory.make_unary(k, h))),
            Some(TermEnode::Unary(Name::Negate, a)) if is_float => {
                endpoints(theory, interner, chosen, meta, a, memo).map(|(l, h)| {
                    (
                        theory.make_unary(Name::Negate, h),
                        theory.make_unary(Name::Negate, l),
                    )
                })
            }
            Some(TermEnode::Unary(Name::Abs, a)) if is_float => {
                endpoints(theory, interner, chosen, meta, a, memo).map(|(l, h)| {
                    let neg_h = theory.make_unary(Name::Negate, h);
                    let neg_l = theory.make_unary(Name::Negate, l);
                    let m1 = theory.make_binary(Name::Max, l, neg_h);
                    let lo = theory.make_binary(Name::Max, m1, zero);
                    let hi = theory.make_binary(Name::Max, neg_l, h);
                    (lo, hi)
                })
            }
            Some(TermEnode::Unary(Name::Sin | Name::Cos, _)) => Some((neg_one, one)),
            Some(TermEnode::Binary(Name::Atan2, _, _)) => {
                let pi = mk_const(theory, interner, Value::Float(std::f32::consts::PI));
                let neg_pi = theory.make_unary(Name::Negate, pi);
                Some((neg_pi, pi))
            }
            Some(TermEnode::Binary(Name::Add, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                Some((
                    theory.make_binary(Name::Add, l, x),
                    theory.make_binary(Name::Add, h, y),
                ))
            }
            Some(TermEnode::Binary(Name::Subtract, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                Some((
                    theory.make_binary(Name::Subtract, l, y),
                    theory.make_binary(Name::Subtract, h, x),
                ))
            }
            Some(TermEnode::Binary(Name::Min, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                Some((
                    theory.make_binary(Name::Min, l, x),
                    theory.make_binary(Name::Min, h, y),
                ))
            }
            Some(TermEnode::Binary(Name::Max, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                Some((
                    theory.make_binary(Name::Max, l, x),
                    theory.make_binary(Name::Max, h, y),
                ))
            }
            Some(TermEnode::Binary(Name::Multiply, a, b)) if is_float && a == b => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let x = theory.make_binary(Name::Multiply, l, l);
                let y = theory.make_binary(Name::Multiply, h, h);
                let gt0 = theory.make_binary(Name::Greater, l, zero);
                let lt0 = theory.make_binary(Name::Less, h, zero);
                let inner = theory.make_choose(lt0, y, zero);
                let lo = theory.make_choose(gt0, x, inner);
                let hi = theory.make_binary(Name::Max, x, y);
                Some((lo, hi))
            }
            Some(TermEnode::Binary(Name::Multiply, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                let c0 = theory.make_binary(Name::Multiply, l, x);
                let c1 = theory.make_binary(Name::Multiply, l, y);
                let c2 = theory.make_binary(Name::Multiply, h, x);
                let c3 = theory.make_binary(Name::Multiply, h, y);
                let mn1 = theory.make_binary(Name::Min, c0, c1);
                let mn2 = theory.make_binary(Name::Min, mn1, c2);
                let lo = theory.make_binary(Name::Min, mn2, c3);
                let mx1 = theory.make_binary(Name::Max, c0, c1);
                let mx2 = theory.make_binary(Name::Max, mx1, c2);
                let hi = theory.make_binary(Name::Max, mx2, c3);
                Some((lo, hi))
            }
            Some(TermEnode::Binary(Name::Divide, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                if x != y {
                    return None;
                }
                let u = theory.make_binary(Name::Divide, l, x);
                let v = theory.make_binary(Name::Divide, h, x);
                Some((
                    theory.make_binary(Name::Min, u, v),
                    theory.make_binary(Name::Max, u, v),
                ))
            }
            Some(TermEnode::Binary(Name::Remainder, a, b))
                if is_float && meta[b.id.0 as usize].min_stage < 4 =>
            {
                let (l, _) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let y = theory.make_unary(Name::Abs, b);
                let ge0 = theory.make_binary(Name::GreaterEqual, l, zero);
                let neg_y = theory.make_unary(Name::Negate, y);
                let lo = theory.make_choose(ge0, zero, neg_y);
                Some((lo, y))
            }
            Some(TermEnode::Ternary(Name::Clamp, a, b, c)) => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                let (u, v) = endpoints(theory, interner, chosen, meta, c, memo)?;
                let m1 = theory.make_binary(Name::Max, l, x);
                let lo = theory.make_binary(Name::Min, m1, u);
                let m2 = theory.make_binary(Name::Max, h, y);
                let hi = theory.make_binary(Name::Min, m2, v);
                Some((lo, hi))
            }
            Some(TermEnode::Choose(c, a, b)) if is_float => {
                let (l, h) = endpoints(theory, interner, chosen, meta, a, memo)?;
                let (x, y) = endpoints(theory, interner, chosen, meta, b, memo)?;
                if meta[c.id.0 as usize].min_stage == 4 {
                    Some((
                        theory.make_binary(Name::Min, l, x),
                        theory.make_binary(Name::Max, h, y),
                    ))
                } else {
                    Some((theory.make_choose(c, l, x), theory.make_choose(c, h, y)))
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
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    t: Applied<Term>,
) -> Vec<(Applied<Term>, Applied<Term>, Applied<Term>)> {
    let mut out = Vec::new();
    let zero = theory.global_zero();
    let one = theory.global_one();
    let yes = theory.global_yes();
    let no = theory.global_no();

    let push_tail = |theory: &mut Theory,
                     out: &mut Vec<(Applied<Term>, Applied<Term>, Applied<Term>)>,
                     axis: Applied<Term>,
                     pos: Applied<Term>,
                     end: Applied<Term>| {
        if let Some(TermEnode::Unary(Name::Sqrt, u)) = lifted_chosen(theory, chosen, axis)
            && meta[u.id.0 as usize].min_stage == 4
            && meta[u.id.0 as usize].bounds.nonnegative()
        {
            let nonneg = theory.make_binary(Name::GreaterEqual, end, zero);
            let ok = theory.make_choose(pos, nonneg, no);
            let end2 = theory.make_binary(Name::Multiply, end, end);
            out.push((u, ok, end2));
        } else {
            out.push((axis, pos, end));
        }
    };

    let t_node = lifted_chosen(theory, chosen, t);
    if meta[t.id.0 as usize].min_stage == 4 {
        let ramp_arg = match t_node {
            Some(TermEnode::Binary(Name::Max, a, b)) if b == zero => Some(a),
            Some(TermEnode::Binary(Name::Max, a, b)) if a == zero => Some(b),
            Some(TermEnode::Ternary(Name::Clamp, a, lo, hi))
                if lo == zero && meta[hi.id.0 as usize].bounds.nonnegative() =>
            {
                Some(a)
            }
            Some(TermEnode::Unary(Name::Smoothstep, a)) => Some(a),
            _ => None,
        };
        if let Some(arg) = ramp_arg {
            match lifted_chosen(theory, chosen, arg) {
                Some(TermEnode::Binary(Name::Subtract, lhs, rhs)) => {
                    if lhs == one
                        && let Some(TermEnode::Binary(Name::Divide, axis, w)) =
                            lifted_chosen(theory, chosen, rhs)
                        && meta[axis.id.0 as usize].min_stage == 4
                        && meta[w.id.0 as usize].min_stage < 4
                    {
                        let pos = theory.make_binary(Name::Greater, w, zero);
                        push_tail(theory, &mut out, axis, pos, w);
                    } else if meta[lhs.id.0 as usize].ty == TY_FLOAT
                        && meta[lhs.id.0 as usize].min_stage < 4
                        && meta[rhs.id.0 as usize].min_stage == 4
                    {
                        if let Some(TermEnode::Binary(Name::Multiply, x, y)) =
                            lifted_chosen(theory, chosen, rhs)
                        {
                            let pair = if meta[x.id.0 as usize].min_stage == 4
                                && meta[y.id.0 as usize].min_stage < 4
                            {
                                Some((x, y))
                            } else if meta[y.id.0 as usize].min_stage == 4
                                && meta[x.id.0 as usize].min_stage < 4
                            {
                                Some((y, x))
                            } else {
                                None
                            };
                            if let Some((axis, k)) = pair {
                                let k_pos = theory.make_binary(Name::Greater, k, zero);
                                let l_pos = theory.make_binary(Name::Greater, lhs, zero);
                                let pos = theory.make_choose(k_pos, l_pos, no);
                                let end = theory.make_binary(Name::Divide, lhs, k);
                                push_tail(theory, &mut out, axis, pos, end);
                            }
                        } else {
                            let pos = theory.make_binary(Name::Greater, lhs, zero);
                            push_tail(theory, &mut out, rhs, pos, lhs);
                        }
                    }
                }
                Some(TermEnode::Binary(Name::Add, a, b)) => {
                    let pair = if meta[a.id.0 as usize].min_stage == 4
                        && meta[b.id.0 as usize].min_stage < 4
                    {
                        Some((a, b))
                    } else if meta[b.id.0 as usize].min_stage == 4
                        && meta[a.id.0 as usize].min_stage < 4
                    {
                        Some((b, a))
                    } else {
                        None
                    };
                    if let Some((prod, c)) = pair
                        && let Some(TermEnode::Binary(Name::Multiply, x, y)) =
                            lifted_chosen(theory, chosen, prod)
                    {
                        let scaled = if meta[x.id.0 as usize].min_stage == 4
                            && meta[y.id.0 as usize].min_stage < 4
                        {
                            Some((x, y))
                        } else if meta[y.id.0 as usize].min_stage == 4
                            && meta[x.id.0 as usize].min_stage < 4
                        {
                            Some((y, x))
                        } else {
                            None
                        };
                        if let Some((axis, neg_k)) = scaled {
                            let neg = theory.make_binary(Name::Less, neg_k, zero);
                            let c_pos = theory.make_binary(Name::Greater, c, zero);
                            let pos = theory.make_choose(neg, c_pos, no);
                            let neg_c = theory.make_unary(Name::Negate, c);
                            let end = theory.make_binary(Name::Divide, neg_c, neg_k);
                            push_tail(theory, &mut out, axis, pos, end);
                        }
                    }
                }
                Some(TermEnode::Binary(Name::Multiply, a, b)) => {
                    let pair = if meta[a.id.0 as usize].min_stage == 4
                        && meta[b.id.0 as usize].min_stage < 4
                    {
                        Some((a, b))
                    } else if meta[b.id.0 as usize].min_stage == 4
                        && meta[a.id.0 as usize].min_stage < 4
                    {
                        Some((b, a))
                    } else {
                        None
                    };
                    if let Some((diff, k)) = pair
                        && let Some(TermEnode::Binary(Name::Subtract, lhs, rhs)) =
                            lifted_chosen(theory, chosen, diff)
                    {
                        if meta[lhs.id.0 as usize].min_stage == 4
                            && meta[rhs.id.0 as usize].min_stage < 4
                        {
                            let neg = theory.make_binary(Name::Less, k, zero);
                            push_tail(theory, &mut out, lhs, neg, rhs);
                        } else if meta[lhs.id.0 as usize].min_stage < 4
                            && meta[rhs.id.0 as usize].min_stage == 4
                        {
                            let pos = theory.make_binary(Name::Greater, k, zero);
                            push_tail(theory, &mut out, rhs, pos, lhs);
                        }
                    }
                }
                Some(TermEnode::Binary(Name::Divide, num, w))
                    if meta[num.id.0 as usize].min_stage == 4
                        && meta[w.id.0 as usize].min_stage < 4 =>
                {
                    if let Some(TermEnode::Binary(Name::Subtract, lhs, rhs)) =
                        lifted_chosen(theory, chosen, num)
                    {
                        if meta[lhs.id.0 as usize].min_stage == 4
                            && meta[rhs.id.0 as usize].min_stage < 4
                        {
                            let neg = theory.make_binary(Name::Less, w, zero);
                            push_tail(theory, &mut out, lhs, neg, rhs);
                        } else if meta[lhs.id.0 as usize].min_stage < 4
                            && meta[rhs.id.0 as usize].min_stage == 4
                        {
                            let pos = theory.make_binary(Name::Greater, w, zero);
                            push_tail(theory, &mut out, rhs, pos, lhs);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(TermEnode::Unary(Name::Exp, inner)) = t_node {
            match lifted_chosen(theory, chosen, inner) {
                Some(TermEnode::Binary(Name::Divide, num, w))
                    if meta[w.id.0 as usize].min_stage < 4 =>
                {
                    if let Some(TermEnode::Unary(Name::Negate, axis)) =
                        lifted_chosen(theory, chosen, num)
                    {
                        let cutoff = mk_const(theory, interner, Value::Float(1.0 - EXP_ZERO));
                        let pos = theory.make_binary(Name::Greater, w, zero);
                        let end = theory.make_binary(Name::Multiply, w, cutoff);
                        push_tail(theory, &mut out, axis, pos, end);
                    }
                }
                Some(TermEnode::Unary(Name::Negate, prod)) => {
                    if let Some(TermEnode::Binary(Name::Multiply, x, y)) =
                        lifted_chosen(theory, chosen, prod)
                    {
                        let scaled = if meta[x.id.0 as usize].min_stage == 4
                            && meta[y.id.0 as usize].min_stage < 4
                        {
                            Some((x, y))
                        } else if meta[y.id.0 as usize].min_stage == 4
                            && meta[x.id.0 as usize].min_stage < 4
                        {
                            Some((y, x))
                        } else {
                            None
                        };
                        if let Some((axis, k)) = scaled {
                            let cutoff = mk_const(theory, interner, Value::Float(1.0 - EXP_ZERO));
                            let pos = theory.make_binary(Name::Greater, k, zero);
                            let end = theory.make_binary(Name::Divide, cutoff, k);
                            push_tail(theory, &mut out, axis, pos, end);
                        }
                    } else if meta[prod.id.0 as usize].min_stage == 4 {
                        let cutoff = mk_const(theory, interner, Value::Float(1.0 - EXP_ZERO));
                        push_tail(theory, &mut out, prod, yes, cutoff);
                    }
                }
                Some(TermEnode::Binary(Name::Multiply, x, y)) => {
                    let scaled = if meta[x.id.0 as usize].min_stage == 4
                        && meta[y.id.0 as usize].min_stage < 4
                    {
                        Some((x, y))
                    } else if meta[y.id.0 as usize].min_stage == 4
                        && meta[x.id.0 as usize].min_stage < 4
                    {
                        Some((y, x))
                    } else {
                        None
                    };
                    if let Some((axis, neg_k)) = scaled {
                        if let Some(TermEnode::Unary(Name::Negate, raw)) =
                            lifted_chosen(theory, chosen, axis)
                        {
                            let cutoff = mk_const(theory, interner, Value::Float(1.0 - EXP_ZERO));
                            let pos = theory.make_binary(Name::Greater, neg_k, zero);
                            let end = theory.make_binary(Name::Divide, cutoff, neg_k);
                            push_tail(theory, &mut out, raw, pos, end);
                        } else {
                            let pos = theory.make_binary(Name::Less, neg_k, zero);
                            let neg_cutoff =
                                mk_const(theory, interner, Value::Float(EXP_ZERO - 1.0));
                            let end = theory.make_binary(Name::Divide, neg_cutoff, neg_k);
                            push_tail(theory, &mut out, axis, pos, end);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    match t_node {
        Some(TermEnode::Binary(Name::Multiply, a, b)) if meta[t.id.0 as usize].min_stage == 4 => {
            out.extend(find_tails(theory, interner, chosen, meta, a));
            out.extend(find_tails(theory, interner, chosen, meta, b));
        }
        Some(TermEnode::Binary(Name::Add | Name::Subtract, a, b))
            if meta[t.id.0 as usize].min_stage == 4 =>
        {
            let ta = find_tails(theory, interner, chosen, meta, a);
            let tb = find_tails(theory, interner, chosen, meta, b);
            for (ax1, v, x) in &ta {
                for (ax2, w, y) in &tb {
                    if ax1 == ax2 {
                        let pos = theory.make_choose(*v, *w, no);
                        let end = theory.make_binary(Name::Max, *x, *y);
                        out.push((*ax1, pos, end));
                    }
                }
            }
        }
        _ => {}
    }

    out
}

fn is_saturating(chosen: &[Option<ShapeEnode>], t: Term, depth: u8) -> bool {
    match chosen[t.0 as usize].map(|s| s.node) {
        Some(TermEnode::Unary(Name::Smoothstep | Name::Exp, _)) => true,
        Some(TermEnode::Binary(Name::Subtract, a, b))
            if matches!(
                chosen[a.id.0 as usize].map(|s| s.node),
                Some(TermEnode::Const(d)) if d == esat_engine::DATUM_ONE
            ) && matches!(
                chosen[b.id.0 as usize].map(|s| s.node),
                Some(TermEnode::Unary(Name::Smoothstep, _))
            ) =>
        {
            true
        }
        Some(TermEnode::Ternary(Name::Clamp, _, lo, _))
            if matches!(
                chosen[lo.id.0 as usize].map(|s| s.node),
                Some(TermEnode::Const(d)) if d == esat_engine::DATUM_ZERO
            ) =>
        {
            true
        }
        Some(TermEnode::Binary(Name::Multiply, a, b)) if depth > 1 => {
            is_saturating(chosen, a.id, depth - 1) || is_saturating(chosen, b.id, depth - 1)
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

fn is_hot(
    theory: &mut Theory,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    root: Applied<Term>,
) -> bool {
    let mut visited: HashSet<Applied<Term>> = HashSet::new();
    let mut stack = vec![root];
    while let Some(x) = stack.pop() {
        let mx = meta[x.id.0 as usize];
        if visited.contains(&x) || mx.min_stage < 4 || x.map == SlotMapId::EMPTY {
            continue;
        }
        let Some(node) = lifted_chosen(theory, chosen, x) else {
            continue;
        };
        if is_barrier_enode(node) {
            continue;
        }
        if visited.len() >= 16 || is_costly_enode(node) {
            return true;
        }
        visited.insert(x);
        for_each_lifted_child(theory, list_shapes, node, |c| stack.push(c));
    }
    false
}

fn bounds_under_theory(
    theory: &mut Theory,
    interner: &SearchInterner,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    root: Applied<Term>,
    hypotheses: &HashMap<Applied<Term>, Band>,
) -> Band {
    if hypotheses.is_empty() {
        return meta[root.id.0 as usize].bounds;
    }
    let mut memo: HashMap<Applied<Term>, Band> = HashMap::new();
    under_rec(
        theory,
        interner,
        list_shapes,
        chosen,
        meta,
        root,
        hypotheses,
        &mut memo,
    )
}

#[allow(clippy::too_many_arguments)]
fn under_rec(
    theory: &mut Theory,
    interner: &SearchInterner,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    id: Applied<Term>,
    hypotheses: &HashMap<Applied<Term>, Band>,
    memo: &mut HashMap<Applied<Term>, Band>,
) -> Band {
    if let Some(&b) = hypotheses.get(&id) {
        return b;
    }
    if let Some(&b) = memo.get(&id) {
        return b;
    }
    let Some(node) = lifted_chosen(theory, chosen, id) else {
        return meta[id.id.0 as usize].bounds;
    };
    let mt = meta[id.id.0 as usize];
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
            let x = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                a,
                hypotheses,
                memo,
            );
            unary_range_impl(k, x, mt.ty)
        }
        TermEnode::Binary(k, a, b) => {
            let x = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                a,
                hypotheses,
                memo,
            );
            let y = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                b,
                hypotheses,
                memo,
            );
            let mut res = binary_range_impl(k, x, y, meta[a.id.0 as usize].ty, mt.ty);
            if k == Name::Subtract
                && matches!(
                    lifted_chosen(theory, chosen, b),
                    Some(TermEnode::Unary(Name::Floor, inner)) if inner == a
                )
            {
                res = res.intersect(Band::scalar(0.0, 1.0, !x.is_finite()));
            }
            if k == Name::Multiply && a == b && meta[a.id.0 as usize].ty != TY_INT {
                let abs = x.abs();
                res = res.intersect(abs.times(abs));
            }
            res
        }
        TermEnode::Ternary(k, a, b, c) => {
            let x = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                a,
                hypotheses,
                memo,
            );
            let y = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                b,
                hypotheses,
                memo,
            );
            let z = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                c,
                hypotheses,
                memo,
            );
            ternary_range_impl(k, x, y, z)
        }
        TermEnode::Choose(_, a, b) => {
            let x = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                a,
                hypotheses,
                memo,
            );
            let y = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                b,
                hypotheses,
                memo,
            );
            x.union(y)
        }
        TermEnode::Switch(_, xs) | TermEnode::Pick(_, xs) => {
            let elems = expand_term_list(list_shapes, &mut theory.uf.slots, xs);
            let Some((&first, rest)) = elems.split_first() else {
                return Band::ANY;
            };
            let init = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                first,
                hypotheses,
                memo,
            );
            rest.iter().fold(init, |acc, &x| {
                acc.union(under_rec(
                    theory,
                    interner,
                    list_shapes,
                    chosen,
                    meta,
                    x,
                    hypotheses,
                    memo,
                ))
            })
        }
        TermEnode::Items(xs) => {
            let elems = expand_term_list(list_shapes, &mut theory.uf.slots, xs);
            let Some((&first, rest)) = elems.split_first() else {
                return Band::array(0, Band::ANY);
            };
            let init = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                first,
                hypotheses,
                memo,
            );
            let env = rest.iter().fold(init, |acc, &x| {
                acc.union(under_rec(
                    theory,
                    interner,
                    list_shapes,
                    chosen,
                    meta,
                    x,
                    hypotheses,
                    memo,
                ))
            });
            Band::array(elems.len(), env)
        }
        TermEnode::Index(_, start, end, _, _) => {
            let lo = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                start,
                hypotheses,
                memo,
            );
            let hi = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                end,
                hypotheses,
                memo,
            );
            Band::half_open(lo, hi)
        }
        TermEnode::Fold(op, _, index, body, filter, _)
        | TermEnode::GuardedFold(op, _, index, body, filter, _, _) => {
            let Some(TermEnode::Index(_, start, end, _, _)) = lifted_chosen(theory, chosen, index)
            else {
                return Band::ANY;
            };
            let lo = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                start,
                hypotheses,
                memo,
            );
            let hi = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                end,
                hypotheses,
                memo,
            );
            let count = Band::cardinality(lo, hi);
            let reducer = Reducer::from(op);
            let contribs = if meta[filter.id.0 as usize].ty == TY_VOID {
                count
            } else if reducer == Reducer::Sum
                && includes_center(theory, chosen, index, filter)
                && Band::includes_origin(lo, hi)
            {
                count.zero_to().intersect(count.one_to())
            } else {
                count.zero_to()
            };
            let x = under_rec(
                theory,
                interner,
                list_shapes,
                chosen,
                meta,
                body,
                hypotheses,
                memo,
            );
            let body_ty = meta[body.id.0 as usize].ty;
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
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    chosen: &[Option<ShapeEnode>],
    meta: &[TermMeta],
    r: Applied<Term>,
) -> Option<Applied<Term>> {
    let yes = theory.global_yes();
    let no = theory.global_no();
    if meta[r.id.0 as usize].bounds.is_finite() {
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
        let Some(node) = lifted_chosen(theory, chosen, t) else {
            continue;
        };
        let t_has_free = t.map != SlotMapId::EMPTY;
        for_each_lifted_child(theory, list_shapes, node, |x| {
            let mx = meta[x.id.0 as usize];
            if x.map != SlotMapId::EMPTY {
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

    let mut checks: Vec<(Applied<Term>, Band, bool)> = Vec::new();
    for x in hoistable {
        let b = meta[x.id.0 as usize].bounds;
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

    let mut hyps: HashMap<Applied<Term>, Band> = checks.iter().map(|&(x, b, _)| (x, b)).collect();
    if !bounds_under_theory(theory, interner, list_shapes, chosen, meta, r, &hyps).is_finite() {
        return None;
    }

    // Omit unnecessary hypotheses one at a time in reverse order.
    for &(x, b, _) in checks.iter().rev() {
        hyps.remove(&x);
        if !bounds_under_theory(theory, interner, list_shapes, chosen, meta, r, &hyps).is_finite() {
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
            let abs_x = theory.make_unary(Name::Abs, x);
            let lhs = if meta[x.id.0 as usize].min_stage < 4 {
                abs_x
            } else {
                theory.make_unary(Name::GroupMax, abs_x)
            };
            theory.make_binary(Name::LessEqual, lhs, limit)
        } else {
            let lhs = if meta[x.id.0 as usize].min_stage < 4 {
                x
            } else {
                theory.make_unary(Name::GroupMin, x)
            };
            theory.make_binary(Name::GreaterEqual, lhs, small)
        };
        acc = theory.make_choose(acc, guard, no);
    }
    Some(acc)
}
