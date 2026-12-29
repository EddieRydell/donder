//! In-e-graph loop bound tightening, strip-shared index marking, and single-iteration
//! fold collapse directly on [`crate::engine::Theory`].
//!
//! Runs after initial confluent simplification and pre-explore stage-1
//! specialization (and optionally again after `explore`) so loops tightened by
//! algebraic, comparison, or specialization rewrites all benefit inside `donder-esat`.
use crate::{
    Band, Name,
    engine::{
        NO_DATUM, SearchInterner, ShapeEnode, TY_INT, Term, TermEnode, TermListEnode, TermMeta,
        Theory, collect_term_list_shapes, expand_term_list, lift_shape_enode, make_term_list,
    },
    runtime::{Applied, EclassProvider, Relation, Slot, SlotMapId, TimeStamp},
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
fn mk_const_int(theory: &mut Theory, interner: &mut SearchInterner, v: i32) -> Applied<Term> {
    let d = interner.intern_datum(&Constant {
        ty: scalar::value_type(&Value::Int(v)),
        value: Value::Int(v),
    });
    theory.make_const(d)
}

fn collect_best_enodes(theory: &Theory, num_terms: usize) -> Vec<Option<ShapeEnode>> {
    let mut enodes = vec![None; num_terms];
    for (i, slot) in enodes.iter_mut().enumerate() {
        if let Some((_, val, node)) = theory.best_term(Term(i as u32)) {
            *slot = Some(ShapeEnode {
                val_map: val.map,
                node,
            });
        }
    }
    enodes
}

struct SubstCtx<'a> {
    theory: &'a mut Theory,
    enodes: &'a [Option<ShapeEnode>],
    list_shapes: &'a [Option<(SlotMapId, TermListEnode)>],
    from: Applied<Term>,
    from_slot: Slot,
    to: Applied<Term>,
    memo: &'a mut HashMap<Applied<Term>, Applied<Term>>,
}

