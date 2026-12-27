//! Bellman-Ford e-graph extraction with per-root VM-kernel fusion-credited DAG refinement.
use super::Name;
use donder_esat::{
    engine::{self as esat_engine, Term, TermEnode, Theory},
    runtime::{Relation, extract_bellman_ford},
};
use std::collections::HashMap;

fn enode_head_cost(node: TermEnode, stage: i64) -> u128 {
    let w = donder_esat::stage_weight(stage.clamp(0, 4) as u8);
    match node {
        TermEnode::Absent() | TermEnode::Index(..) => 0,
        TermEnode::Unary(op, _) | TermEnode::Binary(op, _, _) | TermEnode::Ternary(op, _, _, _) => {
            w * donder_esat::op_weight(op)
        }
        _ => w,
    }
}

fn for_each_enode_child(theory: &Theory, node: TermEnode, mut f: impl FnMut(Term)) {
    match node {
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(_, _)
        | TermEnode::Integral(_, _)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => {}
        TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) => f(a),
        TermEnode::Binary(_, a, b)
        | TermEnode::Index(_, _, a, b, _, _)
        | TermEnode::Scan(_, _, _, a, b) => {
            f(a);
            f(b);
        }
        TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
            f(a);
            f(b);
            f(c);
        }
        TermEnode::Quaternary(_, a, b, c, d) | TermEnode::Fold(_, a, b, c, d) => {
            f(a);
            f(b);
            f(c);
            f(d);
        }
        // Tap skips its index child in cost accounting.
        TermEnode::Tap(_, _, _, _idx, w, sh, val) => {
            f(w);
            f(sh);
            f(val);
        }
        TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
            f(x);
            for &child in theory.get_term_vec(xs) {
                f(child);
            }
        }
        TermEnode::Items(xs) => {
            for &child in theory.get_term_vec(xs) {
                f(child);
            }
        }
    }
}

fn enode_is_synthetic(theory: &Theory, node: TermEnode, initial_term_count: u32) -> bool {
    let syn = |t: Term| t.0 >= initial_term_count;
    match node {
        TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) => syn(a),
        TermEnode::Binary(_, a, b)
        | TermEnode::Index(_, _, a, b, _, _)
        | TermEnode::Scan(_, _, _, a, b) => syn(a) || syn(b),
        TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => syn(a) || syn(b) || syn(c),
        TermEnode::Quaternary(_, a, b, c, d)
        | TermEnode::Fold(_, a, b, c, d)
        | TermEnode::Tap(_, _, _, a, b, c, d) => syn(a) || syn(b) || syn(c) || syn(d),
        TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
            syn(x) || theory.get_term_vec(xs).iter().any(|&c| syn(c))
        }
        TermEnode::Items(xs) => theory.get_term_vec(xs).iter().any(|&c| syn(c)),
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(_, _)
        | TermEnode::Integral(_, _)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => false,
    }
}

pub(super) struct DagScratch {
    visited: Vec<bool>,
    use_count: Vec<u32>,
    credited: Vec<bool>,
    chosen: Vec<Option<TermEnode>>,
    touched: Vec<Term>,
    stack: Vec<Term>,
}

impl DagScratch {
    pub(super) fn new(best: &[Option<(u128, TermEnode)>]) -> Self {
        let len = best.len();
        Self {
            visited: vec![false; len],
            use_count: vec![0; len],
            credited: vec![false; len],
            chosen: best.iter().map(|slot| slot.map(|(_, node)| node)).collect(),
            touched: Vec::new(),
            stack: Vec::new(),
        }
    }

    fn reset(&mut self) {
        for &t in &self.touched {
            let idx = t.0 as usize;
            self.visited[idx] = false;
            self.use_count[idx] = 0;
            self.credited[idx] = false;
        }
        self.touched.clear();
        self.stack.clear();
    }
}

pub(super) struct ExtractionState {
    pub(super) best: Vec<Option<(u128, TermEnode)>>,
    min_stage: Vec<i64>,
    is_float: Vec<bool>,
    candidates: Vec<Vec<TermEnode>>,
    has_multi_choice: bool,
    initial_term_count: u32,
}

impl ExtractionState {
    #[inline(always)]
    fn is_leaf_enode(node: TermEnode) -> bool {
        matches!(
            node,
            TermEnode::Absent()
                | TermEnode::Const(_)
                | TermEnode::Param(_, _)
                | TermEnode::Integral(_, _)
                | TermEnode::Context(_)
                | TermEnode::Neighbor(_)
        )
    }

