//! Bellman-Ford e-graph extraction with per-root VM-kernel fusion-credited DAG
//! refinement.
use super::Name;
use donder_esat::{
    engine::{
        self as esat_engine, ShapeEnode, Signal, Term, TermEnode, TermListEnode, Theory,
        collect_term_list_shapes, enode_has_dangling_slot, for_each_term_list_elem,
        same_lifted_term,
    },
    runtime::{Applied, Relation, SlotMapId, extract_bellman_ford},
};
use std::collections::{HashMap, HashSet};

const FUSE_READ_SIG_PENALTY: u128 = 1u128 << 64;

/// Compilation target cost/lowering profile used at extraction and lowering time.
/// E-saturation itself (`donder-esat`) stays completely target-agnostic.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum TargetProfile {
    /// 32-bit strip VM (CPU / ESP32).
    #[default]
    CpuVm,
    /// WGSL compute shader target (1 thread per pixel, hardware SFUs).
    GpuWgsl,
}

fn op_weight_for(profile: TargetProfile, op: Name) -> u128 {
    match profile {
        TargetProfile::CpuVm => donder_esat::op_weight(op),
        TargetProfile::GpuWgsl => match op {
            Name::Power => 4,
            Name::Sin | Name::Cos | Name::Tan | Name::Exp | Name::Log | Name::Atan2 => 3,
            Name::Hsv => 4,
            Name::Sqrt | Name::Smoothstep | Name::Divide | Name::Remainder => 2,
            _ => 1,
        },
    }
}

fn fold_head_cost(trips: u16, w: u128) -> u128 {
    let base = u128::from(trips.clamp(1, 32)).saturating_mul(128);
    base.saturating_add(w)
}

fn enode_head_cost(profile: TargetProfile, node: TermEnode, stage: i64, fold_trips: u16) -> u128 {
    let w = donder_esat::stage_weight(stage.clamp(0, 4) as u8);
    match node {
        TermEnode::Absent() | TermEnode::Index(..) | TermEnode::Tap(..) | TermEnode::TapSig(..) => {
            0
        }
        TermEnode::Fold(..) | TermEnode::GuardedFold(..) | TermEnode::PackedFold(..) => {
            fold_head_cost(fold_trips, w)
        }
        TermEnode::Unary(op, _) | TermEnode::Binary(op, _, _) | TermEnode::Ternary(op, _, _, _) => {
            w * op_weight_for(profile, op)
        }
        _ => w,
    }
}

