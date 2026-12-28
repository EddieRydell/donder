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
        NO_FLOAT_LIT, TY_FLOAT, Term, TermEnode, TermMeta, Theory, binary_range_impl,
        unary_range_impl,
    },
    runtime::{EclassProvider, Relation},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkKind {
    None,
    AddSub(Name, Term, Term),
    Negate(Term),
    ScaleRight(Term, Term),
    ScaleLeft(Term, Term),
    DivRight(Term, Term),
}

#[inline]
fn is_per_pixel(meta: &[TermMeta], t: Term) -> bool {
    meta.get(t.0 as usize).is_some_and(|m| m.min_stage == 4)
}

#[inline]
fn is_float(meta: &[TermMeta], t: Term) -> bool {
    meta.get(t.0 as usize).is_some_and(|m| m.ty == TY_FLOAT)
}

#[inline]
fn is_finite(meta: &[TermMeta], t: Term) -> bool {
    meta.get(t.0 as usize).is_some_and(|m| m.bounds.is_finite())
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

fn children_of_enode(theory: &Theory, node: TermEnode, out: &mut Vec<Term>) {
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
            out.push(uf.find_imm(a));
        }
        TermEnode::Binary(_, a, b)
        | TermEnode::Index(_, _, a, b, _, _)
        | TermEnode::Scan(_, _, _, a, b)
        | TermEnode::ScanSig(_, _, a, b) => {
            out.push(uf.find_imm(a));
            out.push(uf.find_imm(b));
        }
        TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
            out.push(uf.find_imm(a));
            out.push(uf.find_imm(b));
            out.push(uf.find_imm(c));
        }
        TermEnode::Quaternary(_, a, b, c, d)
        | TermEnode::Fold(_, a, b, c, d)
        | TermEnode::GuardedFold(_, a, b, c, d, _)
        | TermEnode::PackedFold(_, a, b, c, d, _) => {
            out.push(uf.find_imm(a));
            out.push(uf.find_imm(b));
            out.push(uf.find_imm(c));
            out.push(uf.find_imm(d));
        }
        TermEnode::Tap(_, _, _, a, b, c, d) | TermEnode::TapSig(_, _, a, b, c, d) => {
            out.push(uf.find_imm(a));
            out.push(uf.find_imm(b));
            out.push(uf.find_imm(c));
            out.push(uf.find_imm(d));
        }
        TermEnode::Switch(i, xs) | TermEnode::Pick(i, xs) => {
            out.push(uf.find_imm(i));
            for &x in theory.get_term_vec(xs) {
                out.push(uf.find_imm(x));
            }
        }
        TermEnode::Items(xs) => {
            for &x in theory.get_term_vec(xs) {
                out.push(uf.find_imm(x));
            }
        }
    }
}