    #[inline(always)]
    fn is_zero_const(chosen: &[Option<TermEnode>], t: Term) -> bool {
        matches!(chosen[t.0 as usize], Some(TermEnode::Const(d)) if d == esat_engine::DATUM_ZERO)
    }

    #[inline(always)]
    fn is_one_const(chosen: &[Option<TermEnode>], t: Term) -> bool {
        matches!(chosen[t.0 as usize], Some(TermEnode::Const(d)) if d == esat_engine::DATUM_ONE)
    }

    #[inline(always)]
    fn is_square_distance(chosen: &[Option<TermEnode>], min_stage: &[i64], t: Term) -> bool {
        let Some(TermEnode::Binary(op, l, r)) = chosen[t.0 as usize] else {
            return false;
        };
        if op != Name::Add {
            return false;
        }
        let is_sq_diff = |side: Term| -> bool {
            let Some(TermEnode::Binary(mop, a, b)) = chosen[side.0 as usize] else {
                return false;
            };
            if mop != Name::Multiply || a != b {
                return false;
            }
            let Some(TermEnode::Binary(sop, p, c)) = chosen[a.0 as usize] else {
                return false;
            };
            sop == Name::Subtract && min_stage[p.0 as usize] == 4 && min_stage[c.0 as usize] < 4
        };
        is_sq_diff(l) && is_sq_diff(r)
    }

    #[inline(always)]
    fn is_disk_predicate(&self, chosen: &[Option<TermEnode>], f: Term) -> bool {
        let Some(TermEnode::Binary(op, a, b)) = chosen[f.0 as usize] else {
            return false;
        };
        let (d, r) = match op {
            Name::Less | Name::LessEqual => (a, b),
            Name::Greater | Name::GreaterEqual => (b, a),
            _ => return false,
        };
        self.min_stage[r.0 as usize] < 4 && Self::is_square_distance(chosen, &self.min_stage, d)
    }

    #[inline(always)]
    fn is_disk_filter(&self, chosen: &[Option<TermEnode>], mut f: Term) -> bool {
        for _ in 0..4 {
            if self.is_disk_predicate(chosen, f) {
                return true;
            }
            if let Some(TermEnode::Choose(c, a, b)) = chosen[f.0 as usize]
                && matches!(chosen[b.0 as usize], Some(TermEnode::Const(d)) if d == esat_engine::DATUM_NO)
            {
                if self.is_disk_predicate(chosen, c) {
                    return true;
                }
                if self.min_stage[c.0 as usize] < 4 {
                    f = a;
                    continue;
                }
            }
            break;
        }
        false
    }