fn enode_head_cost_with_fuse(
    profile: TargetProfile,
    theory: &Theory,
    node: TermEnode,
    stage: i64,
    fold_trips: u16,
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
    enode_head_cost(profile, node, stage, fold_trips)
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

/// Visit every child e-class of `node` required during extraction, including
/// the index child of `Tap`/`TapSig` (which cost accounting skips).
fn for_each_enode_dep(
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    node: TermEnode,
    mut f: impl FnMut(Term),
) {
    if let TermEnode::Tap(_, _, _, idx, _, _, _) | TermEnode::TapSig(_, _, idx, _, _, _) = node {
        f(idx.id);
    }
    for_each_enode_child(list_shapes, node, f);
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
    fold_trips: Vec<u16>,
    is_float: Vec<bool>,
    candidates: Vec<Vec<ShapeEnode>>,
    guarded_folds: Vec<Vec<ShapeEnode>>,
    packed_folds: Vec<Vec<ShapeEnode>>,
    has_multi_choice: bool,
    has_guarded: bool,
    has_packed: bool,
    initial_term_count: u32,
    none_term: Term,
    fuse_targets: HashSet<Signal>,
    profile: TargetProfile,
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
                            .saturating_add(enode_head_cost(self.profile, ln, 4, 32))
                            .saturating_add(enode_head_cost(self.profile, rn, 4, 32));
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
                                .saturating_add(enode_head_cost(self.profile, xn, 4, 32))
                                .saturating_add(enode_head_cost(self.profile, yn, 4, 32));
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
                        credit = credit.saturating_add(enode_head_cost(self.profile, ln, 4, 32));
                    } else if op == Name::Add
                        && can_absorb(scratch, rt.id, 4)
                        && let Some(rn) = scratch.chosen[rt.id.0 as usize].map(|s| s.node)
                        && uniform_mul(rn)
                    {
                        scratch.credited[rt.id.0 as usize] = true;
                        credit = credit.saturating_add(enode_head_cost(self.profile, rn, 4, 32));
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
                            .saturating_add(enode_head_cost(self.profile, sn, st, 32))
                            .saturating_add(enode_head_cost(self.profile, wn, st, 32));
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
                            .saturating_add(enode_head_cost(self.profile, sn, st, 32))
                            .saturating_add(enode_head_cost(self.profile, vn, st, 32));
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
                                        .saturating_add(enode_head_cost(self.profile, hn, st, 32))
                                        .saturating_add(enode_head_cost(self.profile, on, st, 32));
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
                            credit =
                                credit.saturating_add(enode_head_cost(self.profile, rn, st, 32));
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
                self.profile,
                theory,
                shape.node,
                self.min_stage[idx],
                self.fold_trips[idx],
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
}

/// Bottom-up Bellman-Ford extraction (deduplicating identical child e-classes
/// within each enode) and per-class candidate lists for per-root DAG
/// refinement, scoped strictly to e-classes reachable from `roots`.
pub(crate) fn prepare_extraction_with_fuse(
    theory: &Theory,
    roots: &[Applied<Term>],
    initial_term_count: u32,
    fuse_targets: HashSet<Signal>,
    profile: TargetProfile,
) -> ExtractionState {
    let num_terms = theory.uf.term_.len();
    let none_term = theory.uf.term_.find_root_imm(theory.global_none().id);
    let mut min_stage = vec![0i64; num_terms];
    let mut fold_trips = vec![32u16; num_terms];
    let mut is_float = vec![false; num_terms];
    for (t, meta) in theory.term_meta_.iter_all() {
        let idx = theory.uf.term_.find_root_imm(t.id).0 as usize;
        if idx < num_terms {
            min_stage[idx] = i64::from(meta.min_stage);
            if meta.iter_count.max >= 0.0 && meta.iter_count.max < 32.0 {
                fold_trips[idx] = (meta.iter_count.max.ceil() as u16).max(1);
            }
            is_float[idx] = meta.ty == esat_engine::TY_FLOAT;
        }
    }

    let list_shapes = collect_term_list_shapes(theory);
    let slots = &theory.uf.slots;

    let mut candidates: Vec<Vec<ShapeEnode>> = vec![Vec::new(); num_terms];
    let mut guarded_folds: Vec<Vec<ShapeEnode>> = vec![Vec::new(); num_terms];
    let mut packed_folds: Vec<Vec<ShapeEnode>> = vec![Vec::new(); num_terms];
    theory.for_each_term_enode(|t, node| {
        if enode_has_dangling_slot(slots, t.map, node) {
            return;
        }
        let shape = ShapeEnode {
            val_map: t.map,
            node,
        };
        let ti = t.id.0 as usize;
        match node {
            TermEnode::GuardedFold(..) => {
                if profile != TargetProfile::GpuWgsl {
                    guarded_folds[ti].push(shape);
                }
            }
            TermEnode::PackedFold(..) => {
                if profile != TargetProfile::GpuWgsl {
                    packed_folds[ti].push(shape);
                }
            }
            _ => {
                candidates[ti].push(shape);
            }
        }
    });

    // Restrict Bellman-Ford extraction to e-classes reachable from `roots`
    // (skipping dead intermediate e-classes created during search).
    let mut reachable = vec![false; num_terms];
    let mut reach_stack: Vec<usize> = Vec::with_capacity(roots.len() + 64);
    if (none_term.0 as usize) < num_terms {
        reachable[none_term.0 as usize] = true;
        reach_stack.push(none_term.0 as usize);
    }
    for &r in roots {
        let ci = theory.uf.term_.find_root_imm(r.id).0 as usize;
        if ci < num_terms && !reachable[ci] {
            reachable[ci] = true;
            reach_stack.push(ci);
        }
    }
    while let Some(ti) = reach_stack.pop() {
        for &shape in candidates[ti]
            .iter()
            .chain(guarded_folds[ti].iter())
            .chain(packed_folds[ti].iter())
        {
            for_each_enode_dep(&list_shapes, shape.node, |c| {
                let ci = theory.uf.term_.find_root_imm(c).0 as usize;
                if ci < num_terms && !reachable[ci] {
                    reachable[ci] = true;
                    reach_stack.push(ci);
                }
            });
        }
    }

    let mut enodes: Vec<(ShapeEnode, Term)> = Vec::new();
    let mut has_multi_choice = false;
    let mut has_guarded = false;
    let mut has_packed = false;
    for (ti, &is_reach) in reachable.iter().enumerate() {
        if !is_reach {
            continue;
        }
        let t = Term(ti as u32);
        if candidates[ti].len() > 1 {
            has_multi_choice = true;
        }
        for &shape in &candidates[ti] {
            enodes.push((shape, t));
        }
        if !guarded_folds[ti].is_empty() {
            has_guarded = true;
        }
        if !packed_folds[ti].is_empty() {
            has_packed = true;
        }
    }

    let mut seen_children: Vec<Term> = Vec::with_capacity(8);
    let raw_best = extract_bellman_ford(num_terms, &enodes, |t, shape, costs| {
        let head_cost = enode_head_cost_with_fuse(
            profile,
            theory,
            shape.node,
            min_stage[t.0 as usize],
            fold_trips[t.0 as usize],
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

    ExtractionState {
        best,
        list_shapes,
        min_stage,
        fold_trips,
        is_float,
        candidates,
        guarded_folds,
        packed_folds,
        has_multi_choice,
        has_guarded,
        has_packed,
        initial_term_count,
        none_term,
        fuse_targets,
        profile,
    }
}
