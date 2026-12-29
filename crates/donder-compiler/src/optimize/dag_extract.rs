//! Bellman-Ford and 2D Pareto e-graph extraction with per-root VM-kernel
//! fusion-credited DAG refinement.
use super::Name;
use donder_esat::{
    engine::{
        self as esat_engine, ShapeEnode, Signal, Term, TermEnode, TermListEnode, Theory, TyId,
        collect_term_list_shapes, enode_has_dangling_slot, for_each_term_list_elem,
        same_lifted_term,
    },
    runtime::{
        ParetoChoice, ParetoCost2D, ParetoFrontier, Relation, SlotMapId,
        combine_pareto_children_with_scratch, extract_bellman_ford,
    },
};
use donder_language::vm::STRIP;
use std::collections::{HashMap, HashSet, VecDeque};

const FUSE_READ_SIG_PENALTY: u128 = 1u128 << 64;
const PARETO_FUSE_READ_SIG_PENALTY: u64 = 1u64 << 48;
const PARETO_K: usize = 4;

fn enode_memory_cost(node: TermEnode, stage: i64, ty: TyId) -> u64 {
    let val_bytes: u64 = match ty {
        esat_engine::TY_COLOR => 12,
        esat_engine::TY_BOOL => 1,
        esat_engine::TY_VOID => 0,
        _ => 4,
    };
    let ws_bytes = if stage == 4 {
        (val_bytes * STRIP as u64) / 4
    } else {
        val_bytes
    };
    match node {
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_)
        | TermEnode::Index(..) => 4,
        TermEnode::Tap(..) | TermEnode::TapSig(..) => 24,
        TermEnode::Switch(..) | TermEnode::Items(..) | TermEnode::Pick(..) => {
            16u64.saturating_add(ws_bytes)
        }
        TermEnode::Scan(..) | TermEnode::ScanSig(..) => 48u64.saturating_add(ws_bytes),
        TermEnode::Fold(..) => 48u64.saturating_add(ws_bytes),
        TermEnode::GuardedFold(..) => 96u64.saturating_add(ws_bytes).saturating_add(STRIP as u64),
        TermEnode::PackedFold(..) => 128u64
            .saturating_add(ws_bytes)
            .saturating_add((STRIP as u64) * 2),
        _ => 8u64.saturating_add(ws_bytes),
    }
}

fn enode_pareto_head_cost(
    theory: &Theory,
    node: TermEnode,
    stage: i64,
    ty: TyId,
    none_term: Term,
    fuse_targets: &HashSet<Signal>,
) -> ParetoCost2D {
    let primary = match node {
        TermEnode::ReadSig(sig, Name::Current, idx)
            if !fuse_targets.is_empty()
                && idx.id == none_term
                && fuse_targets.contains(&theory.uf.signal_.find_imm(sig)) =>
        {
            PARETO_FUSE_READ_SIG_PENALTY
        }
        TermEnode::GuardedFold(_, _, _, _, _, _, rank) => {
            let w = donder_esat::stage_weight(stage.clamp(0, 4) as u8) as u64;
            4096u64
                .saturating_add(w)
                .saturating_sub(512)
                .saturating_add((rank.max(0) as u64).saturating_mul(64))
        }
        TermEnode::PackedFold(..) => {
            let w = donder_esat::stage_weight(stage.clamp(0, 4) as u8) as u64;
            4096u64.saturating_add(w).saturating_sub(256)
        }
        _ => enode_head_cost(node, stage).min(u64::MAX as u128) as u64,
    };
    ParetoCost2D::new(primary, enode_memory_cost(node, stage, ty))
}

fn enode_head_cost(node: TermEnode, stage: i64) -> u128 {
    let w = donder_esat::stage_weight(stage.clamp(0, 4) as u8);
    match node {
        TermEnode::Absent() | TermEnode::Index(..) | TermEnode::Tap(..) | TermEnode::TapSig(..) => {
            0
        }
        TermEnode::Fold(..) | TermEnode::GuardedFold(..) | TermEnode::PackedFold(..) => {
            4096u128.saturating_add(w)
        }
        TermEnode::Unary(op, _) | TermEnode::Binary(op, _, _) | TermEnode::Ternary(op, _, _, _) => {
            w * donder_esat::op_weight(op)
        }
        _ => w,
    }
}

fn enode_head_cost_with_fuse(
    theory: &Theory,
    node: TermEnode,
    stage: i64,
    none_term: Term,
    fuse_targets: &HashSet<Signal>,
) -> u128 {
    if let TermEnode::ReadSig(sig, Name::Current, idx) = node
        && !fuse_targets.is_empty()
        && idx.id == none_term
        && fuse_targets.contains(&theory.uf.signal_.find_imm(sig))
    {
        return FUSE_READ_SIG_PENALTY;
    }
    enode_head_cost(node, stage)
}