    /// Credit single-use intermediates absorbed by compound VM kernels
    /// (`vm/kernel.rs`: `Pair` / `square_distance`, `ScaledSum`, `Gradient`,
    /// `Recolor` + `hue_shift`, broadcast `Mix`, and `I::Disk` spatial culling).
    fn fusion_credit(&self, scratch: &mut DagScratch) -> u128 {
        let mut credit = 0u128;
        let can_absorb = |scratch: &DagScratch, child: Term, stage: i64| -> bool {
            let ci = child.0 as usize;
            !scratch.credited[ci] && scratch.use_count[ci] == 1 && self.min_stage[ci] == stage
        };
        let uniform_mul = |node: TermEnode| -> bool {
            if let TermEnode::Binary(op, a, b) = node
                && op == Name::Multiply
            {
                let sa = self.min_stage[a.0 as usize];
                let sb = self.min_stage[b.0 as usize];
                (sa == 4 && sb < 4) || (sb == 4 && sa < 4)
            } else {
                false
            }
        };

        for idx_pos in 0..scratch.touched.len() {
            let t = scratch.touched[idx_pos];
            let ti = t.0 as usize;
            if scratch.credited[ti] {
                continue;
            }
            let Some(node) = scratch.chosen[ti] else {
                continue;
            };
            let st = self.min_stage[ti];

            match node {
                TermEnode::Binary(op, lt, rt) if st == 4 && self.is_float[ti] => {
                    // 1. Pair / square_distance: Add(Mul(x, a), Mul(y, b)).
                    if op == Name::Add
                        && lt != rt
                        && can_absorb(scratch, lt, 4)
                        && can_absorb(scratch, rt, 4)
                        && let (
                            Some(ln @ TermEnode::Binary(lop, xt, a)),
                            Some(rn @ TermEnode::Binary(rop, yt, b)),
                        ) = (scratch.chosen[lt.0 as usize], scratch.chosen[rt.0 as usize])
                        && lop == Name::Multiply
                        && rop == Name::Multiply
                    {
                        scratch.credited[lt.0 as usize] = true;
                        scratch.credited[rt.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(ln, 4))
                            .saturating_add(enode_head_cost(rn, 4));
                        if xt == a
                            && yt == b
                            && xt != yt
                            && scratch.use_count[xt.0 as usize] == 2
                            && scratch.use_count[yt.0 as usize] == 2
                            && !scratch.credited[xt.0 as usize]
                            && !scratch.credited[yt.0 as usize]
                            && self.min_stage[xt.0 as usize] == 4
                            && self.min_stage[yt.0 as usize] == 4
                            && let (
                                Some(xn @ TermEnode::Binary(xop, _, _)),
                                Some(yn @ TermEnode::Binary(yop, _, _)),
                            ) = (scratch.chosen[xt.0 as usize], scratch.chosen[yt.0 as usize])
                            && xop == Name::Subtract
                            && yop == Name::Subtract
                        {
                            scratch.credited[xt.0 as usize] = true;
                            scratch.credited[yt.0 as usize] = true;
                            credit = credit
                                .saturating_add(enode_head_cost(xn, 4))
                                .saturating_add(enode_head_cost(yn, 4));
                        }
                        continue;
                    }
                    // 2. ScaledSum: Add(Mul(x, a), y), Sub(Mul(x, a), y), Add(y, Mul(x, a)).
                    if matches!(op, Name::Add | Name::Subtract)
                        && can_absorb(scratch, lt, 4)
                        && let Some(ln) = scratch.chosen[lt.0 as usize]
                        && uniform_mul(ln)
                    {
                        scratch.credited[lt.0 as usize] = true;
                        credit = credit.saturating_add(enode_head_cost(ln, 4));
                    } else if op == Name::Add
                        && can_absorb(scratch, rt, 4)
                        && let Some(rn) = scratch.chosen[rt.0 as usize]
                        && uniform_mul(rn)
                    {
                        scratch.credited[rt.0 as usize] = true;
                        credit = credit.saturating_add(enode_head_cost(rn, 4));
                    }
                }
                TermEnode::Binary(Name::Multiply, st_t, wt) => {
                    if can_absorb(scratch, st_t, st)
                        && can_absorb(scratch, wt, st)
                        && let Some(sn @ TermEnode::Binary(sop, _, _)) =
                            scratch.chosen[st_t.0 as usize]
                        && sop == Name::GradientSample
                        && let Some(wn @ TermEnode::Ternary(wop, _, lo, hi)) =
                            scratch.chosen[wt.0 as usize]
                        && wop == Name::Clamp
                        && Self::is_zero_const(&scratch.chosen, lo)
                        && Self::is_one_const(&scratch.chosen, hi)
                    {
                        scratch.credited[st_t.0 as usize] = true;
                        scratch.credited[wt.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(sn, st))
                            .saturating_add(enode_head_cost(wn, st));
                    }
                }
                TermEnode::Ternary(Name::Hsv, ht, st_t, vt) => {
                    if can_absorb(scratch, st_t, st)
                        && can_absorb(scratch, vt, st)
                        && let (
                            Some(sn @ TermEnode::Unary(sop, c1)),
                            Some(vn @ TermEnode::Unary(vop, c2)),
                        ) = (
                            scratch.chosen[st_t.0 as usize],
                            scratch.chosen[vt.0 as usize],
                        )
                        && sop == Name::Saturation
                        && vop == Name::Intensity
                        && c1 == c2
                    {
                        scratch.credited[st_t.0 as usize] = true;
                        scratch.credited[vt.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(sn, st))
                            .saturating_add(enode_head_cost(vn, st));
                        if can_absorb(scratch, ht, st)
                            && let Some(hn @ TermEnode::Binary(hop, ha, hb)) =
                                scratch.chosen[ht.0 as usize]
                            && hop == Name::Add
                        {
                            for side in [ha, hb] {
                                if can_absorb(scratch, side, st)
                                    && let Some(on @ TermEnode::Unary(oop, oc)) =
                                        scratch.chosen[side.0 as usize]
                                    && oop == Name::Hue
                                    && oc == c1
                                {
                                    scratch.credited[ht.0 as usize] = true;
                                    scratch.credited[side.0 as usize] = true;
                                    credit = credit
                                        .saturating_add(enode_head_cost(hn, st))
                                        .saturating_add(enode_head_cost(on, st));
                                    break;
                                }
                            }
                        }
                    }
                }
                TermEnode::Ternary(Name::Mix, a, b, _) => {
                    for side in [b, a] {
                        if can_absorb(scratch, side, st)
                            && let Some(rn @ TermEnode::Ternary(rop, r, g, bl)) =
                                scratch.chosen[side.0 as usize]
                            && rop == Name::Rgb
                            && r == g
                            && g == bl
                        {
                            scratch.credited[side.0 as usize] = true;
                            credit = credit.saturating_add(enode_head_cost(rn, st));
                            break;
                        }
                    }
                }
                TermEnode::Fold(op, jt, bt, f, _)
                    if matches!(
                        op,
                        Name::Sum | Name::Min | Name::Max | Name::First | Name::Last
                    ) =>
                {
                    if self.is_disk_filter(&scratch.chosen, f) {
                        credit = credit.saturating_add(2048);
                    }
                    if matches!(op, Name::Sum | Name::Max) {
                        let is_stencil_body = match scratch.chosen[bt.0 as usize] {
                            Some(TermEnode::Read(_, _, _, rj)) => rj == jt,
                            Some(TermEnode::Binary(Name::Multiply, x, y)) => {
                                matches!(
                                    scratch.chosen[x.0 as usize],
                                    Some(TermEnode::Read(_, _, _, rj)) if rj == jt
                                ) && self.min_stage[y.0 as usize] < 4
                            }
                            _ => false,
                        };
                        if is_stencil_body {
                            credit = credit.saturating_add(1024);
                        }
                    }
                }
                _ => {}
            }
        }
        credit
    }

