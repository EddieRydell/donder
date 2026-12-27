//! Bellman-Ford e-graph extraction with per-root VM-kernel fusion-credited DAG refinement.
use super::Name;
use donder_esat::{
    engine::{self as esat_engine, Eclass, Enode, Env, Term, Theory},
    runtime::Relation,
};
use std::collections::HashMap;

pub(super) enum OpaqueNode {
    Switch(Term, Vec<Term>),
    Items(Vec<Term>),
    Pick(Term, Vec<Term>),
}

pub(super) fn term_of(e: Eclass) -> Term {
    match e {
        Eclass::Term(t) => t,
        Eclass::Env(_) => unreachable!("expected Term eclass"),
    }
}

pub(super) fn env_of(e: Eclass) -> Env {
    match e {
        Eclass::Env(v) => v,
        Eclass::Term(_) => unreachable!("expected Env eclass"),
    }
}

fn enode_head_cost(node: Enode, stage: i64) -> u128 {
    let w = donder_esat::stage_weight(stage.clamp(0, 4) as u8);
    match node {
        Enode::Absent() | Enode::Index(..) => 0,
        Enode::Unary(op, _) | Enode::Binary(op, _, _) | Enode::Ternary(op, _, _, _) => {
            w * donder_esat::op_weight(Name::at(op))
        }
        _ => w,
    }
}

fn for_each_enode_child(node: Enode, opaque_nodes: &[OpaqueNode], mut f: impl FnMut(Term)) {
    match node {
        Enode::Absent()
        | Enode::Const(_)
        | Enode::Param(_, _)
        | Enode::Integral(_, _)
        | Enode::Context(_)
        | Enode::Neighbor(_) => {}
        Enode::Unary(_, a) | Enode::Read(_, _, _, a) => f(term_of(a)),
        Enode::Binary(_, a, b) | Enode::Index(_, _, a, b, _, _) | Enode::Scan(_, _, _, a, b) => {
            f(term_of(a));
            f(term_of(b));
        }
        Enode::Ternary(_, a, b, c) | Enode::Choose(a, b, c) => {
            f(term_of(a));
            f(term_of(b));
            f(term_of(c));
        }
        Enode::Quaternary(_, a, b, c, d) | Enode::Fold(_, a, b, c, d) => {
            f(term_of(a));
            f(term_of(b));
            f(term_of(c));
            f(term_of(d));
        }
        // Tap skips its index child in cost accounting.
        Enode::Tap(_, _, _, _idx, w, sh, val) => {
            f(term_of(w));
            f(term_of(sh));
            f(term_of(val));
        }
        Enode::Opaque(idx) => match &opaque_nodes[idx as usize] {
            OpaqueNode::Switch(x, xs) | OpaqueNode::Pick(x, xs) => {
                f(*x);
                for &child in xs {
                    f(child);
                }
            }
            OpaqueNode::Items(xs) => {
                for &child in xs {
                    f(child);
                }
            }
        },
        _ => {}
    }
}

fn enode_is_synthetic(node: Enode, initial_term_count: u32) -> bool {
    let syn = |e: Eclass| term_of(e).0 >= initial_term_count;
    match node {
        Enode::Unary(_, a) | Enode::Read(_, _, _, a) => syn(a),
        Enode::Binary(_, a, b) | Enode::Index(_, _, a, b, _, _) | Enode::Scan(_, _, _, a, b) => {
            syn(a) || syn(b)
        }
        Enode::Ternary(_, a, b, c) | Enode::Choose(a, b, c) => syn(a) || syn(b) || syn(c),
        Enode::Quaternary(_, a, b, c, d)
        | Enode::Fold(_, a, b, c, d)
        | Enode::Tap(_, _, _, a, b, c, d) => syn(a) || syn(b) || syn(c) || syn(d),
        _ => false,
    }
}

pub(super) struct DagScratch {
    visited: Vec<bool>,
    use_count: Vec<u32>,
    credited: Vec<bool>,
    chosen: Vec<Option<Enode>>,
    touched: Vec<Term>,
    stack: Vec<Term>,
}

impl DagScratch {
    pub(super) fn new(best: &[Option<(u128, Enode)>]) -> Self {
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
    pub(super) best: Vec<Option<(u128, Enode)>>,
    min_stage: Vec<i64>,
    is_float: Vec<bool>,
    candidates: Vec<Vec<Enode>>,
    has_multi_choice: bool,
    initial_term_count: u32,
}

impl ExtractionState {
    #[inline(always)]
    fn is_leaf_enode(node: Enode) -> bool {
        matches!(
            node,
            Enode::Absent()
                | Enode::Const(_)
                | Enode::Param(_, _)
                | Enode::Integral(_, _)
                | Enode::Context(_)
                | Enode::Neighbor(_)
        )
    }