pub(super) fn for_each_enode_child(
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    node: TermEnode,
    mut f: impl FnMut(Term),
) {
    match node {
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(_, _)
        | TermEnode::Integral(_, _)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => {}
        TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) | TermEnode::ReadSig(_, _, a) => {
            f(a.id)
        }
        TermEnode::Binary(_, a, b)
        | TermEnode::Index(_, a, b, _, _)
        | TermEnode::Scan(_, _, _, a, b)
        | TermEnode::ScanSig(_, _, a, b) => {
            f(a.id);
            f(b.id);
        }
        TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
            f(a.id);
            f(b.id);
            f(c.id);
        }
        TermEnode::Quaternary(_, a, b, c, d)
        | TermEnode::Fold(_, _, a, b, c, d)
        | TermEnode::GuardedFold(_, _, a, b, c, d, _)
        | TermEnode::PackedFold(_, _, a, b, c, d, _) => {
            f(a.id);
            f(b.id);
            f(c.id);
            f(d.id);
        }
        // Tap skips its index child in cost accounting.
        TermEnode::Tap(_, _, _, _idx, w, sh, val) | TermEnode::TapSig(_, _, _idx, w, sh, val) => {
            f(w.id);
            f(sh.id);
            f(val.id);
        }
        TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
            f(x.id);
            for_each_term_list_elem(list_shapes, xs, |child| f(child.id));
        }
        TermEnode::Items(xs) => {
            for_each_term_list_elem(list_shapes, xs, |child| f(child.id));
        }
    }
}

fn enode_is_synthetic(
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    node: TermEnode,
    initial_term_count: u32,
) -> bool {
    let syn = |t: Term| t.0 >= initial_term_count;
    match node {
        TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) | TermEnode::ReadSig(_, _, a) => {
            syn(a.id)
        }
        TermEnode::Binary(_, a, b)
        | TermEnode::Index(_, a, b, _, _)
        | TermEnode::Scan(_, _, _, a, b)
        | TermEnode::ScanSig(_, _, a, b) => syn(a.id) || syn(b.id),
        TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
            syn(a.id) || syn(b.id) || syn(c.id)
        }
        TermEnode::Quaternary(_, a, b, c, d)
        | TermEnode::Fold(_, _, a, b, c, d)
        | TermEnode::GuardedFold(_, _, a, b, c, d, _)
        | TermEnode::PackedFold(_, _, a, b, c, d, _)
        | TermEnode::Tap(_, _, _, a, b, c, d)
        | TermEnode::TapSig(_, _, a, b, c, d) => syn(a.id) || syn(b.id) || syn(c.id) || syn(d.id),
        TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
            let mut found = syn(x.id);
            if !found {
                for_each_term_list_elem(list_shapes, xs, |c| {
                    if syn(c.id) {
                        found = true;
                    }
                });
            }
            found
        }
        TermEnode::Items(xs) => {
            let mut found = false;
            for_each_term_list_elem(list_shapes, xs, |c| {
                if syn(c.id) {
                    found = true;
                }
            });
            found
        }
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(_, _)
        | TermEnode::Integral(_, _)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => false,
    }
}

pub(crate) struct DagScratch {
    visited: Vec<bool>,
    use_count: Vec<u32>,
    credited: Vec<bool>,
    pub(super) chosen: Vec<Option<ShapeEnode>>,
    touched: Vec<Term>,
    stack: Vec<Term>,
}

