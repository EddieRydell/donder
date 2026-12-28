//! In-e-graph loop bound tightening, strip-shared index marking, and single-iteration
//! fold collapse directly on [`crate::engine::Theory`].
//!
//! Runs after initial confluent simplification and pre-explore stage-1
//! specialization (and optionally again after `explore`) so loops tightened by
//! algebraic, comparison, or specialization rewrites all benefit inside `donder-esat`.
use crate::{
    Band, Name,
    engine::{NO_DATUM, SearchInterner, TY_INT, Term, TermEnode, TermMeta, Theory},
    runtime::{EclassProvider, Relation},
};
use donder_language::{ir::Constant, scalar, values::Value};
use std::collections::HashMap;

fn ceil_int(v: &Value) -> Option<i32> {
    match v {
        Value::Int(i) => Some(*i),
        Value::Float(n) if n.is_finite() => Some(n.ceil() as i32),
        _ => None,
    }
}

#[inline]
fn mk_const_int(theory: &mut Theory, interner: &mut SearchInterner, v: i32) -> Term {
    let d = interner.intern_datum(&Constant {
        ty: scalar::value_type(&Value::Int(v)),
        value: Value::Int(v),
    });
    let t = theory.make();
    theory.insert_const((d, t));
    t
}

#[inline]
fn mk_binary(theory: &mut Theory, op: Name, a: Term, b: Term) -> Term {
    let t = theory.make();
    theory.insert_binary((op, a, b, t));
    t
}

fn collect_canonical_enodes(theory: &Theory, num_terms: usize) -> Vec<Option<TermEnode>> {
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
    theory.const_.for_each_enode(&mut put);
    theory.param_.for_each_enode(&mut put);
    theory.integral_.for_each_enode(&mut put);
    theory.context_.for_each_enode(&mut put);
    theory.neighbor_.for_each_enode(&mut put);
    theory.unary_.for_each_enode(&mut put);
    theory.binary_.for_each_enode(&mut put);
    theory.ternary_.for_each_enode(&mut put);
    theory.quaternary_.for_each_enode(&mut put);
    theory.choose_.for_each_enode(&mut put);
    theory.switch_.for_each_enode(&mut put);
    theory.items_.for_each_enode(&mut put);
    theory.pick_.for_each_enode(&mut put);
    theory.index_.for_each_enode(&mut put);
    theory.fold_.for_each_enode(&mut put);
    theory.read_.for_each_enode(&mut put);
    theory.scan_.for_each_enode(&mut put);
    theory.tap_.for_each_enode(&mut put);
    theory.read_sig_.for_each_enode(&mut put);
    theory.scan_sig_.for_each_enode(&mut put);
    theory.tap_sig_.for_each_enode(&mut put);
    enodes
}

struct SubstCtx<'a> {
    theory: &'a mut Theory,
    enodes: &'a [Option<TermEnode>],
    meta: &'a [TermMeta],
    from: Term,
    from_meta: TermMeta,
    to: Term,
    memo: &'a mut HashMap<Term, Term>,
}