    #[inline(always)]
    fn is_zero_const(chosen: &[Option<Enode>], t: Term) -> bool {
        matches!(chosen[t.0 as usize], Some(Enode::Const(d)) if d == esat_engine::DATUM_ZERO)
    }

    #[inline(always)]
    fn is_one_const(chosen: &[Option<Enode>], t: Term) -> bool {
        matches!(chosen[t.0 as usize], Some(Enode::Const(d)) if d == esat_engine::DATUM_ONE)
    }

    #[inline(always)]
    fn is_square_distance(chosen: &[Option<Enode>], min_stage: &[i64], t: Term) -> bool {
        let Some(Enode::Binary(op, l, r)) = chosen[t.0 as usize] else {
            return false;
        };
        if Name::at(op) != Name::Add {
            return false;
        }
        let is_sq_diff = |side: Term| -> bool {
            let Some(Enode::Binary(mop, a, b)) = chosen[side.0 as usize] else {
                return false;
            };
            if Name::at(mop) != Name::Multiply || a != b {
                return false;
            }
            let Some(Enode::Binary(sop, p, c)) = chosen[term_of(a).0 as usize] else {
                return false;
            };
            Name::at(sop) == Name::Subtract
                && min_stage[term_of(p).0 as usize] == 4
                && min_stage[term_of(c).0 as usize] < 4
        };
        is_sq_diff(term_of(l)) && is_sq_diff(term_of(r))
    }

    #[inline(always)]
    fn is_disk_predicate(&self, chosen: &[Option<Enode>], f: Term) -> bool {
        let Some(Enode::Binary(op, a, b)) = chosen[f.0 as usize] else {
            return false;
        };
        let (d, r) = match Name::at(op) {
            Name::Less | Name::LessEqual => (term_of(a), term_of(b)),
            Name::Greater | Name::GreaterEqual => (term_of(b), term_of(a)),
            _ => return false,
        };
        self.min_stage[r.0 as usize] < 4 && Self::is_square_distance(chosen, &self.min_stage, d)
    }