impl DagScratch {
    pub(crate) fn new(best: &[Option<(u128, ShapeEnode)>]) -> Self {
        let len = best.len();
        Self {
            visited: vec![false; len],
            use_count: vec![0; len],
            credited: vec![false; len],
            chosen: best
                .iter()
                .map(|slot| slot.map(|(_, shape)| shape))
                .collect(),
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

pub(crate) struct ExtractionState {
    pub(crate) best: Vec<Option<(u128, ShapeEnode)>>,
    pub(crate) list_shapes: Vec<Option<(SlotMapId, TermListEnode)>>,
    min_stage: Vec<i64>,
    is_float: Vec<bool>,
    candidates: Vec<Vec<ShapeEnode>>,
    guarded_folds: Vec<Vec<ShapeEnode>>,
    packed_folds: Vec<Vec<ShapeEnode>>,
    pareto: Vec<ParetoFrontier<(ShapeEnode, ParetoChoice), PARETO_K>>,
    has_multi_choice: bool,
    has_guarded: bool,
    has_packed: bool,
    initial_term_count: u32,
    none_term: Term,
    fuse_targets: HashSet<Signal>,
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
    fn is_zero_const(chosen: &[Option<ShapeEnode>], t: Term) -> bool {
        matches!(
            chosen[t.0 as usize].map(|s| s.node),
            Some(TermEnode::Const(d)) if d == esat_engine::DATUM_ZERO
        )
    }

    #[inline(always)]
    fn is_one_const(chosen: &[Option<ShapeEnode>], t: Term) -> bool {
        matches!(
            chosen[t.0 as usize].map(|s| s.node),
            Some(TermEnode::Const(d)) if d == esat_engine::DATUM_ONE
        )
    }

    #[inline(always)]
    fn is_square_distance(chosen: &[Option<ShapeEnode>], min_stage: &[i64], t: Term) -> bool {
        let Some(TermEnode::Binary(op, l, r)) = chosen[t.0 as usize].map(|s| s.node) else {
            return false;
        };
        if op != Name::Add {
            return false;
        }
        let is_sq_diff = |side: Term| -> bool {
            let Some(TermEnode::Binary(mop, a, b)) = chosen[side.0 as usize].map(|s| s.node) else {
                return false;
            };
            if mop != Name::Multiply || a != b {
                return false;
            }
            let Some(TermEnode::Binary(sop, p, c)) = chosen[a.id.0 as usize].map(|s| s.node) else {
                return false;
            };
            sop == Name::Subtract
                && min_stage[p.id.0 as usize] == 4
                && min_stage[c.id.0 as usize] < 4
        };
        is_sq_diff(l.id) && is_sq_diff(r.id)
    }

    #[inline(always)]
    fn is_disk_predicate(&self, chosen: &[Option<ShapeEnode>], f: Term) -> bool {
        let Some(TermEnode::Binary(op, a, b)) = chosen[f.0 as usize].map(|s| s.node) else {
            return false;
        };
        let (d, r) = match op {
            Name::Less | Name::LessEqual => (a.id, b.id),
            Name::Greater | Name::GreaterEqual => (b.id, a.id),
            _ => return false,
        };
        self.min_stage[r.0 as usize] < 4 && Self::is_square_distance(chosen, &self.min_stage, d)
    }

    #[inline(always)]
    fn is_disk_filter(&self, chosen: &[Option<ShapeEnode>], mut f: Term) -> bool {
        for _ in 0..4 {
            if self.is_disk_predicate(chosen, f) {
                return true;
            }
            if let Some(TermEnode::Choose(c, a, b)) = chosen[f.0 as usize].map(|s| s.node)
                && matches!(
                    chosen[b.id.0 as usize].map(|s| s.node),
                    Some(TermEnode::Const(d)) if d == esat_engine::DATUM_NO
                )
            {
                if self.is_disk_predicate(chosen, c.id) {
                    return true;
                }
                if self.min_stage[c.id.0 as usize] < 4 {
                    f = a.id;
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
    fn fusion_credit(&self, theory: &Theory, scratch: &mut DagScratch) -> u128 {
        let slots = &theory.uf.slots;
        let mut credit = 0u128;
        let can_absorb = |scratch: &DagScratch, child: Term, stage: i64| -> bool {
            let ci = child.0 as usize;
            !scratch.credited[ci] && scratch.use_count[ci] == 1 && self.min_stage[ci] == stage
        };
        let uniform_mul = |node: TermEnode| -> bool {
            if let TermEnode::Binary(op, a, b) = node
                && op == Name::Multiply
            {
                let sa = self.min_stage[a.id.0 as usize];
                let sb = self.min_stage[b.id.0 as usize];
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
            let Some(shape) = scratch.chosen[ti] else {
                continue;
            };
            let node = shape.node;
            let st = self.min_stage[ti];

            match node {
                TermEnode::Binary(op, lt, rt) if st == 4 && self.is_float[ti] => {
                    // 1. Pair / square_distance: Add(Mul(x, a), Mul(y, b)).
                    if op == Name::Add
                        && lt.id != rt.id
                        && can_absorb(scratch, lt.id, 4)
                        && can_absorb(scratch, rt.id, 4)
                        && let (
                            Some(ShapeEnode {
                                node: ln @ TermEnode::Binary(lop, xt, a),
                                ..
                            }),
                            Some(ShapeEnode {
                                node: rn @ TermEnode::Binary(rop, yt, b),
                                ..
                            }),
                        ) = (
                            scratch.chosen[lt.id.0 as usize],
                            scratch.chosen[rt.id.0 as usize],
                        )
                        && lop == Name::Multiply
                        && rop == Name::Multiply
                    {
                        scratch.credited[lt.id.0 as usize] = true;
                        scratch.credited[rt.id.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(ln, 4))
                            .saturating_add(enode_head_cost(rn, 4));
                        if xt == a
                            && yt == b
                            && xt.id != yt.id
                            && scratch.use_count[xt.id.0 as usize] == 2
                            && scratch.use_count[yt.id.0 as usize] == 2
                            && !scratch.credited[xt.id.0 as usize]
                            && !scratch.credited[yt.id.0 as usize]
                            && self.min_stage[xt.id.0 as usize] == 4
                            && self.min_stage[yt.id.0 as usize] == 4
                            && let (
                                Some(ShapeEnode {
                                    node: xn @ TermEnode::Binary(xop, _, _),
                                    ..
                                }),
                                Some(ShapeEnode {
                                    node: yn @ TermEnode::Binary(yop, _, _),
                                    ..
                                }),
                            ) = (
                                scratch.chosen[xt.id.0 as usize],
                                scratch.chosen[yt.id.0 as usize],
                            )
                            && xop == Name::Subtract
                            && yop == Name::Subtract
                        {
                            scratch.credited[xt.id.0 as usize] = true;
                            scratch.credited[yt.id.0 as usize] = true;
                            credit = credit
                                .saturating_add(enode_head_cost(xn, 4))
                                .saturating_add(enode_head_cost(yn, 4));
                        }
                        continue;
                    }
                    // 2. ScaledSum: Add(Mul(x, a), y), Sub(Mul(x, a), y), Add(y, Mul(x, a)).
                    if matches!(op, Name::Add | Name::Subtract)
                        && can_absorb(scratch, lt.id, 4)
                        && let Some(ln) = scratch.chosen[lt.id.0 as usize].map(|s| s.node)
                        && uniform_mul(ln)
                    {
                        scratch.credited[lt.id.0 as usize] = true;
                        credit = credit.saturating_add(enode_head_cost(ln, 4));
                    } else if op == Name::Add
                        && can_absorb(scratch, rt.id, 4)
                        && let Some(rn) = scratch.chosen[rt.id.0 as usize].map(|s| s.node)
                        && uniform_mul(rn)
                    {
                        scratch.credited[rt.id.0 as usize] = true;
                        credit = credit.saturating_add(enode_head_cost(rn, 4));
                    }
                }
                TermEnode::Binary(Name::Multiply, st_t, wt) => {
                    if can_absorb(scratch, st_t.id, st)
                        && can_absorb(scratch, wt.id, st)
                        && let Some(sn @ TermEnode::Binary(sop, _, _)) =
                            scratch.chosen[st_t.id.0 as usize].map(|s| s.node)
                        && sop == Name::GradientSample
                        && let Some(wn @ TermEnode::Ternary(wop, _, lo, hi)) =
                            scratch.chosen[wt.id.0 as usize].map(|s| s.node)
                        && wop == Name::Clamp
                        && Self::is_zero_const(&scratch.chosen, lo.id)
                        && Self::is_one_const(&scratch.chosen, hi.id)
                    {
                        scratch.credited[st_t.id.0 as usize] = true;
                        scratch.credited[wt.id.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(sn, st))
                            .saturating_add(enode_head_cost(wn, st));
                    }
                }
                TermEnode::Ternary(Name::Hsv, ht, st_t, vt) => {
                    if can_absorb(scratch, st_t.id, st)
                        && can_absorb(scratch, vt.id, st)
                        && let (
                            Some(
                                s_sh @ ShapeEnode {
                                    node: sn @ TermEnode::Unary(sop, c1),
                                    ..
                                },
                            ),
                            Some(
                                v_sh @ ShapeEnode {
                                    node: vn @ TermEnode::Unary(vop, c2),
                                    ..
                                },
                            ),
                        ) = (
                            scratch.chosen[st_t.id.0 as usize],
                            scratch.chosen[vt.id.0 as usize],
                        )
                        && sop == Name::Saturation
                        && vop == Name::Intensity
                        && same_lifted_term(
                            slots,
                            s_sh.val_map,
                            st_t.map,
                            c1,
                            v_sh.val_map,
                            vt.map,
                            c2,
                        )
                    {
                        scratch.credited[st_t.id.0 as usize] = true;
                        scratch.credited[vt.id.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(sn, st))
                            .saturating_add(enode_head_cost(vn, st));
                        if can_absorb(scratch, ht.id, st)
                            && let Some(
                                h_sh @ ShapeEnode {
                                    node: hn @ TermEnode::Binary(hop, ha, hb),
                                    ..
                                },
                            ) = scratch.chosen[ht.id.0 as usize]
                            && hop == Name::Add
                        {
                            for side in [ha, hb] {
                                if can_absorb(scratch, side.id, st)
                                    && let Some(
                                        o_sh @ ShapeEnode {
                                            node: on @ TermEnode::Unary(oop, oc),
                                            ..
                                        },
                                    ) = scratch.chosen[side.id.0 as usize]
                                    && oop == Name::Hue
                                    && oc.id == c1.id
                                {
                                    let _ = (h_sh, o_sh);
                                    scratch.credited[ht.id.0 as usize] = true;
                                    scratch.credited[side.id.0 as usize] = true;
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
                        if can_absorb(scratch, side.id, st)
                            && let Some(rn @ TermEnode::Ternary(rop, r, g, bl)) =
                                scratch.chosen[side.id.0 as usize].map(|s| s.node)
                            && rop == Name::Rgb
                            && r == g
                            && g == bl
                        {
                            scratch.credited[side.id.0 as usize] = true;
                            credit = credit.saturating_add(enode_head_cost(rn, st));
                            break;
                        }
                    }
                }
                TermEnode::Fold(op, _, jt, bt, f, _)
                | TermEnode::GuardedFold(op, _, jt, bt, f, _, _)
                    if matches!(
                        op,
                        Name::Sum | Name::Min | Name::Max | Name::First | Name::Last
                    ) =>
                {
                    if self.is_disk_filter(&scratch.chosen, f.id) {
                        credit = credit.saturating_add(2048);
                    }
                    if matches!(op, Name::Sum | Name::Max) {
                        if matches!(
                            scratch.chosen[bt.id.0 as usize].map(|s| s.node),
                            Some(TermEnode::Tap(..) | TermEnode::TapSig(..))
                        ) {
                            credit = credit.saturating_add(2048);
                        } else {
                            let is_stencil_body =
                                match scratch.chosen[bt.id.0 as usize].map(|s| s.node) {
                                    Some(
                                        TermEnode::Read(_, _, _, rj) | TermEnode::ReadSig(_, _, rj),
                                    ) => rj.id == jt.id,
                                    Some(TermEnode::Binary(Name::Multiply, x, y)) => {
                                        matches!(
                                            scratch.chosen[x.id.0 as usize].map(|s| s.node),
                                            Some(
                                                TermEnode::Read(_, _, _, rj)
                                                    | TermEnode::ReadSig(_, _, rj)
                                            ) if rj.id == jt.id
                                        ) && self.min_stage[y.id.0 as usize] < 4
                                    }
                                    _ => false,
                                };
                            if is_stencil_body {
                                credit = credit.saturating_add(1024);
                            }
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
            let Some(shape) = scratch.chosen[idx] else {
                ok = false;
                break;
            };
            total = total.saturating_add(enode_head_cost_with_fuse(
                theory,
                shape.node,
                self.min_stage[idx],
                self.none_term,
                &self.fuse_targets,
            ));
            for_each_enode_child(&self.list_shapes, shape.node, |c| {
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
            total = total.saturating_sub(self.fusion_credit(theory, scratch));
        }
        scratch.reset();
        ok.then_some(total)
    }

    fn reaches(&self, start_node: TermEnode, target: Term, scratch: &mut DagScratch) -> bool {
        scratch.reset();
        for_each_enode_child(&self.list_shapes, start_node, |c| scratch.stack.push(c));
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
            if let Some(shape) = scratch.chosen[idx] {
                for_each_enode_child(&self.list_shapes, shape.node, |c| {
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
    pub(crate) fn refine_root_dag(
        &self,
        theory: &Theory,
        root: Term,
        scratch: &mut DagScratch,
    ) -> HashMap<Term, ShapeEnode> {
        let mut overrides: HashMap<Term, ShapeEnode> = HashMap::new();
        self.refine_root_dag_into(theory, root, &[], &mut overrides, scratch);
        overrides
    }

    fn refine_root_dag_into(
        &self,
        theory: &Theory,
        root: Term,
        pinned: &[Term],
        overrides: &mut HashMap<Term, ShapeEnode>,
        scratch: &mut DagScratch,
    ) {
        if !self.has_multi_choice {
            return;
        }
        scratch.reset();
        for (&t, &shape) in overrides.iter() {
            scratch.chosen[t.0 as usize] = Some(shape);
        }

        // Check quickly if any reachable non-leaf, non-pinned e-class has multiple candidates.
        scratch.stack.push(root);
        let mut has_choice = false;
        while let Some(t) = scratch.stack.pop() {
            let idx = t.0 as usize;
            if scratch.visited[idx] {
                continue;
            }
            scratch.visited[idx] = true;
            scratch.touched.push(t);
            if let Some(shape) = scratch.chosen[idx] {
                if self.candidates[idx].len() > 1
                    && !Self::is_leaf_enode(shape.node)
                    && !pinned.contains(&t)
                {
                    has_choice = true;
                }
                for_each_enode_child(&self.list_shapes, shape.node, |c| {
                    if !scratch.visited[c.0 as usize] {
                        scratch.stack.push(c);
                    }
                });
            }
        }
        scratch.reset();
        if !has_choice {
            for &t in overrides.keys() {
                let ti = t.0 as usize;
                scratch.chosen[ti] = self.best[ti].map(|(_, shape)| shape);
            }
            return;
        }

        let Some(mut cur_cost) = self.dag_cost(theory, root, scratch) else {
            for &t in overrides.keys() {
                let ti = t.0 as usize;
                scratch.chosen[ti] = self.best[ti].map(|(_, shape)| shape);
            }
            return;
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
                if let Some(shape) = scratch.chosen[idx] {
                    for_each_enode_child(&self.list_shapes, shape.node, |c| {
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
                        && !pinned.contains(&t)
                        && scratch.chosen[ti].is_some_and(|s| !Self::is_leaf_enode(s.node))
                })
                .collect();
            scratch.reset();
            choice_classes.sort_unstable_by_key(|t| t.0);

            for t in choice_classes {
                let ti = t.0 as usize;
                let Some(prev_shape) = scratch.chosen[ti] else {
                    continue;
                };
                let mut best_alt = prev_shape;
                let mut best_key = (
                    cur_cost,
                    enode_is_synthetic(&self.list_shapes, prev_shape.node, self.initial_term_count),
                    prev_shape,
                );

                for &alt in &self.candidates[ti] {
                    if alt == prev_shape {
                        continue;
                    }
                    if self.reaches(alt.node, t, scratch) {
                        continue;
                    }
                    scratch.chosen[ti] = Some(alt);
                    if let Some(alt_cost) = self.dag_cost(theory, root, scratch) {
                        let key = (
                            alt_cost,
                            enode_is_synthetic(
                                &self.list_shapes,
                                alt.node,
                                self.initial_term_count,
                            ),
                            alt,
                        );
                        if key < best_key {
                            best_key = key;
                            best_alt = alt;
                        }
                    }
                }

                scratch.chosen[ti] = Some(best_alt);
                if best_alt != prev_shape {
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
            scratch.chosen[ti] = self.best[ti].map(|(_, shape)| shape);
        }
    }

    /// Build the guarded witness overrides for `root` (replacing every reachable
    /// fold e-class that has a non-trivial `GuardedFold` with its best guarded
    /// enode), or `None` if no reachable fold has a guard.
    pub(crate) fn guarded_overrides(
        &self,
        theory: &Theory,
        root: Term,
        base_overrides: &HashMap<Term, ShapeEnode>,
        scratch: &mut DagScratch,
    ) -> Option<HashMap<Term, ShapeEnode>> {
        if !self.has_guarded {
            return None;
        }
        scratch.reset();
        for (&t, &shape) in base_overrides {
            scratch.chosen[t.0 as usize] = Some(shape);
        }

        let mut reachable_folds = Vec::new();
        scratch.stack.push(root);
        while let Some(t) = scratch.stack.pop() {
            let ti = t.0 as usize;
            if scratch.visited[ti] {
                continue;
            }
            scratch.visited[ti] = true;
            scratch.touched.push(t);
            if let Some(shape) = scratch.chosen[ti] {
                if !self.guarded_folds[ti].is_empty() && matches!(shape.node, TermEnode::Fold(..)) {
                    reachable_folds.push((t, shape.node));
                }
                for_each_enode_child(&self.list_shapes, shape.node, |c| {
                    if !scratch.visited[c.0 as usize] {
                        scratch.stack.push(c);
                    }
                });
            }
        }
        scratch.reset();

        let mut pinned = Vec::new();
        let mut overrides = base_overrides.clone();
        for (fold_t, base_node) in reachable_folds {
            let base_filter = match base_node {
                TermEnode::Fold(_, _, _, _, f, _) => Some(f.id),
                _ => None,
            };
            let mut best_choice: Option<((i64, u128, ShapeEnode), ShapeEnode)> = None;
            for &gf in &self.guarded_folds[fold_t.0 as usize] {
                let TermEnode::GuardedFold(_, _, _, _, f, _, rank) = gf.node else {
                    continue;
                };
                if base_filter == Some(f.id) {
                    continue;
                }
                if self.reaches(gf.node, fold_t, scratch) {
                    continue;
                }
                let filter_cost = self
                    .dag_cost(theory, f.id, scratch)
                    .unwrap_or(u128::MAX)
                    .saturating_sub(if self.is_disk_filter(&scratch.chosen, f.id) {
                        2048
                    } else {
                        0
                    });
                let key = (rank, filter_cost, gf);
                if best_choice.is_none_or(|(bk, _)| key < bk) {
                    best_choice = Some((key, gf));
                }
            }
            if let Some((_, gf)) = best_choice {
                overrides.insert(fold_t, gf);
                pinned.push(fold_t);
            }
        }

        for &t in base_overrides.keys() {
            let ti = t.0 as usize;
            scratch.chosen[ti] = self.best[ti].map(|(_, shape)| shape);
        }

        if pinned.is_empty() {
            return None;
        }

        self.refine_root_dag_into(theory, root, &pinned, &mut overrides, scratch);
        Some(overrides)
    }

    /// Build the prefix-packed witness overrides for `root` (replacing every
    /// reachable fold e-class that has a `PackedFold`), or `None` if none apply.
    pub(crate) fn packed_overrides(
        &self,
        root: Term,
        base_overrides: &HashMap<Term, ShapeEnode>,
        scratch: &mut DagScratch,
    ) -> Option<HashMap<Term, ShapeEnode>> {
        if !self.has_packed {
            return None;
        }
        scratch.reset();
        for (&t, &shape) in base_overrides {
            scratch.chosen[t.0 as usize] = Some(shape);
        }

        let mut overrides = base_overrides.clone();
        let mut any = false;
        scratch.stack.push(root);
        while let Some(t) = scratch.stack.pop() {
            let ti = t.0 as usize;
            if scratch.visited[ti] {
                continue;
            }
            scratch.visited[ti] = true;
            scratch.touched.push(t);
            if let Some(shape) = scratch.chosen[ti] {
                if let Some(&pf) = self.packed_folds[ti].iter().min()
                    && matches!(shape.node, TermEnode::Fold(..))
                {
                    overrides.insert(t, pf);
                    any = true;
                }
                for_each_enode_child(&self.list_shapes, shape.node, |c| {
                    if !scratch.visited[c.0 as usize] {
                        scratch.stack.push(c);
                    }
                });
            }
        }
        scratch.reset();
        for &t in base_overrides.keys() {
            let ti = t.0 as usize;
            scratch.chosen[ti] = self.best[ti].map(|(_, shape)| shape);
        }

        any.then_some(overrides)
    }

    /// Reconstruct additional non-dominated `(runtime_cost, bytecode + workspace)`
    /// Pareto witness override maps for `root`, excluding duplicates and `base_overrides`.
    pub(crate) fn pareto_overrides(
        &self,
        root: Term,
        base_overrides: &HashMap<Term, ShapeEnode>,
    ) -> Vec<HashMap<Term, ShapeEnode>> {
        let Some(root_frontier) = self.pareto.get(root.0 as usize) else {
            return Vec::new();
        };
        if root_frontier.len() <= 1 {
            return Vec::new();
        }

        let mut out: Vec<HashMap<Term, ShapeEnode>> = Vec::new();
        let min_primary_secondary = root_frontier.entries()[0].0.secondary;
        for (entry_idx, &(entry_cost, _)) in root_frontier.entries().iter().enumerate().skip(1) {
            if entry_cost.secondary >= min_primary_secondary {
                continue;
            }
            let mut ov: HashMap<Term, ShapeEnode> = HashMap::new();
            let mut assigned: HashMap<Term, usize> = HashMap::new();
            let mut on_stack: HashSet<Term> = HashSet::new();
            let mut ok = true;

            fn walk(
                state: &ExtractionState,
                t: Term,
                idx: usize,
                ov: &mut HashMap<Term, ShapeEnode>,
                assigned: &mut HashMap<Term, usize>,
                on_stack: &mut HashSet<Term>,
            ) -> bool {
                if on_stack.contains(&t) {
                    return false;
                }
                if assigned.contains_key(&t) {
                    return true;
                }
                let Some(frontier) = state.pareto.get(t.0 as usize) else {
                    return false;
                };
                let entries = frontier.entries();
                if entries.is_empty() {
                    return false;
                }
                let clamped_idx = idx.min(entries.len() - 1);
                let &(_, (shape, choice)) = &entries[clamped_idx];
                assigned.insert(t, clamped_idx);
                if state
                    .best
                    .get(t.0 as usize)
                    .and_then(|s| *s)
                    .is_none_or(|(_, b)| b != shape)
                {
                    ov.insert(t, shape);
                }

                on_stack.insert(t);
                let mut children: Vec<Term> = Vec::new();
                for_each_enode_child(&state.list_shapes, shape.node, |c| {
                    if !children.contains(&c) {
                        children.push(c);
                    }
                });
                let choice_slice = choice.as_slice();
                for (ci, child) in children.into_iter().enumerate() {
                    let child_idx = choice_slice.get(ci).copied().unwrap_or(0) as usize;
                    if !walk(state, child, child_idx, ov, assigned, on_stack) {
                        on_stack.remove(&t);
                        return false;
                    }
                }
                on_stack.remove(&t);
                true
            }

            if !walk(self, root, entry_idx, &mut ov, &mut assigned, &mut on_stack) {
                ok = false;
            }
            if ok && ov != *base_overrides && !out.contains(&ov) {
                out.push(ov);
            }
        }
        out
    }
}

/// Bottom-up Bellman-Ford extraction (deduplicating identical child e-classes
/// within each enode), 2D Pareto frontier computation over
/// `(runtime_cost, bytecode_bytes + workspace_bytes)`, and per-class candidate
/// lists for per-root DAG refinement.
pub(crate) fn prepare_extraction_with_fuse(
    theory: &Theory,
    initial_term_count: u32,
    fuse_targets: HashSet<Signal>,
) -> ExtractionState {
    let num_terms = theory.uf.term_.len();
    let none_term = theory.uf.term_.find_root_imm(theory.global_none().id);
    let mut min_stage = vec![0i64; num_terms];
    let mut term_ty = vec![esat_engine::TY_VOID; num_terms];
    let mut is_float = vec![false; num_terms];
    for (t, meta) in theory.term_meta_.iter_all() {
        let idx = theory.uf.term_.find_root_imm(t.id).0 as usize;
        if idx < num_terms {
            min_stage[idx] = i64::from(meta.min_stage);
            term_ty[idx] = meta.ty;
            is_float[idx] = meta.ty == esat_engine::TY_FLOAT;
        }
    }

    let list_shapes = collect_term_list_shapes(theory);
    let slots = &theory.uf.slots;

    let mut enodes: Vec<(ShapeEnode, Term)> = Vec::with_capacity(theory.term_enode_count());
    let mut all_pareto_enodes: Vec<(ShapeEnode, Term)> =
        Vec::with_capacity(theory.term_enode_count());
    let mut candidates: Vec<Vec<ShapeEnode>> = vec![Vec::new(); num_terms];
    let mut guarded_folds: Vec<Vec<ShapeEnode>> = vec![Vec::new(); num_terms];
    let mut packed_folds: Vec<Vec<ShapeEnode>> = vec![Vec::new(); num_terms];
    let mut has_guarded = false;
    let mut has_packed = false;
    theory.for_each_term_enode(|t, node| {
        if enode_has_dangling_slot(slots, t.map, node) {
            return;
        }
        let shape = ShapeEnode {
            val_map: t.map,
            node,
        };
        let ti = t.id.0 as usize;
        all_pareto_enodes.push((shape, t.id));
        match node {
            TermEnode::GuardedFold(..) => {
                guarded_folds[ti].push(shape);
                has_guarded = true;
            }
            TermEnode::PackedFold(..) => {
                packed_folds[ti].push(shape);
                has_packed = true;
            }
            _ => {
                candidates[ti].push(shape);
                enodes.push((shape, t.id));
            }
        }
    });

    let mut seen_children: Vec<Term> = Vec::with_capacity(8);
    let raw_best = extract_bellman_ford(num_terms, &enodes, |t, shape, costs| {
        let head_cost = enode_head_cost_with_fuse(
            theory,
            shape.node,
            min_stage[t.0 as usize],
            none_term,
            &fuse_targets,
        );
        seen_children.clear();
        let mut sum = Some(head_cost);
        for_each_enode_child(&list_shapes, shape.node, |c| {
            if !seen_children.contains(&c) {
                seen_children.push(c);
                sum = sum
                    .zip(costs[c.0 as usize])
                    .map(|(acc, (cc, _))| acc.saturating_add(cc));
            }
        });
        let cost = sum?;
        let syn = enode_is_synthetic(&list_shapes, shape.node, initial_term_count);
        Some((cost, syn))
    });

    let best = raw_best
        .into_iter()
        .map(|slot| slot.map(|((cost, _), shape)| (cost, shape)))
        .collect();

    let has_multi_choice = candidates.iter().any(|c| c.len() > 1);

    let pareto = if has_multi_choice || has_guarded || has_packed {
        compute_pareto_frontiers(
            theory,
            num_terms,
            &all_pareto_enodes,
            &list_shapes,
            &min_stage,
            &term_ty,
            none_term,
            &fuse_targets,
        )
    } else {
        Vec::new()
    };

    ExtractionState {
        best,
        list_shapes,
        min_stage,
        is_float,
        candidates,
        guarded_folds,
        packed_folds,
        pareto,
        has_multi_choice,
        has_guarded,
        has_packed,
        initial_term_count,
        none_term,
        fuse_targets,
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_pareto_frontiers(
    theory: &Theory,
    num_terms: usize,
    all_enodes: &[(ShapeEnode, Term)],
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    min_stage: &[i64],
    term_ty: &[TyId],
    none_term: Term,
    fuse_targets: &HashSet<Signal>,
) -> Vec<ParetoFrontier<(ShapeEnode, ParetoChoice), PARETO_K>> {
    let mut frontiers: Vec<ParetoFrontier<(ShapeEnode, ParetoChoice), PARETO_K>> =
        vec![ParetoFrontier::new(); num_terms];
    let n_enodes = all_enodes.len();

    // Flat CSR storage for enode children and child->parent adjacency (zero per-node Vecs).
    let mut child_offsets: Vec<u32> = Vec::with_capacity(n_enodes + 1);
    let mut child_data: Vec<Term> = Vec::with_capacity(n_enodes * 2);
    let mut parent_counts: Vec<u32> = vec![0; num_terms];
    let mut queue: VecDeque<usize> = VecDeque::with_capacity(n_enodes / 2 + 16);
    let mut in_queue = vec![false; n_enodes];

    child_offsets.push(0);
    for (ei, &(shape, _t)) in all_enodes.iter().enumerate() {
        let start = child_data.len();
        for_each_enode_child(list_shapes, shape.node, |c| {
            if !child_data[start..].contains(&c) {
                child_data.push(c);
                let ci = c.0 as usize;
                if ci < num_terms {
                    parent_counts[ci] += 1;
                }
            }
        });
        child_offsets.push(child_data.len() as u32);
        if child_data.len() == start {
            in_queue[ei] = true;
            queue.push_back(ei);
        }
    }

    let mut parent_offsets: Vec<u32> = Vec::with_capacity(num_terms + 1);
    let mut total_edges = 0u32;
    for &cnt in &parent_counts {
        parent_offsets.push(total_edges);
        total_edges += cnt;
    }
    parent_offsets.push(total_edges);
    let mut parent_data: Vec<u32> = vec![0; total_edges as usize];
    let mut write_pos = parent_offsets[..num_terms].to_vec();
    for ei in 0..n_enodes {
        let lo = child_offsets[ei] as usize;
        let hi = child_offsets[ei + 1] as usize;
        for &c in &child_data[lo..hi] {
            let ci = c.0 as usize;
            if ci < num_terms {
                let pos = write_pos[ci] as usize;
                parent_data[pos] = ei as u32;
                write_pos[ci] += 1;
            }
        }
    }

    let mut child_bufs: Vec<Vec<ParetoCost2D>> = Vec::new();
    let mut scratch_cur: ParetoFrontier<ParetoChoice, PARETO_K> = ParetoFrontier::new();
    let mut scratch_next: ParetoFrontier<ParetoChoice, PARETO_K> = ParetoFrontier::new();
    let mut combined: ParetoFrontier<ParetoChoice, PARETO_K> = ParetoFrontier::new();

    while let Some(ei) = queue.pop_front() {
        in_queue[ei] = false;
        let (shape, t) = all_enodes[ei];
        let ti = t.0 as usize;
        if ti >= num_terms {
            continue;
        }
        let ch = &child_data[child_offsets[ei] as usize..child_offsets[ei + 1] as usize];
        if ch.iter().any(|c| frontiers[c.0 as usize].is_empty()) {
            continue;
        }
        let head = enode_pareto_head_cost(
            theory,
            shape.node,
            min_stage[ti],
            term_ty[ti],
            none_term,
            fuse_targets,
        );

        let mut changed = false;
        if ch.is_empty() {
            changed = frontiers[ti].insert(head, (shape, ParetoChoice::EMPTY));
        } else if ch.iter().all(|c| frontiers[c.0 as usize].len() == 1) {
            let mut sum = head;
            let mut choice = ParetoChoice::EMPTY;
            for &c in ch {
                let c_cost = frontiers[c.0 as usize].entries()[0].0;
                sum = sum.saturating_add(c_cost);
                choice = choice.with_child(0);
            }
            changed = frontiers[ti].insert(sum, (shape, choice));
        } else {
            if child_bufs.len() < ch.len() {
                child_bufs.resize_with(ch.len(), Vec::new);
            }
            for (ci, &c) in ch.iter().enumerate() {
                let buf = &mut child_bufs[ci];
                buf.clear();
                for &(cost, _) in frontiers[c.0 as usize].entries() {
                    buf.push(cost);
                }
            }
            let cost_slices: Vec<&[ParetoCost2D]> = child_bufs
                .iter()
                .take(ch.len())
                .map(Vec::as_slice)
                .collect();
            combine_pareto_children_with_scratch(
                head,
                &cost_slices,
                &mut scratch_cur,
                &mut scratch_next,
                &mut combined,
            );
            for &(cost, choice) in combined.entries() {
                if frontiers[ti].insert(cost, (shape, choice)) {
                    changed = true;
                }
            }
        }

        if changed {
            let plo = parent_offsets[ti] as usize;
            let phi = parent_offsets[ti + 1] as usize;
            for &parent_ei in &parent_data[plo..phi] {
                let pei = parent_ei as usize;
                if !in_queue[pei] {
                    in_queue[pei] = true;
                    queue.push_back(pei);
                }
            }
        }
    }

    frontiers
}