    fn dag_cost(&self, theory: &Theory, root: Term, scratch: &mut DagScratch) -> Option<u128> {
        scratch.reset();
        let root_idx = root.0 as usize;
        scratch.visited[root_idx] = true;
        scratch.touched.push(root);
        scratch.stack.push(root);
        let mut total = 0u128;
        let mut ok = true;
        while let Some(t) = scratch.stack.pop() {
            let idx = t.0 as usize;
            let Some(node) = scratch.chosen[idx] else {
                ok = false;
                break;
            };
            total = total.saturating_add(enode_head_cost(node, self.min_stage[idx]));
            for_each_enode_child(theory, node, |c| {
                let ci = c.0 as usize;
                scratch.use_count[ci] += 1;
                if !scratch.visited[ci] {
                    scratch.visited[ci] = true;
                    scratch.touched.push(c);
                    scratch.stack.push(c);
                }
            });
        }
        if ok {
            total = total.saturating_sub(self.fusion_credit(scratch));
        }
        scratch.reset();
        ok.then_some(total)
    }

    fn reaches(
        &self,
        theory: &Theory,
        start_node: TermEnode,
        target: Term,
        scratch: &mut DagScratch,
    ) -> bool {
        scratch.reset();
        for_each_enode_child(theory, start_node, |c| scratch.stack.push(c));
        let mut found = false;
        while let Some(t) = scratch.stack.pop() {
            if t == target {
                found = true;
                break;
            }
            let idx = t.0 as usize;
            if scratch.visited[idx] {
                continue;
            }
            scratch.visited[idx] = true;
            scratch.touched.push(t);
            if let Some(node) = scratch.chosen[idx] {
                for_each_enode_child(theory, node, |c| {
                    if !scratch.visited[c.0 as usize] {
                        scratch.stack.push(c);
                    }
                });
            }
        }
        scratch.reset();
        found
    }

