//! In-e-graph affine distribution over maximal single-use linear float regions
//! directly on [`crate::engine::Theory`].
//!
//! Runs after initial confluent simplification and pre-explore stage-1
//! specialization so both original and specialized fast paths benefit without
//! any pre-e-sat `Arena` walk. Usage counts are computed per root so linear
//! subexpressions shared across multiple bodies or specialized fast paths still
//! expand cleanly within each body.
use crate::{
    Band, Name,
    engine::{
        NO_FLOAT_LIT, SearchInterner, ShapeEnode, TY_COLOR, TY_FLOAT, Term, TermEnode,
        TermListEnode, TermMeta, Theory, binary_range_impl, collect_term_list_shapes,
        for_each_term_list_elem, lift_shape_enode, unary_range_impl,
    },
    runtime::{Applied, EclassProvider, Relation, SlotMapId},
};
use std::collections::HashSet;

#[inline]
fn is_per_pixel(meta: &[TermMeta], t: Term) -> bool {
    meta.get(t.0 as usize).is_some_and(|m| m.min_stage == 4)
}

#[inline]
fn is_float(meta: &[TermMeta], t: Term) -> bool {
    meta.get(t.0 as usize).is_some_and(|m| m.ty == TY_FLOAT)
}

#[inline]
fn is_real(meta: &[TermMeta], t: Term) -> bool {
    meta.get(t.0 as usize)
        .is_some_and(|m| m.ty == TY_FLOAT || m.ty == TY_COLOR)
}

#[inline]
fn same_ty(meta: &[TermMeta], a: Term, b: Term) -> bool {
    meta.get(a.0 as usize).map(|m| m.ty) == meta.get(b.0 as usize).map(|m| m.ty)
}

#[inline]
fn is_color(meta: &[TermMeta], t: Term) -> bool {
    meta.get(t.0 as usize).is_some_and(|m| m.ty == TY_COLOR)
}

#[inline]
fn bounds_of(meta: &[TermMeta], t: Term) -> Band {
    meta.get(t.0 as usize).map_or(Band::ANY, |m| m.bounds)
}

#[inline]
fn is_zero_const(meta: &[TermMeta], t: Term, zero: Term) -> bool {
    if t == zero {
        return true;
    }
    meta.get(t.0 as usize).is_some_and(|m| {
        m.float_lit_bits != NO_FLOAT_LIT && f64::from_bits(m.float_lit_bits) == 0.0
    })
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

fn children_of_enode(
    theory: &Theory,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    node: TermEnode,
    out: &mut Vec<Term>,
) {
    out.clear();
    let uf = &theory.uf.term_;
    match node {
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => {}
        TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) | TermEnode::ReadSig(_, _, a) => {
            out.push(uf.find_root_imm(a.id));
        }
        TermEnode::Binary(_, a, b)
        | TermEnode::Index(_, a, b, _, _)
        | TermEnode::Scan(_, _, _, a, b)
        | TermEnode::ScanSig(_, _, a, b) => {
            out.push(uf.find_root_imm(a.id));
            out.push(uf.find_root_imm(b.id));
        }
        TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
            out.push(uf.find_root_imm(a.id));
            out.push(uf.find_root_imm(b.id));
            out.push(uf.find_root_imm(c.id));
        }
        TermEnode::Quaternary(_, a, b, c, d)
        | TermEnode::Fold(_, _, a, b, c, d)
        | TermEnode::GuardedFold(_, _, a, b, c, d, _)
        | TermEnode::PackedFold(_, _, a, b, c, d, _)
        | TermEnode::Tap(_, _, _, a, b, c, d)
        | TermEnode::TapSig(_, _, a, b, c, d) => {
            out.push(uf.find_root_imm(a.id));
            out.push(uf.find_root_imm(b.id));
            out.push(uf.find_root_imm(c.id));
            out.push(uf.find_root_imm(d.id));
        }
        TermEnode::Switch(i, xs) | TermEnode::Pick(i, xs) => {
            out.push(uf.find_root_imm(i.id));
            for_each_term_list_elem(list_shapes, xs, |x| {
                out.push(uf.find_root_imm(x.id));
            });
        }
        TermEnode::Items(xs) => {
            for_each_term_list_elem(list_shapes, xs, |x| {
                out.push(uf.find_root_imm(x.id));
            });
        }
    }
}