impl SubstCtx<'_> {
    fn apply(&mut self, t: Applied<Term>) -> Applied<Term> {
        let ct = self.theory.find(t);
        if ct == self.from {
            return self.to;
        }
        if let Some(&mapped) = self.memo.get(&ct) {
            return mapped;
        }
        if !self.theory.uf.slots.contains_value(ct.map, self.from_slot) {
            return ct;
        }
        let Some(shape) = self.enodes.get(ct.id.0 as usize).copied().flatten() else {
            return ct;
        };
        let node = lift_shape_enode(&mut self.theory.uf.slots, ct.map, shape);
        let out = match node {
            TermEnode::Const(_)
            | TermEnode::Param(..)
            | TermEnode::Integral(..)
            | TermEnode::Context(_)
            | TermEnode::Neighbor(_)
            | TermEnode::Absent() => ct,
            TermEnode::Unary(op, a) => {
                let ca = self.theory.find(a);
                let na = self.apply(ca);
                if na == ca {
                    ct
                } else {
                    self.theory.make_unary(op, na)
                }
            }
            TermEnode::Binary(op, a, b) => {
                let ca = self.theory.find(a);
                let cb = self.theory.find(b);
                let na = self.apply(ca);
                let nb = self.apply(cb);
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
                let na = self.apply(ca);
                let nb = self.apply(cb);
                let nc = self.apply(cc);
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
                let na = self.apply(ca);
                let nb = self.apply(cb);
                let nc = self.apply(cc);
                let nd = self.apply(cd);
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
                let nc = self.apply(cc);
                let na = self.apply(ca);
                let nb = self.apply(cb);
                if nc == cc && na == ca && nb == cb {
                    ct
                } else {
                    self.theory.make_choose(nc, na, nb)
                }
            }
            TermEnode::Switch(i, v) => {
                let ci = self.theory.find(i);
                let ni = self.apply(ci);
                let old_xs = expand_term_list(self.list_shapes, &mut self.theory.uf.slots, v);
                let mut changed = ni != ci;
                let mut new_xs = Vec::with_capacity(old_xs.len());
                for x in old_xs {
                    let cx = self.theory.find(x);
                    let nx = self.apply(cx);
                    if nx != cx {
                        changed = true;
                    }
                    new_xs.push(nx);
                }
                if !changed {
                    ct
                } else {
                    let nv = make_term_list(self.theory, &new_xs);
                    self.theory.make_switch(ni, nv)
                }
            }
            TermEnode::Items(v) => {
                let old_xs = expand_term_list(self.list_shapes, &mut self.theory.uf.slots, v);
                let mut changed = false;
                let mut new_xs = Vec::with_capacity(old_xs.len());
                for x in old_xs {
                    let cx = self.theory.find(x);
                    let nx = self.apply(cx);
                    if nx != cx {
                        changed = true;
                    }
                    new_xs.push(nx);
                }
                if !changed {
                    ct
                } else {
                    let nv = make_term_list(self.theory, &new_xs);
                    self.theory.make_items(nv)
                }
            }
            TermEnode::Pick(i, v) => {
                let ci = self.theory.find(i);
                let ni = self.apply(ci);
                let old_xs = expand_term_list(self.list_shapes, &mut self.theory.uf.slots, v);
                let mut changed = ni != ci;
                let mut new_xs = Vec::with_capacity(old_xs.len());
                for x in old_xs {
                    let cx = self.theory.find(x);
                    let nx = self.apply(cx);
                    if nx != cx {
                        changed = true;
                    }
                    new_xs.push(nx);
                }
                if !changed {
                    ct
                } else {
                    let nv = make_term_list(self.theory, &new_xs);
                    self.theory.make_pick(ni, nv)
                }
            }
            TermEnode::Index(s, lo, hi, shared, limit) => {
                let clo = self.theory.find(lo);
                let chi = self.theory.find(hi);
                let nlo = self.apply(clo);
                let nhi = self.apply(chi);
                if nlo == clo && nhi == chi {
                    ct
                } else {
                    self.theory.make_index(s, nlo, nhi, shared, limit)
                }
            }
            TermEnode::Fold(op, s, j, body, filter, default) => {
                let cj = self.theory.find(j);
                let cb = self.theory.find(body);
                let cf = self.theory.find(filter);
                let cd = self.theory.find(default);
                let nj = self.apply(cj);
                let nb = self.apply(cb);
                let nf = self.apply(cf);
                let nd = self.apply(cd);
                if nj == cj && nb == cb && nf == cf && nd == cd {
                    ct
                } else {
                    self.theory.make_fold(op, s, nj, nb, nf, nd)
                }
            }
            TermEnode::Read(env, port, mode, idx) => {
                let ci = self.theory.find(idx);
                let ni = self.apply(ci);
                if ni == ci {
                    ct
                } else {
                    self.theory.make_read(env, port, mode, ni)
                }
            }
            TermEnode::Scan(env, port, dir, decay, body) => {
                let cd = self.theory.find(decay);
                let cb = self.theory.find(body);
                let nd = self.apply(cd);
                let nb = self.apply(cb);
                if nd == cd && nb == cb {
                    ct
                } else {
                    self.theory.make_scan(env, port, dir, nd, nb)
                }
            }
            TermEnode::Tap(env, port, mode, idx, w, sh, val) => {
                let ci = self.theory.find(idx);
                let cw = self.theory.find(w);
                let csh = self.theory.find(sh);
                let cv = self.theory.find(val);
                let ni = self.apply(ci);
                let nw = self.apply(cw);
                let nsh = self.apply(csh);
                let nv = self.apply(cv);
                if ni == ci && nw == cw && nsh == csh && nv == cv {
                    ct
                } else {
                    self.theory.make_tap(env, port, mode, ni, nw, nsh, nv)
                }
            }
            TermEnode::ReadSig(sig, mode, idx) => {
                let ci = self.theory.find(idx);
                let ni = self.apply(ci);
                if ni == ci {
                    ct
                } else {
                    self.theory.make_read_sig(sig, mode, ni)
                }
            }
            TermEnode::ScanSig(sig, dir, decay, body) => {
                let cd = self.theory.find(decay);
                let cb = self.theory.find(body);
                let nd = self.apply(cd);
                let nb = self.apply(cb);
                if nd == cd && nb == cb {
                    ct
                } else {
                    self.theory.make_scan_sig(sig, dir, nd, nb)
                }
            }
            TermEnode::TapSig(sig, mode, idx, w, sh, val) => {
                let ci = self.theory.find(idx);
                let cw = self.theory.find(w);
                let csh = self.theory.find(sh);
                let cv = self.theory.find(val);
                let ni = self.apply(ci);
                let nw = self.apply(cw);
                let nsh = self.apply(csh);
                let nv = self.apply(cv);
                if ni == ci && nw == cw && nsh == csh && nv == cv {
                    ct
                } else {
                    self.theory.make_tap_sig(sig, mode, ni, nw, nsh, nv)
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
fn tighten_loops(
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
        let ct = theory.uf.term_.find_root_imm(t.id);
        if let Some(slot) = meta.get_mut(ct.0 as usize) {
            *slot = m;
        }
    }
    let enodes = collect_best_enodes(theory, num_terms);
    let list_shapes = collect_term_list_shapes(theory);
    let none = theory.find(theory.global_none());
    let no = theory.find(theory.global_no());

    let folds: Vec<_> = theory.fold_.iter_all().collect();

    let mut changed = false;
    let mut sub_memo: HashMap<Applied<Term>, Applied<Term>> = HashMap::new();

    for (op, s, raw_j, raw_body, raw_filter, raw_default, raw_out) in folds {
        let j = theory.find(raw_j);
        let body = theory.find(raw_body);
        let filter = theory.find(raw_filter);
        let default = theory.find(raw_default);
        let fold_t = theory.find(raw_out);

        theory.uf.slots.observe_slot(s);
        let Some(j_shape) = enodes.get(j.id.0 as usize).copied().flatten() else {
            continue;
        };
        let TermEnode::Index(idx_s, raw_start, raw_end, shared, limit) =
            lift_shape_enode(&mut theory.uf.slots, j.map, j_shape)
        else {
            continue;
        };
        if idx_s != s {
            continue;
        }
        let start = theory.find(raw_start);
        let end = theory.find(raw_end);
        let m_start = meta.get(start.id.0 as usize).copied().unwrap_or_default();
        let m_end = meta.get(end.id.0 as usize).copied().unwrap_or_default();

        // 1. Check for upper-bound filter guard `j < rhs` or `int_to_float(j) < rhs`
        //    (either bare or as the outer condition of `Choose(cmp, rest, $no)`).
        let lifted_filter = enodes
            .get(filter.id.0 as usize)
            .copied()
            .flatten()
            .map(|sh| lift_shape_enode(&mut theory.uf.slots, filter.map, sh));
        let (cmp_term, rest_filter) = match lifted_filter {
            Some(TermEnode::Binary(Name::Less, _, _)) => (Some(filter), none),
            Some(TermEnode::Choose(c, rest, f_else)) if theory.find(f_else) == no => {
                let cc = theory.find(c);
                let cre = theory.find(rest);
                if matches!(
                    enodes
                        .get(cc.id.0 as usize)
                        .copied()
                        .flatten()
                        .map(|sh| sh.node),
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
            && let Some(ct_shape) = enodes.get(ct.id.0 as usize).copied().flatten()
            && let TermEnode::Binary(Name::Less, raw_lhs, raw_rhs) =
                lift_shape_enode(&mut theory.uf.slots, ct.map, ct_shape)
        {
            let lhs = theory.find(raw_lhs);
            let rhs = theory.find(raw_rhs);
            let m_rhs = meta.get(rhs.id.0 as usize).copied().unwrap_or_default();
            let lo_w = m_start.bounds.whole();
            let hi_w = m_end.bounds.whole();
            let exact_f32_range = lo_w.min >= -16_777_216.0 && hi_w.max <= 16_777_216.0;
            let is_int_guard = lhs == j;
            let is_float_guard = exact_f32_range
                && enodes
                    .get(lhs.id.0 as usize)
                    .copied()
                    .flatten()
                    .is_some_and(|sh| {
                        matches!(
                            lift_shape_enode(&mut theory.uf.slots, lhs.map, sh),
                            TermEnode::Unary(Name::IntToFloat, inner) if theory.find(inner) == j
                        )
                    });
            if (is_int_guard || is_float_guard) && !theory.uf.slots.contains_value(rhs.map, s) {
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
                        new_end = theory.make_binary(Name::Min, end, n_term);
                        new_end_bounds = m_end.bounds.min_band(Band::datum(&Value::Int(n)));
                    }
                    new_filter = rest_filter;
                } else if is_int_guard && m_rhs.ty == TY_INT && m_rhs.min_stage < 4 {
                    new_end = theory.make_binary(Name::Min, end, rhs);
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
            enodes
                .get(body.id.0 as usize)
                .copied()
                .flatten()
                .map(|sh| sh.node),
            Some(TermEnode::Tap(..) | TermEnode::TapSig(..))
        );
        let collapse_to_start = width <= 1
            && !matches!(op, Name::Table | Name::RunningSum)
            && !is_tap
            && (theory.uf.slots.contains_value(body.map, s)
                || theory.uf.slots.contains_value(new_filter.map, s));

        let index_changed = new_end != end || new_shared != shared;
        if !index_changed && new_filter == filter && !collapse_to_start {
            continue;
        }

        let k = if index_changed {
            theory.make_index(s, start, new_end, new_shared, limit)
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
                list_shapes: &list_shapes,
                from: j,
                from_slot: s,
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

        let before_folds = theory.fold_.len();
        let new_fold = theory.make_fold(op, s, k, final_body, final_filter, default);
        let canon_new = theory.find(new_fold);
        let fold_added = theory.fold_.len() > before_folds;
        if canon_new != fold_t {
            theory.union(fold_t, canon_new);
            changed = true;
        }
        if fold_added {
            changed = true;
        }
        if subsume_old {
            theory.subsume_fold((op, s, raw_j, raw_body, raw_filter, raw_default));
        }
    }

    changed
}

/// Custom `oatlog` rule entrypoint for the `loops` ruleset.
pub(crate) fn run_loops_rule(
    theory: &mut Theory,
    _since: TimeStamp,
    interner: &mut SearchInterner,
) {
    if theory.fold_.len() == 0 {
        return;
    }
    let key = (theory.fold_.len(), theory.uf.term_.total_uprooted());
    let first = interner.take_loops_first_run();
    if !first && key == interner.loops_last_check() {
        return;
    }
    let changed = tighten_loops(theory, interner, interner.strip_width(), first);
    if !changed {
        interner.set_loops_last_check(key);
    }
}

/// Custom `oatlog` rule entrypoint for the `black_scans` ruleset.
///
/// Eliminates any `ScanSig($sig_black, dir, decay, body)` rows by substituting
/// `Neighbor -> $black` along `:best` via `subst_best_term`, unioning with
/// `black * decay + body'`, and subsuming the black `ScanSig`.
pub(crate) fn run_black_scans_rule(
    theory: &mut Theory,
    _since: TimeStamp,
    _interner: &mut SearchInterner,
) {
    let sig_black = theory.uf.signal_.find_imm(theory.global_sig_black());
    let mut black_scans = Vec::new();
    for (sig, dir, decay, body, out) in theory.scan_sig_.iter_all() {
        if theory.uf.signal_.find_imm(sig) == sig_black {
            black_scans.push((sig, dir, decay, body, out));
        }
    }
    if black_scans.is_empty() {
        return;
    }
    let black = theory.global_black();
    let raw_neighbors: Vec<Applied<Term>> = theory.neighbor_.iter_all().map(|(_, t)| t).collect();
    let neighbor_subs: Vec<(Applied<Term>, Applied<Term>)> = raw_neighbors
        .into_iter()
        .map(|t| (theory.find(t), black))
        .collect();
    for (sig, dir, raw_decay, raw_body, raw_out) in black_scans {
        let decay = theory.find(raw_decay);
        let body = theory.find(raw_body);
        let out = theory.find(raw_out);
        let body_sub = theory.subst_best_term(body, &neighbor_subs);
        let prod = theory.make_binary(Name::Multiply, black, decay);
        let sum = theory.make_binary(Name::Add, prod, body_sub);
        theory.union(out, sum);
        theory.subsume_scan_sig((sig, dir, raw_decay, raw_body));
    }
}