    /// Refine a single body root independently using exact deduplicated DAG cost.
    /// Returns only the e-class overrides that strictly improve the root's DAG cost.
    pub(super) fn refine_root_dag(
        &self,
        theory: &Theory,
        root: Term,
        scratch: &mut DagScratch,
    ) -> HashMap<Term, TermEnode> {
        let mut overrides: HashMap<Term, TermEnode> = HashMap::new();
        if !self.has_multi_choice {
            return overrides;
        }
        scratch.reset();

        // Check quickly if any reachable non-leaf e-class even has multiple candidate enodes.
        scratch.stack.push(root);
        let mut has_choice = false;
        while let Some(t) = scratch.stack.pop() {
            let idx = t.0 as usize;
            if scratch.visited[idx] {
                continue;
            }
            scratch.visited[idx] = true;
            scratch.touched.push(t);
            if let Some(node) = scratch.chosen[idx] {
                if self.candidates[idx].len() > 1 && !Self::is_leaf_enode(node) {
                    has_choice = true;
                }
                for_each_enode_child(theory, node, |c| {
                    if !scratch.visited[c.0 as usize] {
                        scratch.stack.push(c);
                    }
                });
            }
        }
        scratch.reset();
        if !has_choice {
            return overrides;
        }

        let Some(mut cur_cost) = self.dag_cost(theory, root, scratch) else {
            return overrides;
        };

        for _ in 0..2 {
            let mut improved = false;
            // Collect currently reachable multi-choice classes in deterministic order.
            scratch.stack.push(root);
            while let Some(t) = scratch.stack.pop() {
                let idx = t.0 as usize;
                if scratch.visited[idx] {
                    continue;
                }
                scratch.visited[idx] = true;
                scratch.touched.push(t);
                if let Some(node) = scratch.chosen[idx] {
                    for_each_enode_child(theory, node, |c| {
                        if !scratch.visited[c.0 as usize] {
                            scratch.stack.push(c);
                        }
                    });
                }
            }
            let mut choice_classes: Vec<Term> = scratch
                .touched
                .iter()
                .copied()
                .filter(|&t| {
                    let ti = t.0 as usize;
                    self.candidates[ti].len() > 1
                        && scratch.chosen[ti].is_some_and(|n| !Self::is_leaf_enode(n))
                })
                .collect();
            scratch.reset();
            choice_classes.sort_unstable_by_key(|t| t.0);

            for t in choice_classes {
                let ti = t.0 as usize;
                let Some(prev_node) = scratch.chosen[ti] else {
                    continue;
                };
                let mut best_alt = prev_node;
                let mut best_key = (
                    cur_cost,
                    enode_is_synthetic(theory, prev_node, self.initial_term_count),
                    prev_node,
                );

                for &alt in &self.candidates[ti] {
                    if alt == prev_node {
                        continue;
                    }
                    if self.reaches(theory, alt, t, scratch) {
                        continue;
                    }
                    scratch.chosen[ti] = Some(alt);
                    if let Some(alt_cost) = self.dag_cost(theory, root, scratch) {
                        let key = (
                            alt_cost,
                            enode_is_synthetic(theory, alt, self.initial_term_count),
                            alt,
                        );
                        if key < best_key {
                            best_key = key;
                            best_alt = alt;
                        }
                    }
                }

                scratch.chosen[ti] = Some(best_alt);
                if best_alt != prev_node {
                    if self.best[ti].is_some_and(|(_, b)| b == best_alt) {
                        overrides.remove(&t);
                    } else {
                        overrides.insert(t, best_alt);
                    }
                    cur_cost = best_key.0;
                    improved = true;
                }
            }
            if !improved {
                break;
            }
        }

        // Restore `scratch.chosen` to baseline `self.best` for the next root.
        for &t in overrides.keys() {
            let ti = t.0 as usize;
            scratch.chosen[ti] = self.best[ti].map(|(_, node)| node);
        }

        overrides
    }
}

/// Bottom-up Bellman-Ford extraction (deduplicating identical child e-classes
/// within each enode) plus per-class candidate lists for per-root DAG refinement.
pub(super) fn prepare_extraction(theory: &Theory, initial_term_count: u32) -> ExtractionState {
    let num_terms = theory.uf.term_.len();
    let mut min_stage = vec![0i64; num_terms];
    for (t, s) in theory.min_stage_.iter_all() {
        min_stage[t.0 as usize] = s;
    }
    let mut is_float = vec![false; num_terms];
    for (t, ty) in theory.ty_.iter_all() {
        if ty == esat_engine::TY_FLOAT {
            is_float[t.0 as usize] = true;
        }
    }

    let mut enodes: Vec<(TermEnode, Term)> = Vec::with_capacity(theory.term_enode_count());
    let mut candidates: Vec<Vec<TermEnode>> = vec![Vec::new(); num_terms];
    theory.for_each_term_enode(|t, node| {
        candidates[t.0 as usize].push(node);
        enodes.push((node, t));
    });

    let mut seen_children: Vec<Term> = Vec::with_capacity(8);
    let raw_best = extract_bellman_ford(num_terms, &enodes, |t, node, costs| {
        let head_cost = enode_head_cost(node, min_stage[t.0 as usize]);
        seen_children.clear();
        let mut sum = Some(head_cost);
        for_each_enode_child(theory, node, |c| {
            if !seen_children.contains(&c) {
                seen_children.push(c);
                sum = sum
                    .zip(costs[c.0 as usize])
                    .map(|(acc, (cc, _))| acc.saturating_add(cc));
            }
        });
        let cost = sum?;
        let syn = enode_is_synthetic(theory, node, initial_term_count);
        Some((cost, syn))
    });

    let best = raw_best
        .into_iter()
        .map(|slot| slot.map(|((cost, _), node)| (cost, node)))
        .collect();

    let has_multi_choice = candidates.iter().any(|c| c.len() > 1);
    ExtractionState {
        best,
        min_stage,
        is_float,
        candidates,
        has_multi_choice,
        initial_term_count,
    }
}