/// Discover maximal linear float regions reachable from `roots` in `theory`
/// and insert `(CheckAffine orig dist pref)` candidates directly into `theory`.
///
/// Returns `true` if at least one candidate was inserted.
pub fn collect_affine_candidates(theory: &mut Theory, roots: &[Term]) -> bool {
    let num_terms = theory.uf.term_.len();
    if num_terms == 0 || roots.is_empty() {
        return false;
    }

    let zero = theory.uf.term_.find_imm(theory.global_zero());
    let one = theory.uf.term_.find_imm(theory.global_one());
    let neg_one = theory.uf.term_.find_imm(theory.global_neg_one());

    let mut meta = vec![TermMeta::default(); num_terms];
    for (t, m) in theory.term_meta_.iter_all() {
        let ct = theory.uf.term_.find_imm(t);
        if let Some(slot) = meta.get_mut(ct.0 as usize) {
            *slot = m;
        }
    }
    let enodes = collect_canonical_enodes(theory, num_terms);

    let mut links = vec![LinkKind::None; num_terms];
    for (i, node) in enodes.iter().enumerate() {
        let ct = Term(i as u32);
        let Some(node) = *node else { continue };
        match node {
            TermEnode::Unary(Name::Negate, a) if is_per_pixel(&meta, ct) && is_float(&meta, ct) => {
                links[i] = LinkKind::Negate(theory.uf.term_.find_imm(a));
            }
            TermEnode::Binary(op, a, b) => {
                let ca = theory.uf.term_.find_imm(a);
                let cb = theory.uf.term_.find_imm(b);
                if !is_float(&meta, ca) || !is_float(&meta, cb) {
                    continue;
                }
                links[i] = match op {
                    Name::Add | Name::Subtract if is_per_pixel(&meta, ct) => {
                        LinkKind::AddSub(op, ca, cb)
                    }
                    Name::Multiply if is_per_pixel(&meta, ca) && !is_per_pixel(&meta, cb) => {
                        LinkKind::ScaleRight(ca, cb)
                    }
                    Name::Multiply if is_per_pixel(&meta, cb) && !is_per_pixel(&meta, ca) => {
                        LinkKind::ScaleLeft(ca, cb)
                    }
                    Name::Divide
                        if is_per_pixel(&meta, ca)
                            && !is_per_pixel(&meta, cb)
                            && !is_zero_const(&meta, cb, zero) =>
                    {
                        LinkKind::DivRight(ca, cb)
                    }
                    _ => LinkKind::None,
                };
            }
            _ => {}
        }
    }

    let one_bounds = bounds_of(&meta, one);
    let neg_one_bounds = bounds_of(&meta, neg_one);
    let mut visited = vec![0u32; num_terms];
    let mut stamp = 0u32;
    let mut usage = vec![0u8; num_terms];
    let mut processed = vec![false; num_terms];
    let mut seen_roots = vec![false; num_terms];
    let mut order: Vec<Term> = Vec::new();
    let mut stack: Vec<Term> = Vec::new();
    let mut scratch: Vec<Term> = Vec::new();
    let mut region_roots: Vec<Term> = Vec::new();
    let mut coeffs: Vec<(Option<Term>, Term, Band)> = Vec::new();
    let mut any_affine = false;

    for &raw_root in roots {
        let root = theory.uf.term_.find_imm(raw_root);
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
            if let Some(node) = enodes[ti] {
                children_of_enode(theory, node, &mut scratch);
                stack.extend_from_slice(&scratch);
            }
        }

        for &t in &order {
            usage[t.0 as usize] = 0;
        }
        usage[ri] = 2;
        for &t in &order {
            let ti = t.0 as usize;
            let Some(node) = enodes[ti] else { continue };
            let non_linear = links[ti] == LinkKind::None;
            children_of_enode(theory, node, &mut scratch);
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
            if usage[ti] == 2 && links[ti] != LinkKind::None && !processed[ti] {
                processed[ti] = true;
                region_roots.push(t);
            }
        }

        for &region_root in &region_roots {
            coeffs.clear();
            let mut nodes_expanded = 0usize;
            let mut changed_shape = false;
            let mut unsafe_rewrite = false;

            struct AffineWalk<'a> {
                theory: &'a mut Theory,
                meta: &'a [TermMeta],
                links: &'a [LinkKind],
                usage: &'a [u8],
                one: Term,
                neg_one: Term,
                one_bounds: Band,
                neg_one_bounds: Band,
                coeffs: &'a mut Vec<(Option<Term>, Term, Band)>,
                nodes_expanded: &'a mut usize,
                changed_shape: &'a mut bool,
                unsafe_rewrite: &'a mut bool,
            }

            impl AffineWalk<'_> {
                fn walk(
                    &mut self,
                    t: Term,
                    is_root: bool,
                    neg: bool,
                    scale: Term,
                    scale_b: Band,
                    scale_ok: bool,
                ) {
                    if *self.unsafe_rewrite {
                        return;
                    }
                    let kind = self
                        .links
                        .get(t.0 as usize)
                        .copied()
                        .unwrap_or(LinkKind::None);
                    let expand = kind != LinkKind::None
                        && (is_root || self.usage.get(t.0 as usize).copied().unwrap_or(0) == 1);
                    if expand {
                        *self.nodes_expanded += 1;
                        match kind {
                            LinkKind::AddSub(op, a, b) => {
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
                            }
                            LinkKind::Negate(a) => {
                                self.walk(a, false, !neg, scale, scale_b, scale_ok);
                            }
                            LinkKind::ScaleRight(a, b) => {
                                if scale != self.one {
                                    *self.changed_shape = true;
                                }
                                let bb = bounds_of(self.meta, b);
                                let next_ok = scale_ok && bb.is_finite();
                                let (next, next_b) = if scale == self.one {
                                    (b, bb)
                                } else {
                                    (
                                        mk_binary(self.theory, Name::Multiply, scale, b),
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
                            }
                            LinkKind::ScaleLeft(a, b) => {
                                if scale != self.one {
                                    *self.changed_shape = true;
                                }
                                let ab = bounds_of(self.meta, a);
                                let next_ok = scale_ok && ab.is_finite();
                                let (next, next_b) = if scale == self.one {
                                    (a, ab)
                                } else {
                                    (
                                        mk_binary(self.theory, Name::Multiply, scale, a),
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
                            }
                            LinkKind::DivRight(a, b) => {
                                *self.changed_shape = true;
                                let bb = bounds_of(self.meta, b);
                                let inv = mk_binary(self.theory, Name::Divide, self.one, b);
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
                                        mk_binary(self.theory, Name::Multiply, scale, inv),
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
                            }
                            LinkKind::None => {}
                        }
                        return;
                    }

                    let (key, piece_scale, piece_b) = if is_per_pixel(self.meta, t) {
                        (Some(t), scale, scale_b)
                    } else {
                        if !scale_ok || !is_finite(self.meta, t) {
                            *self.unsafe_rewrite = true;
                            return;
                        }
                        let tb = bounds_of(self.meta, t);
                        let (prod, prod_b) = if scale == self.one {
                            (t, tb)
                        } else {
                            (
                                mk_binary(self.theory, Name::Multiply, t, scale),
                                binary_range_impl(Name::Multiply, tb, scale_b, TY_FLOAT, TY_FLOAT),
                            )
                        };
                        (None, prod, prod_b)
                    };

                    if let Some(entry) = self.coeffs.iter_mut().find(|(k, _, _)| *k == key) {
                        if let Some(atom) = key
                            && !is_finite(self.meta, atom)
                        {
                            *self.unsafe_rewrite = true;
                            return;
                        }
                        let op = if neg { Name::Subtract } else { Name::Add };
                        let combined_b =
                            binary_range_impl(op, entry.2, piece_b, TY_FLOAT, TY_FLOAT);
                        if key.is_some() && !combined_b.is_finite() {
                            *self.unsafe_rewrite = true;
                            return;
                        }
                        let combined = mk_binary(self.theory, op, entry.1, piece_scale);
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
                                    mk_unary(self.theory, Name::Negate, piece_scale),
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
                meta: &meta,
                links: &links,
                usage: &usage,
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

            let mut acc = zero;
            let mut scalar_offset = None;
            for &(key, coeff, _) in &coeffs {
                match key {
                    Some(atom) => {
                        acc = if coeff == neg_one {
                            mk_binary(theory, Name::Subtract, acc, atom)
                        } else if coeff == one {
                            mk_binary(theory, Name::Add, acc, atom)
                        } else {
                            let prod = mk_binary(theory, Name::Multiply, atom, coeff);
                            mk_binary(theory, Name::Add, acc, prod)
                        };
                    }
                    None => scalar_offset = Some(coeff),
                }
            }
            if let Some(offset) = scalar_offset {
                acc = mk_binary(theory, Name::Add, acc, offset);
            }

            let d = i64::from(
                meta.get(region_root.0 as usize)
                    .is_some_and(|m| m.has_any_free()),
            );
            let pref = -2 - d;
            theory.insert_check_affine((region_root, acc, pref));
            any_affine = true;
        }
    }

    any_affine
}