    #[inline(always)]
    fn is_disk_filter(&self, chosen: &[Option<Enode>], mut f: Term) -> bool {
        for _ in 0..4 {
            if self.is_disk_predicate(chosen, f) {
                return true;
            }
            if let Some(Enode::Choose(c, a, b)) = chosen[f.0 as usize]
                && matches!(chosen[term_of(b).0 as usize], Some(Enode::Const(d)) if d == esat_engine::DATUM_NO)
            {
                let ct = term_of(c);
                if self.is_disk_predicate(chosen, ct) {
                    return true;
                }
                if self.min_stage[ct.0 as usize] < 4 {
                    f = term_of(a);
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
        let uniform_mul = |node: Enode| -> bool {
            if let Enode::Binary(op, a, b) = node
                && Name::at(op) == Name::Multiply
            {
                let sa = self.min_stage[term_of(a).0 as usize];
                let sb = self.min_stage[term_of(b).0 as usize];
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
                Enode::Binary(op, l, r) if st == 4 && self.is_float[ti] => {
                    let name = Name::at(op);
                    let lt = term_of(l);
                    let rt = term_of(r);
                    // 1. Pair / square_distance: Add(Mul(x, a), Mul(y, b)).
                    if name == Name::Add
                        && lt != rt
                        && can_absorb(scratch, lt, 4)
                        && can_absorb(scratch, rt, 4)
                        && let (
                            Some(ln @ Enode::Binary(lop, x, a)),
                            Some(rn @ Enode::Binary(rop, y, b)),
                        ) = (scratch.chosen[lt.0 as usize], scratch.chosen[rt.0 as usize])
                        && Name::at(lop) == Name::Multiply
                        && Name::at(rop) == Name::Multiply
                    {
                        scratch.credited[lt.0 as usize] = true;
                        scratch.credited[rt.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(ln, 4))
                            .saturating_add(enode_head_cost(rn, 4));
                        let xt = term_of(x);
                        let yt = term_of(y);
                        if xt == term_of(a)
                            && yt == term_of(b)
                            && xt != yt
                            && scratch.use_count[xt.0 as usize] == 2
                            && scratch.use_count[yt.0 as usize] == 2
                            && !scratch.credited[xt.0 as usize]
                            && !scratch.credited[yt.0 as usize]
                            && self.min_stage[xt.0 as usize] == 4
                            && self.min_stage[yt.0 as usize] == 4
                            && let (
                                Some(xn @ Enode::Binary(xop, _, _)),
                                Some(yn @ Enode::Binary(yop, _, _)),
                            ) = (scratch.chosen[xt.0 as usize], scratch.chosen[yt.0 as usize])
                            && Name::at(xop) == Name::Subtract
                            && Name::at(yop) == Name::Subtract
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
                    if matches!(name, Name::Add | Name::Subtract)
                        && can_absorb(scratch, lt, 4)
                        && let Some(ln) = scratch.chosen[lt.0 as usize]
                        && uniform_mul(ln)
                    {
                        scratch.credited[lt.0 as usize] = true;
                        credit = credit.saturating_add(enode_head_cost(ln, 4));
                    } else if name == Name::Add
                        && can_absorb(scratch, rt, 4)
                        && let Some(rn) = scratch.chosen[rt.0 as usize]
                        && uniform_mul(rn)
                    {
                        scratch.credited[rt.0 as usize] = true;
                        credit = credit.saturating_add(enode_head_cost(rn, 4));
                    }
                }
                Enode::Binary(op, sample, w) if Name::at(op) == Name::Multiply => {
                    let st_t = term_of(sample);
                    let wt = term_of(w);
                    if can_absorb(scratch, st_t, st)
                        && can_absorb(scratch, wt, st)
                        && let Some(sn @ Enode::Binary(sop, _, _)) = scratch.chosen[st_t.0 as usize]
                        && Name::at(sop) == Name::GradientSample
                        && let Some(wn @ Enode::Ternary(wop, _, lo, hi)) =
                            scratch.chosen[wt.0 as usize]
                        && Name::at(wop) == Name::Clamp
                        && Self::is_zero_const(&scratch.chosen, term_of(lo))
                        && Self::is_one_const(&scratch.chosen, term_of(hi))
                    {
                        scratch.credited[st_t.0 as usize] = true;
                        scratch.credited[wt.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(sn, st))
                            .saturating_add(enode_head_cost(wn, st));
                    }
                }
                Enode::Ternary(op, h, s, v) if Name::at(op) == Name::Hsv => {
                    let ht = term_of(h);
                    let st_t = term_of(s);
                    let vt = term_of(v);
                    if can_absorb(scratch, st_t, st)
                        && can_absorb(scratch, vt, st)
                        && let (Some(sn @ Enode::Unary(sop, c1)), Some(vn @ Enode::Unary(vop, c2))) = (
                            scratch.chosen[st_t.0 as usize],
                            scratch.chosen[vt.0 as usize],
                        )
                        && Name::at(sop) == Name::Saturation
                        && Name::at(vop) == Name::Intensity
                        && c1 == c2
                    {
                        scratch.credited[st_t.0 as usize] = true;
                        scratch.credited[vt.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(sn, st))
                            .saturating_add(enode_head_cost(vn, st));
                        if can_absorb(scratch, ht, st)
                            && let Some(hn @ Enode::Binary(hop, ha, hb)) =
                                scratch.chosen[ht.0 as usize]
                            && Name::at(hop) == Name::Add
                        {
                            for side in [term_of(ha), term_of(hb)] {
                                if can_absorb(scratch, side, st)
                                    && let Some(on @ Enode::Unary(oop, oc)) =
                                        scratch.chosen[side.0 as usize]
                                    && Name::at(oop) == Name::Hue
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
                Enode::Ternary(op, a, b, _) if Name::at(op) == Name::Mix => {
                    for side in [term_of(b), term_of(a)] {
                        if can_absorb(scratch, side, st)
                            && let Some(rn @ Enode::Ternary(rop, r, g, bl)) =
                                scratch.chosen[side.0 as usize]
                            && Name::at(rop) == Name::Rgb
                            && r == g
                            && g == bl
                        {
                            scratch.credited[side.0 as usize] = true;
                            credit = credit.saturating_add(enode_head_cost(rn, st));
                            break;
                        }
                    }
                }
                Enode::Fold(op, j, body, f, _)
                    if matches!(
                        Name::at(op),
                        Name::Sum | Name::Min | Name::Max | Name::First | Name::Last
                    ) =>
                {
                    if self.is_disk_filter(&scratch.chosen, term_of(f)) {
                        credit = credit.saturating_add(2048);
                    }
                    if matches!(Name::at(op), Name::Sum | Name::Max) {
                        let jt = term_of(j);
                        let bt = term_of(body);
                        let is_stencil_body = match scratch.chosen[bt.0 as usize] {
                            Some(Enode::Read(_, _, _, rj)) => term_of(rj) == jt,
                            Some(Enode::Binary(bop, x, y)) if Name::at(bop) == Name::Multiply => {
                                matches!(
                                    scratch.chosen[term_of(x).0 as usize],
                                    Some(Enode::Read(_, _, _, rj)) if term_of(rj) == jt
                                ) && self.min_stage[term_of(y).0 as usize] < 4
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

    fn dag_cost(
        &self,
        root: Term,
        opaque_nodes: &[OpaqueNode],
        scratch: &mut DagScratch,
    ) -> Option<u128> {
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
            for_each_enode_child(node, opaque_nodes, |c| {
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
        start_node: Enode,
        target: Term,
        opaque_nodes: &[OpaqueNode],
        scratch: &mut DagScratch,
    ) -> bool {
        scratch.reset();
        for_each_enode_child(start_node, opaque_nodes, |c| scratch.stack.push(c));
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
                for_each_enode_child(node, opaque_nodes, |c| {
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
        root: Term,
        opaque_nodes: &[OpaqueNode],
        scratch: &mut DagScratch,
    ) -> HashMap<Term, Enode> {
        let mut overrides: HashMap<Term, Enode> = HashMap::new();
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
                for_each_enode_child(node, opaque_nodes, |c| {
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

        let Some(mut cur_cost) = self.dag_cost(root, opaque_nodes, scratch) else {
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
                    for_each_enode_child(node, opaque_nodes, |c| {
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
                    enode_is_synthetic(prev_node, self.initial_term_count),
                    prev_node,
                );

                for &alt in &self.candidates[ti] {
                    if alt == prev_node {
                        continue;
                    }
                    if self.reaches(alt, t, opaque_nodes, scratch) {
                        continue;
                    }
                    scratch.chosen[ti] = Some(alt);
                    if let Some(alt_cost) = self.dag_cost(root, opaque_nodes, scratch) {
                        let key = (
                            alt_cost,
                            enode_is_synthetic(alt, self.initial_term_count),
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
pub(super) fn prepare_extraction(
    theory: &Theory,
    opaque_nodes: &[OpaqueNode],
    initial_term_count: u32,
) -> ExtractionState {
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

    let mut raw_enodes = Vec::new();
    theory.serialize(&mut raw_enodes);

    let mut enodes: Vec<(Enode, Term)> = Vec::with_capacity(raw_enodes.len());
    let mut candidates: Vec<Vec<Enode>> = vec![Vec::new(); num_terms];
    for (node, ec) in raw_enodes {
        let Eclass::Term(t) = ec else {
            continue;
        };
        if matches!(node, Enode::Raised(..)) {
            continue;
        }
        candidates[t.0 as usize].push(node);
        enodes.push((node, t));
    }

    let mut best: Vec<Option<(u128, bool, Enode)>> = vec![None; num_terms];
    let mut seen_children: Vec<Term> = Vec::with_capacity(8);

    loop {
        let mut changed = false;
        for &(node, t) in &enodes {
            let head_cost = enode_head_cost(node, min_stage[t.0 as usize]);

            seen_children.clear();
            let mut sum = Some(head_cost);
            for_each_enode_child(node, opaque_nodes, |c| {
                if !seen_children.contains(&c) {
                    seen_children.push(c);
                    sum = sum
                        .zip(best[c.0 as usize].map(|(cost, _, _)| cost))
                        .map(|(acc, cc)| acc.saturating_add(cc));
                }
            });

            let Some(cost) = sum else {
                continue;
            };
            let syn = enode_is_synthetic(node, initial_term_count);
            let slot = &mut best[t.0 as usize];
            let better = match *slot {
                None => true,
                Some((cur_cost, cur_syn, cur_node)) => {
                    (cost, syn, node) < (cur_cost, cur_syn, cur_node)
                }
            };
            if better {
                *slot = Some((cost, syn, node));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let best = best
        .into_iter()
        .map(|slot| slot.map(|(cost, _, node)| (cost, node)))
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