impl SubstCtx<'_> {
    fn apply(&mut self, t: Term) -> Term {
        let ct = self.theory.uf.term_.find_imm(t);
        if ct == self.from {
            return self.to;
        }
        if let Some(&mapped) = self.memo.get(&ct) {
            return mapped;
        }
        if let Some(mt) = self.meta.get(ct.0 as usize)
            && !mt.contains_index(self.from_meta)
        {
            return ct;
        }
        let Some(node) = self.enodes.get(ct.0 as usize).copied().flatten() else {
            return ct;
        };
        let out = match node {
            TermEnode::Const(_)
            | TermEnode::Param(..)
            | TermEnode::Integral(..)
            | TermEnode::Context(_)
            | TermEnode::Neighbor(_)
            | TermEnode::Absent() => ct,
            TermEnode::Unary(op, a) => {
                let na = self.apply(a);
                if na == self.theory.uf.term_.find_imm(a) {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_unary((op, na, r));
                    r
                }
            }
            TermEnode::Binary(op, a, b) => {
                let na = self.apply(a);
                let nb = self.apply(b);
                if na == self.theory.uf.term_.find_imm(a) && nb == self.theory.uf.term_.find_imm(b)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_binary((op, na, nb, r));
                    r
                }
            }
            TermEnode::Ternary(op, a, b, c) => {
                let na = self.apply(a);
                let nb = self.apply(b);
                let nc = self.apply(c);
                if na == self.theory.uf.term_.find_imm(a)
                    && nb == self.theory.uf.term_.find_imm(b)
                    && nc == self.theory.uf.term_.find_imm(c)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_ternary((op, na, nb, nc, r));
                    r
                }
            }
            TermEnode::Quaternary(op, a, b, c, d) => {
                let na = self.apply(a);
                let nb = self.apply(b);
                let nc = self.apply(c);
                let nd = self.apply(d);
                if na == self.theory.uf.term_.find_imm(a)
                    && nb == self.theory.uf.term_.find_imm(b)
                    && nc == self.theory.uf.term_.find_imm(c)
                    && nd == self.theory.uf.term_.find_imm(d)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_quaternary((op, na, nb, nc, nd, r));
                    r
                }
            }
            TermEnode::Choose(c, a, b) => {
                let nc = self.apply(c);
                let na = self.apply(a);
                let nb = self.apply(b);
                if nc == self.theory.uf.term_.find_imm(c)
                    && na == self.theory.uf.term_.find_imm(a)
                    && nb == self.theory.uf.term_.find_imm(b)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_choose((nc, na, nb, r));
                    r
                }
            }
            TermEnode::Switch(i, v) => {
                let ni = self.apply(i);
                let old_xs: Vec<Term> = self.theory.get_term_vec(v).to_vec();
                let mut changed = ni != self.theory.uf.term_.find_imm(i);
                let mut new_xs = Vec::with_capacity(old_xs.len());
                for x in old_xs {
                    let nx = self.apply(x);
                    if nx != self.theory.uf.term_.find_imm(x) {
                        changed = true;
                    }
                    new_xs.push(nx);
                }
                if !changed {
                    ct
                } else {
                    let nv = self.theory.intern_term_vec(new_xs);
                    let r = self.theory.make();
                    self.theory.insert_switch((ni, nv, r));
                    r
                }
            }
            TermEnode::Items(v) => {
                let old_xs: Vec<Term> = self.theory.get_term_vec(v).to_vec();
                let mut changed = false;
                let mut new_xs = Vec::with_capacity(old_xs.len());
                for x in old_xs {
                    let nx = self.apply(x);
                    if nx != self.theory.uf.term_.find_imm(x) {
                        changed = true;
                    }
                    new_xs.push(nx);
                }
                if !changed {
                    ct
                } else {
                    let nv = self.theory.intern_term_vec(new_xs);
                    let r = self.theory.make();
                    self.theory.insert_items((nv, r));
                    r
                }
            }
            TermEnode::Pick(i, v) => {
                let ni = self.apply(i);
                let old_xs: Vec<Term> = self.theory.get_term_vec(v).to_vec();
                let mut changed = ni != self.theory.uf.term_.find_imm(i);
                let mut new_xs = Vec::with_capacity(old_xs.len());
                for x in old_xs {
                    let nx = self.apply(x);
                    if nx != self.theory.uf.term_.find_imm(x) {
                        changed = true;
                    }
                    new_xs.push(nx);
                }
                if !changed {
                    ct
                } else {
                    let nv = self.theory.intern_term_vec(new_xs);
                    let r = self.theory.make();
                    self.theory.insert_pick((ni, nv, r));
                    r
                }
            }
            TermEnode::Index(scope, binder, lo, hi, shared, limit) => {
                let nlo = self.apply(lo);
                let nhi = self.apply(hi);
                if nlo == self.theory.uf.term_.find_imm(lo)
                    && nhi == self.theory.uf.term_.find_imm(hi)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory
                        .insert_index((scope, binder, nlo, nhi, shared, limit, r));
                    r
                }
            }
            TermEnode::Fold(op, j, body, filter, default) => {
                let nj = self.apply(j);
                let nb = self.apply(body);
                let nf = self.apply(filter);
                let nd = self.apply(default);
                if nj == self.theory.uf.term_.find_imm(j)
                    && nb == self.theory.uf.term_.find_imm(body)
                    && nf == self.theory.uf.term_.find_imm(filter)
                    && nd == self.theory.uf.term_.find_imm(default)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_fold((op, nj, nb, nf, nd, r));
                    r
                }
            }
            TermEnode::Read(env, port, mode, idx) => {
                let ni = self.apply(idx);
                if ni == self.theory.uf.term_.find_imm(idx) {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_read((env, port, mode, ni, r));
                    r
                }
            }
            TermEnode::Scan(env, port, dir, decay, body) => {
                let nd = self.apply(decay);
                let nb = self.apply(body);
                if nd == self.theory.uf.term_.find_imm(decay)
                    && nb == self.theory.uf.term_.find_imm(body)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_scan((env, port, dir, nd, nb, r));
                    r
                }
            }
            TermEnode::Tap(env, port, mode, idx, w, sh, val) => {
                let ni = self.apply(idx);
                let nw = self.apply(w);
                let nsh = self.apply(sh);
                let nv = self.apply(val);
                if ni == self.theory.uf.term_.find_imm(idx)
                    && nw == self.theory.uf.term_.find_imm(w)
                    && nsh == self.theory.uf.term_.find_imm(sh)
                    && nv == self.theory.uf.term_.find_imm(val)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory
                        .insert_tap((env, port, mode, ni, nw, nsh, nv, r));
                    r
                }
            }
            TermEnode::ReadSig(sig, mode, idx) => {
                let ni = self.apply(idx);
                if ni == self.theory.uf.term_.find_imm(idx) {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_read_sig((sig, mode, ni, r));
                    r
                }
            }
            TermEnode::ScanSig(sig, dir, decay, body) => {
                let nd = self.apply(decay);
                let nb = self.apply(body);
                if nd == self.theory.uf.term_.find_imm(decay)
                    && nb == self.theory.uf.term_.find_imm(body)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_scan_sig((sig, dir, nd, nb, r));
                    r
                }
            }
            TermEnode::TapSig(sig, mode, idx, w, sh, val) => {
                let ni = self.apply(idx);
                let nw = self.apply(w);
                let nsh = self.apply(sh);
                let nv = self.apply(val);
                if ni == self.theory.uf.term_.find_imm(idx)
                    && nw == self.theory.uf.term_.find_imm(w)
                    && nsh == self.theory.uf.term_.find_imm(sh)
                    && nv == self.theory.uf.term_.find_imm(val)
                {
                    ct
                } else {
                    let r = self.theory.make();
                    self.theory.insert_tap_sig((sig, mode, ni, nw, nsh, nv, r));
                    r
                }
            }
            TermEnode::GuardedFold(..) | TermEnode::PackedFold(..) => ct,
        };
        self.memo.insert(ct, out);
        out
    }
}