#[inline]
fn is_linear_node(
    uf: &crate::runtime::SlottedUnionFind<Term>,
    meta: &[TermMeta],
    ct: Term,
    node: TermEnode,
    zero_id: Term,
) -> bool {
    match node {
        TermEnode::Unary(Name::Negate, _) => is_per_pixel(meta, ct) && is_float(meta, ct),
        TermEnode::Binary(op, a, b) => {
            let ca = uf.find_root_imm(a.id);
            let cb = uf.find_root_imm(b.id);
            if !is_float(meta, ca) || !is_float(meta, cb) {
                return false;
            }
            match op {
                Name::Add | Name::Subtract => is_per_pixel(meta, ct),
                Name::Multiply => {
                    (is_per_pixel(meta, ca) && !is_per_pixel(meta, cb))
                        || (is_per_pixel(meta, cb) && !is_per_pixel(meta, ca))
                }
                Name::Divide => {
                    is_per_pixel(meta, ca)
                        && !is_per_pixel(meta, cb)
                        && !is_zero_const(meta, cb, zero_id)
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Discover maximal linear float regions reachable from `roots` in `theory`
/// and insert `(CheckAffine orig dist pref)` candidates directly into `theory`.
///
/// Tracks already-processed `(region_root, shape)` pairs in `seen_regions` so it
/// can be called safely on any round of the unified saturation loop without
/// duplicate work. Returns `true` if at least one candidate was inserted.
fn collect_affine_candidates(
    theory: &mut Theory,
    roots: &[Applied<Term>],
    seen_regions: &mut HashSet<(Term, TermEnode)>,
) -> bool {
    let num_terms = theory.uf.term_.len();
    if num_terms == 0 || roots.is_empty() {
        return false;
    }

    let zero = theory.find(theory.global_zero());
    let one = theory.find(theory.global_one());
    let neg_one = theory.find(theory.global_neg_one());

    let mut meta = vec![TermMeta::default(); num_terms];
    for (i, slot) in meta.iter_mut().enumerate() {
        if let Some(m) = theory.term_meta_.get_analysis(Term(i as u32)) {
            *slot = m;
        }
    }
    let enodes = collect_best_enodes(theory, num_terms);
    let list_shapes = collect_term_list_shapes(theory);

    let mut is_linear = vec![false; num_terms];
    for (i, shape) in enodes.iter().enumerate() {
        let ct = Term(i as u32);
        if let Some(sh) = *shape {
            is_linear[i] = is_linear_node(&theory.uf.term_, &meta, ct, sh.node, zero.id);
        }
    }

    let one_bounds = bounds_of(&meta, one.id);
    let neg_one_bounds = bounds_of(&meta, neg_one.id);
    let mut visited = vec![0u32; num_terms];
    let mut stamp = 0u32;
    let mut usage = vec![0u8; num_terms];
    let mut processed = vec![false; num_terms];
    let mut seen_roots = vec![false; num_terms];
    let mut order: Vec<Term> = Vec::new();
    let mut stack: Vec<Term> = Vec::new();
    let mut scratch: Vec<Term> = Vec::new();
    let mut region_roots: Vec<Term> = Vec::new();
    let mut coeffs: Vec<(Option<Applied<Term>>, Applied<Term>, Band)> = Vec::new();
    let mut any_affine = false;

    for &raw_root in roots {
        let root = theory.uf.term_.find_root_imm(raw_root.id);
        let ri = root.0 as usize;
        if ri >= num_terms || seen_roots[ri] {
            continue;
        }
        seen_roots[ri] = true;

        stamp = stamp.wrapping_add(1);
        if stamp == 0 {
            visited.fill(0);
            stamp = 1;
        }
        order.clear();
        stack.clear();
        stack.push(root);
        while let Some(t) = stack.pop() {
            let ti = t.0 as usize;
            if ti >= num_terms || visited[ti] == stamp {
                continue;
            }
            visited[ti] = stamp;
            order.push(t);
            if let Some(sh) = enodes[ti] {
                children_of_enode(theory, &list_shapes, sh.node, &mut scratch);
                stack.extend_from_slice(&scratch);
            }
        }

        for &t in &order {
            usage[t.0 as usize] = 0;
        }
        usage[ri] = 2;
        for &t in &order {
            let ti = t.0 as usize;
            let Some(sh) = enodes[ti] else { continue };
            let non_linear = !is_linear[ti];
            children_of_enode(theory, &list_shapes, sh.node, &mut scratch);
            for (i, &c) in scratch.iter().enumerate() {
                let ci = c.0 as usize;
                if ci >= num_terms {
                    continue;
                }
                if non_linear {
                    usage[ci] = 2;
                } else {
                    let dup_in_parent = scratch[i + 1..].contains(&c);
                    usage[ci] = if usage[ci] == 0 && !dup_in_parent {
                        1
                    } else {
                        2
                    };
                }
            }
        }

        region_roots.clear();
        for &t in &order {
            let ti = t.0 as usize;
            if usage[ti] == 2 && is_linear[ti] && !processed[ti] {
                processed[ti] = true;
                region_roots.push(t);
            }
        }

        for &region_root_id in &region_roots {
            let Some(sh) = enodes[region_root_id.0 as usize] else {
                continue;
            };
            if !seen_regions.insert((region_root_id, sh.node)) {
                continue;
            }
            let live_map = theory.uf.term_.live_slots(region_root_id);
            let region_root = Applied::new(region_root_id, live_map);
            coeffs.clear();
            let mut nodes_expanded = 0usize;
            let mut changed_shape = false;
            let mut unsafe_rewrite = false;

            type AffineCoeff = (Option<Applied<Term>>, Applied<Term>, Band);

            struct AffineWalk<'a> {
                theory: &'a mut Theory,
                enodes: &'a [Option<ShapeEnode>],
                meta: &'a [TermMeta],
                is_linear: &'a [bool],
                usage: &'a [u8],
                zero_id: Term,
                one: Applied<Term>,
                neg_one: Applied<Term>,
                one_bounds: Band,
                neg_one_bounds: Band,
                coeffs: &'a mut Vec<AffineCoeff>,
                nodes_expanded: &'a mut usize,
                changed_shape: &'a mut bool,
                unsafe_rewrite: &'a mut bool,
            }

            impl AffineWalk<'_> {
                fn walk(
                    &mut self,
                    raw_t: Applied<Term>,
                    is_root: bool,
                    neg: bool,
                    scale: Applied<Term>,
                    scale_b: Band,
                    scale_ok: bool,
                ) {
                    if *self.unsafe_rewrite {
                        return;
                    }
                    let t = self.theory.find(raw_t);
                    let ti = t.id.0 as usize;
                    let expand = self.is_linear.get(ti).copied().unwrap_or(false)
                        && (is_root || self.usage.get(ti).copied().unwrap_or(0) == 1);
                    if expand && let Some(shape) = self.enodes.get(ti).copied().flatten() {
                        let lifted = lift_shape_enode(&mut self.theory.uf.slots, t.map, shape);
                        match lifted {
                            TermEnode::Unary(Name::Negate, a)
                                if is_per_pixel(self.meta, t.id) && is_float(self.meta, t.id) =>
                            {
                                *self.nodes_expanded += 1;
                                self.walk(a, false, !neg, scale, scale_b, scale_ok);
                                return;
                            }
                            TermEnode::Binary(op @ (Name::Add | Name::Subtract), a, b)
                                if is_per_pixel(self.meta, t.id)
                                    && is_float(self.meta, a.id)
                                    && is_float(self.meta, b.id) =>
                            {
                                *self.nodes_expanded += 1;
                                if scale != self.one {
                                    if !scale_ok {
                                        *self.unsafe_rewrite = true;
                                        return;
                                    }
                                    *self.changed_shape = true;
                                }
                                let sub = op == Name::Subtract;
                                self.walk(a, false, neg, scale, scale_b, scale_ok);
                                self.walk(b, false, neg ^ sub, scale, scale_b, scale_ok);
                                return;
                            }
                            TermEnode::Binary(Name::Multiply, a, b)
                                if is_float(self.meta, a.id) && is_float(self.meta, b.id) =>
                            {
                                if is_per_pixel(self.meta, a.id) && !is_per_pixel(self.meta, b.id) {
                                    *self.nodes_expanded += 1;
                                    if scale != self.one {
                                        *self.changed_shape = true;
                                    }
                                    let bb = bounds_of(self.meta, b.id);
                                    let next_ok = scale_ok && bb.is_finite();
                                    let (next, next_b) = if scale == self.one {
                                        (b, bb)
                                    } else {
                                        (
                                            self.theory.make_binary(Name::Multiply, scale, b),
                                            binary_range_impl(
                                                Name::Multiply,
                                                scale_b,
                                                bb,
                                                TY_FLOAT,
                                                TY_FLOAT,
                                            ),
                                        )
                                    };
                                    self.walk(a, false, neg, next, next_b, next_ok);
                                    return;
                                } else if is_per_pixel(self.meta, b.id)
                                    && !is_per_pixel(self.meta, a.id)
                                {
                                    *self.nodes_expanded += 1;
                                    if scale != self.one {
                                        *self.changed_shape = true;
                                    }
                                    let ab = bounds_of(self.meta, a.id);
                                    let next_ok = scale_ok && ab.is_finite();
                                    let (next, next_b) = if scale == self.one {
                                        (a, ab)
                                    } else {
                                        (
                                            self.theory.make_binary(Name::Multiply, scale, a),
                                            binary_range_impl(
                                                Name::Multiply,
                                                scale_b,
                                                ab,
                                                TY_FLOAT,
                                                TY_FLOAT,
                                            ),
                                        )
                                    };
                                    self.walk(b, false, neg, next, next_b, next_ok);
                                    return;
                                }
                            }
                            TermEnode::Binary(Name::Divide, a, b)
                                if is_float(self.meta, a.id)
                                    && is_float(self.meta, b.id)
                                    && is_per_pixel(self.meta, a.id)
                                    && !is_per_pixel(self.meta, b.id)
                                    && !is_zero_const(self.meta, b.id, self.zero_id) =>
                            {
                                *self.nodes_expanded += 1;
                                *self.changed_shape = true;
                                let bb = bounds_of(self.meta, b.id);
                                let inv = self.theory.make_binary(Name::Divide, self.one, b);
                                let inv_b = binary_range_impl(
                                    Name::Divide,
                                    self.one_bounds,
                                    bb,
                                    TY_FLOAT,
                                    TY_FLOAT,
                                );
                                let (next, next_b) = if scale == self.one {
                                    (inv, inv_b)
                                } else {
                                    (
                                        self.theory.make_binary(Name::Multiply, scale, inv),
                                        binary_range_impl(
                                            Name::Multiply,
                                            scale_b,
                                            inv_b,
                                            TY_FLOAT,
                                            TY_FLOAT,
                                        ),
                                    )
                                };
                                self.walk(a, false, neg, next, next_b, scale_ok);
                                return;
                            }
                            _ => {}
                        }
                    }

                    let (key, piece_scale, piece_b) = if is_per_pixel(self.meta, t.id) {
                        (Some(t), scale, scale_b)
                    } else {
                        if !scale_ok {
                            *self.unsafe_rewrite = true;
                            return;
                        }
                        let tb = bounds_of(self.meta, t.id);
                        let (prod, prod_b) = if scale == self.one {
                            (t, tb)
                        } else {
                            (
                                self.theory.make_binary(Name::Multiply, t, scale),
                                binary_range_impl(Name::Multiply, tb, scale_b, TY_FLOAT, TY_FLOAT),
                            )
                        };
                        (None, prod, prod_b)
                    };

                    if let Some(entry) = self.coeffs.iter_mut().find(|(k, _, _)| *k == key) {
                        let op = if neg { Name::Subtract } else { Name::Add };
                        let combined_b =
                            binary_range_impl(op, entry.2, piece_b, TY_FLOAT, TY_FLOAT);
                        let combined = self.theory.make_binary(op, entry.1, piece_scale);
                        entry.1 = combined;
                        entry.2 = combined_b;
                        *self.changed_shape = true;
                    } else {
                        let (val, val_b) = if neg {
                            if key.is_some() {
                                *self.changed_shape = true;
                            }
                            if piece_scale == self.one {
                                (self.neg_one, self.neg_one_bounds)
                            } else {
                                (
                                    self.theory.make_unary(Name::Negate, piece_scale),
                                    unary_range_impl(Name::Negate, piece_b, TY_FLOAT),
                                )
                            }
                        } else {
                            (piece_scale, piece_b)
                        };
                        self.coeffs.push((key, val, val_b));
                    }
                }
            }

            let mut walker = AffineWalk {
                theory,
                enodes: &enodes,
                meta: &meta,
                is_linear: &is_linear,
                usage: &usage,
                zero_id: zero.id,
                one,
                neg_one,
                one_bounds,
                neg_one_bounds,
                coeffs: &mut coeffs,
                nodes_expanded: &mut nodes_expanded,
                changed_shape: &mut changed_shape,
                unsafe_rewrite: &mut unsafe_rewrite,
            };
            walker.walk(region_root, true, false, one, one_bounds, true);

            if unsafe_rewrite || !changed_shape || nodes_expanded <= 1 {
                continue;
            }

            // Canonical ordering of linear terms so algebraically identical
            // affine forms hash-cons to the same e-class and auto-union.
            coeffs.sort_unstable_by_key(|&(k, _, _)| (k.is_none(), k.map(|t| (t.id, t.map))));

            let mut acc = zero;
            let mut scalar_offset = None;
            for &(key, coeff, _) in &coeffs {
                match key {
                    Some(atom) => {
                        acc = if coeff == neg_one {
                            theory.make_binary(Name::Subtract, acc, atom)
                        } else if coeff == one {
                            theory.make_binary(Name::Add, acc, atom)
                        } else {
                            let prod = theory.make_binary(Name::Multiply, atom, coeff);
                            theory.make_binary(Name::Add, acc, prod)
                        };
                    }
                    None => scalar_offset = Some(coeff),
                }
            }
            if let Some(offset) = scalar_offset {
                acc = theory.make_binary(Name::Add, acc, offset);
            }

            let rr = theory.find(region_root);
            let ra = theory.find(acc);
            if rr != ra {
                theory.union(rr, ra);
                any_affine = true;
            }
        }

        // Canonical stage-grouped multiplicative & shared-additive hoisting in
        // one O(N) pass (replaces `Product` and `StageShift` Datalog rules).
        for &ct in &order {
            let Some(shape) = enodes[ct.0 as usize] else {
                continue;
            };
            if shape.val_map != SlotMapId::EMPTY {
                continue;
            }
            let root_t = Applied::closed(ct);
            match shape.node {
                // Group low-stage float multipliers: `((x * k1) * k2) -> x * (k1 * k2)`.
                TermEnode::Binary(Name::Multiply, a, b)
                    if (is_color(&meta, ct)
                        || (is_float(&meta, ct) && is_per_pixel(&meta, ct)))
                        && seen_regions.insert((ct, shape.node)) =>
                {
                    let mut base = root_t;
                    let mut low_factors: Vec<Applied<Term>> = Vec::new();
                    let mut cur = (a, b);
                    loop {
                        let (ca, cb) = (
                            theory.uf.term_.find_root_imm(cur.0.id),
                            theory.uf.term_.find_root_imm(cur.1.id),
                        );
                        let next_pair = if is_float(&meta, cb)
                            && !is_per_pixel(&meta, cb)
                            && (is_color(&meta, ca)
                                || (is_float(&meta, ca) && is_per_pixel(&meta, ca)))
                        {
                            low_factors.push(cur.1);
                            base = cur.0;
                            Some(ca)
                        } else if is_float(&meta, ca)
                            && !is_per_pixel(&meta, ca)
                            && (is_color(&meta, cb)
                                || (is_float(&meta, cb) && is_per_pixel(&meta, cb)))
                        {
                            low_factors.push(cur.0);
                            base = cur.1;
                            Some(cb)
                        } else {
                            None
                        };
                        let Some(next_id) = next_pair else {
                            break;
                        };
                        if let Some(ShapeEnode {
                            val_map,
                            node: TermEnode::Binary(Name::Multiply, na, nb),
                        }) = enodes[next_id.0 as usize]
                            && val_map == SlotMapId::EMPTY
                        {
                            cur = (na, nb);
                        } else {
                            break;
                        }
                    }
                    if low_factors.len() >= 2 {
                        low_factors.sort_unstable_by_key(|t| (t.id, t.map));
                        let mut low_prod = low_factors[0];
                        for &k in &low_factors[1..] {
                            low_prod = theory.make_binary(Name::Multiply, low_prod, k);
                        }
                        let hoisted = theory.make_binary(Name::Multiply, base, low_prod);
                        let rr = theory.find(root_t);
                        let rh = theory.find(hoisted);
                        if rr != rh {
                            theory.union(rr, rh);
                            any_affine = true;
                        }
                    }
                }
                // Shared-node additive stage-shift: `(high ± low1) ± low2 -> high ± (low1 ± low2)`.
                TermEnode::Binary(op @ (Name::Add | Name::Subtract), a, b)
                    if is_real(&meta, ct)
                        && is_per_pixel(&meta, ct)
                        && same_ty(&meta, a.id, b.id)
                        && seen_regions.insert((ct, shape.node)) =>
                {
                    let ca = theory.uf.term_.find_root_imm(a.id);
                    let cb = theory.uf.term_.find_root_imm(b.id);
                    // Identify `(p, low2, outer_kind)`:
                    //   0: p + low2, 1: p - low2, 2: low2 - p
                    let outer = if is_per_pixel(&meta, ca) && !is_per_pixel(&meta, cb) {
                        Some((a, b, if op == Name::Add { 0u8 } else { 1u8 }))
                    } else if !is_per_pixel(&meta, ca) && is_per_pixel(&meta, cb) {
                        Some((b, a, if op == Name::Add { 0u8 } else { 2u8 }))
                    } else {
                        None
                    };
                    if let Some((p, low2, ok)) = outer
                        && let Some(ShapeEnode {
                            val_map,
                            node: TermEnode::Binary(pop @ (Name::Add | Name::Subtract), pa, pb),
                        }) = enodes[theory.uf.term_.find_root_imm(p.id).0 as usize]
                        && val_map == SlotMapId::EMPTY
                        && same_ty(&meta, pa.id, pb.id)
                    {
                        let pca = theory.uf.term_.find_root_imm(pa.id);
                        let pcb = theory.uf.term_.find_root_imm(pb.id);
                        let inner = if is_per_pixel(&meta, pca) && !is_per_pixel(&meta, pcb) {
                            Some((pa, pb, if pop == Name::Add { 0u8 } else { 1u8 }))
                        } else if !is_per_pixel(&meta, pca) && is_per_pixel(&meta, pcb) {
                            Some((pb, pa, if pop == Name::Add { 0u8 } else { 2u8 }))
                        } else {
                            None
                        };
                        if let Some((high, low1, ik)) = inner {
                            // Combine `(ik, ok)` into `high ± combined` or `combined - high`.
                            let hoisted = match (ik, ok) {
                                (0, 0) => {
                                    let c = theory.make_binary(Name::Add, low1, low2);
                                    theory.make_binary(Name::Add, high, c)
                                }
                                (0, 1) => {
                                    let c = theory.make_binary(Name::Subtract, low1, low2);
                                    theory.make_binary(Name::Add, high, c)
                                }
                                (0, 2) => {
                                    let c = theory.make_binary(Name::Subtract, low2, low1);
                                    theory.make_binary(Name::Subtract, c, high)
                                }
                                (1, 0) => {
                                    let c = theory.make_binary(Name::Subtract, low2, low1);
                                    theory.make_binary(Name::Add, high, c)
                                }
                                (1, 1) => {
                                    let c = theory.make_binary(Name::Add, low1, low2);
                                    theory.make_binary(Name::Subtract, high, c)
                                }
                                (1, 2) => {
                                    let c = theory.make_binary(Name::Add, low2, low1);
                                    theory.make_binary(Name::Subtract, c, high)
                                }
                                (2, 0) => {
                                    let c = theory.make_binary(Name::Add, low1, low2);
                                    theory.make_binary(Name::Subtract, c, high)
                                }
                                (2, 1) => {
                                    let c = theory.make_binary(Name::Subtract, low1, low2);
                                    theory.make_binary(Name::Subtract, c, high)
                                }
                                _ => {
                                    let c = theory.make_binary(Name::Subtract, low2, low1);
                                    theory.make_binary(Name::Add, high, c)
                                }
                            };
                            let rr = theory.find(root_t);
                            let rh = theory.find(hoisted);
                            if rr != rh {
                                theory.union(rr, rh);
                                any_affine = true;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    any_affine
}

/// Custom `oatlog` rule entrypoint for the `affine` ruleset.
///
/// Inspects every `ActiveRoot(r)` whose `:best` cost has changed since the last
/// affine check and emits `(CheckAffine orig dist pref)` candidates directly.
pub(crate) fn run_affine_rule(theory: &mut Theory, interner: &mut SearchInterner) -> bool {
    let raw_active: Vec<Applied<Term>> = theory.active_root_.iter_all().map(|(r,)| r).collect();
    if raw_active.is_empty() {
        return false;
    }
    let mut dirty = Vec::new();
    for raw_r in raw_active {
        let c = theory.find(raw_r);
        let cost = theory.best_term(c.id).map(|(cost, _, _)| cost);
        if interner.update_affine_root_cost(c.id, cost) {
            dirty.push(c);
        }
    }
    if !dirty.is_empty() {
        collect_affine_candidates(theory, &dirty, interner.seen_affine_mut())
    } else {
        false
    }
}