/// Tighten `Fold` loop bounds from `<` filter guards, mark small pixel-dependent
/// indices as strip-shared, and collapse `width <= 1` scalar folds directly on `theory`.
///
/// Returns `true` if any fold was tightened.
pub fn tighten_loops(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    strip_width: u32,
    subsume_old: bool,
) -> bool {
    if theory.fold_.len() == 0 {
        return false;
    }

    let num_terms = theory.uf.term_.len();
    let mut meta = vec![TermMeta::default(); num_terms];
    for (t, m) in theory.term_meta_.iter_all() {
        let ct = theory.uf.term_.find_imm(t);
        if let Some(slot) = meta.get_mut(ct.0 as usize) {
            *slot = m;
        }
    }
    let enodes = collect_canonical_enodes(theory, num_terms);
    let none = theory.uf.term_.find_imm(theory.global_none());
    let no = theory.uf.term_.find_imm(theory.global_no());

    let folds: Vec<(Name, Term, Term, Term, Term, Term)> = theory
        .fold_
        .iter_all()
        .map(|(op, j, body, filter, default, out)| {
            (
                op,
                theory.uf.term_.find_imm(j),
                theory.uf.term_.find_imm(body),
                theory.uf.term_.find_imm(filter),
                theory.uf.term_.find_imm(default),
                theory.uf.term_.find_imm(out),
            )
        })
        .collect();

    let mut changed = false;
    let mut sub_memo: HashMap<Term, Term> = HashMap::new();

    for (op, j, body, filter, default, fold_t) in folds {
        let Some(TermEnode::Index(scope, binder, raw_start, raw_end, shared, limit)) =
            enodes.get(j.0 as usize).copied().flatten()
        else {
            continue;
        };
        let start = theory.uf.term_.find_imm(raw_start);
        let end = theory.uf.term_.find_imm(raw_end);
        let m_j = meta.get(j.0 as usize).copied().unwrap_or_default();
        let m_start = meta.get(start.0 as usize).copied().unwrap_or_default();
        let m_end = meta.get(end.0 as usize).copied().unwrap_or_default();

        // 1. Check for upper-bound filter guard `j < rhs` or `int_to_float(j) < rhs`
        //    (either bare or as the outer condition of `Choose(cmp, rest, $no)`).
        let (cmp_term, rest_filter) = match enodes.get(filter.0 as usize).copied().flatten() {
            Some(TermEnode::Binary(Name::Less, _, _)) => (Some(filter), none),
            Some(TermEnode::Choose(c, rest, f_else)) if theory.uf.term_.find_imm(f_else) == no => {
                let cc = theory.uf.term_.find_imm(c);
                let cre = theory.uf.term_.find_imm(rest);
                if matches!(
                    enodes.get(cc.0 as usize).copied().flatten(),
                    Some(TermEnode::Binary(Name::Less, _, _))
                ) {
                    (Some(cc), cre)
                } else {
                    (None, filter)
                }
            }
            _ => (None, filter),
        };

        let mut new_end = end;
        let mut new_end_bounds = m_end.bounds;
        let mut new_end_stage = m_end.min_stage;
        let mut new_filter = filter;

        if let Some(ct) = cmp_term
            && let Some(TermEnode::Binary(Name::Less, raw_lhs, raw_rhs)) =
                enodes.get(ct.0 as usize).copied().flatten()
        {
            let lhs = theory.uf.term_.find_imm(raw_lhs);
            let rhs = theory.uf.term_.find_imm(raw_rhs);
            let m_rhs = meta.get(rhs.0 as usize).copied().unwrap_or_default();
            let lo_w = m_start.bounds.whole();
            let hi_w = m_end.bounds.whole();
            let exact_f32_range = lo_w.min >= -16_777_216.0 && hi_w.max <= 16_777_216.0;
            let is_int_guard = lhs == j;
            let is_float_guard = exact_f32_range
                && matches!(
                    enodes.get(lhs.0 as usize).copied().flatten(),
                    Some(TermEnode::Unary(Name::IntToFloat, inner))
                        if theory.uf.term_.find_imm(inner) == j
                );
            if (is_int_guard || is_float_guard) && m_rhs.is_invariant_in(m_j) {
                if m_rhs.const_datum != NO_DATUM
                    && let Some(n) = ceil_int(&interner.datum_ref(m_rhs.const_datum).value)
                {
                    if m_end.const_datum != NO_DATUM
                        && let Some(hi) =
                            scalar::as_int(&interner.datum_ref(m_end.const_datum).value)
                    {
                        let z = hi.min(n);
                        new_end = mk_const_int(theory, interner, z);
                        new_end_bounds = Band::datum(&Value::Int(z));
                        new_end_stage = 0;
                    } else {
                        let n_term = mk_const_int(theory, interner, n);
                        new_end = mk_binary(theory, Name::Min, end, n_term);
                        new_end_bounds = m_end.bounds.min_band(Band::datum(&Value::Int(n)));
                    }
                    new_filter = rest_filter;
                } else if is_int_guard && m_rhs.ty == TY_INT && m_rhs.min_stage < 4 {
                    new_end = mk_binary(theory, Name::Min, end, rhs);
                    new_end_bounds = m_end.bounds.min_band(m_rhs.bounds);
                    new_end_stage = m_end.min_stage.max(m_rhs.min_stage);
                    new_filter = rest_filter;
                }
            }
        }

        // 2. Compute tightened cardinality for strip-shared upgrade & width <= 1 collapse.
        let width = Band::cardinality(m_start.bounds, new_end_bounds).upper_int();
        let dom_is_pixel = m_start.min_stage == 4 || new_end_stage == 4;
        let new_shared = shared || (width <= strip_width && dom_is_pixel);
        let is_tap = matches!(
            enodes.get(body.0 as usize).copied().flatten(),
            Some(TermEnode::Tap(..) | TermEnode::TapSig(..))
        );
        let collapse_to_start = width <= 1
            && !matches!(op, Name::Table | Name::RunningSum)
            && !is_tap
            && (meta
                .get(body.0 as usize)
                .is_some_and(|m| m.contains_index(m_j))
                || meta
                    .get(new_filter.0 as usize)
                    .is_some_and(|m| m.contains_index(m_j)));

        let index_changed = new_end != end || new_shared != shared;
        if !index_changed && new_filter == filter && !collapse_to_start {
            continue;
        }

        let k = if index_changed {
            let idx = theory.make();
            theory.insert_index((scope, binder, start, new_end, new_shared, limit, idx));
            idx
        } else {
            j
        };
        let replace_with = if collapse_to_start { start } else { k };
        let (final_body, final_filter) = if replace_with == j {
            (body, new_filter)
        } else {
            sub_memo.clear();
            let mut subst = SubstCtx {
                theory,
                enodes: &enodes,
                meta: &meta,
                from: j,
                from_meta: m_j,
                to: replace_with,
                memo: &mut sub_memo,
            };
            let fb = subst.apply(body);
            let ff = subst.apply(new_filter);
            (fb, ff)
        };

        if k == j && final_body == body && final_filter == filter {
            continue;
        }

        let new_fold = theory.make();
        theory.insert_fold((op, k, final_body, final_filter, default, new_fold));
        theory.union(fold_t, new_fold);
        if subsume_old {
            theory.subsume_fold((op, j, body, filter, default));
        }
        changed = true;
    }

    changed
}
