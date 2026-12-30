//! Native `oatlog` (`donder_esat::engine::Theory`) canonical term store
//! replacing the legacy `ir::Arena`.
//!
//! Checked definitions, bound invocations, and packaged residual calls are
//! represented directly as `:slotted` [`Applied<Term>`] e-classes inside a
//! persistent [`Theory`] + [`SearchInterner`]. Eager `term-meta` analysis and
//! confluent `simplify` run automatically inside `canonicalize()`, while an
//! incrementally-synced canonical enode index gives O(1) read access for
//! control freezing, capture planning, evaluation, and copying into scratch
//! saturation theories.
pub(crate) mod bind;
pub(crate) mod eval;
pub(crate) mod shapes;

use self::shapes::{CurveInfo, GradientInfo};
use crate::optimize::{Band, Interval, Name};
use donder_esat::{
    engine::{
        Env, META_HAS_ORDERED, META_HAS_VARYING, NO_DATUM, SearchInterner, ShapeEnode, Term,
        TermEnode, TermListEnode, TermMeta, Theory, collect_term_list_shapes,
        enode_has_dangling_slot, expand_term_list, expand_term_list_readonly, is_varying_domain,
        lift_shape_enode, make_term_list,
    },
    runtime::{Applied, EclassProvider, Slot, SlotMapId, TimeStamp},
    stage,
};
#[cfg(any(test, feature = "tooling"))]
use donder_esat::{
    engine::{binary_range_impl, context_bounds_impl, ternary_range_impl, unary_range_impl},
    runtime::Relation,
};
#[cfg(any(test, feature = "tooling"))]
use donder_language::scalar::ScalarOutput;
use donder_language::{
    SignalPixel,
    ir::{Binary, Constant, Domain, Param, Reducer, Unary},
    scalar,
    surface::{CheckedDefinition, expressions::Op as SurfaceOp},
    values::{Type, Value},
};
use std::collections::{HashMap, HashSet};

/// Formal parameter signature stored on an environment.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ParamKey {
    pub(crate) ty: Type,
    pub(crate) domain: Domain,
    pub(crate) bounds: Band,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EnvSpec {
    Local {
        scope: u32,
        params: Box<[ParamKey]>,
    },
    Interface {
        params: Box<[ParamKey]>,
        curves: Box<[(u32, CurveInfo)]>,
        gradients: Box<[(u32, GradientInfo)]>,
    },
}

/// Metadata stored alongside a native `donder_esat::engine::Env`.
#[derive(Clone, Debug, Default)]
pub(crate) struct EnvInfo {
    pub(crate) params: Box<[ParamKey]>,
    pub(crate) curves: Box<[(u32, CurveInfo)]>,
    pub(crate) gradients: Box<[(u32, GradientInfo)]>,
}

/// Persistent `donder_esat::engine::Theory`-backed canonical term store.
pub(crate) struct TermStore {
    pub(crate) theory: Box<Theory>,
    pub(crate) interner: SearchInterner,
    envs: Vec<EnvInfo>,
    env_intern: HashMap<EnvSpec, Env>,
    pub(crate) enodes: Vec<Option<ShapeEnode>>,
    pub(crate) list_shapes: Vec<Option<(SlotMapId, TermListEnode)>>,
    last_sync_ts: TimeStamp,
    last_uproot_cursor: usize,
    last_list_len: usize,
    pending_center_folds: Vec<Applied<Term>>,
}

impl Default for TermStore {
    fn default() -> Self {
        Self::new()
    }
}

impl TermStore {
    pub(crate) fn new() -> Self {
        let mut interner = SearchInterner::new();
        let mut theory = Box::new(Theory::new(&mut interner));
        theory.set_track_best_term(false);
        theory.canonicalize(&mut interner);
        let mut store = Self {
            theory,
            interner,
            envs: Vec::new(),
            env_intern: HashMap::new(),
            enodes: Vec::new(),
            list_shapes: Vec::new(),
            last_sync_ts: TimeStamp(0),
            last_uproot_cursor: 0,
            last_list_len: 0,
            pending_center_folds: Vec::new(),
        };
        store.sync_enodes();
        store
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.theory.uf.term_.len()
    }

    pub(crate) fn intern_env(&mut self, spec: EnvSpec) -> Env {
        if let Some(&id) = self.env_intern.get(&spec) {
            return id;
        }
        let (params, curves, gradients) = match &spec {
            EnvSpec::Local { params, .. } => (
                params.clone(),
                Box::new([]) as Box<[_]>,
                Box::new([]) as Box<[_]>,
            ),
            EnvSpec::Interface {
                params,
                curves,
                gradients,
            } => (params.clone(), curves.clone(), gradients.clone()),
        };
        let env: Env = self.theory.make();
        let idx = env.0 as usize;
        self.theory.insert_body_env((i64::from(env.0), env));
        if idx >= self.envs.len() {
            self.envs.resize_with(idx + 1, EnvInfo::default);
        }
        for (slot, pk) in params.iter().enumerate() {
            let ty_id = self.interner.intern_ty(&pk.ty);
            self.interner.register_param(
                env.0,
                slot as u32,
                ty_id,
                stage(pk.domain),
                is_varying_domain(pk.domain),
                pk.bounds,
            );
        }
        self.envs[idx] = EnvInfo {
            params,
            curves,
            gradients,
        };
        self.env_intern.insert(spec, env);
        env
    }

    pub(crate) fn intern_env_interface(&mut self, params: &[ParamKey]) -> Env {
        self.intern_env(EnvSpec::Interface {
            params: params.into(),
            curves: Box::new([]),
            gradients: Box::new([]),
        })
    }

    pub(crate) fn intern_env_interface_with_shapes(
        &mut self,
        params: &[ParamKey],
        curves: &[(u32, CurveInfo)],
        gradients: &[(u32, GradientInfo)],
    ) -> Env {
        self.intern_env(EnvSpec::Interface {
            params: params.into(),
            curves: curves.into(),
            gradients: gradients.into(),
        })
    }

    #[inline]
    pub(crate) fn env_params(&self, env: Env) -> &[ParamKey] {
        &self.envs[env.0 as usize].params
    }

    #[inline]
    pub(crate) fn env_curves(&self, env: Env) -> &[(u32, CurveInfo)] {
        &self.envs[env.0 as usize].curves
    }

    #[inline]
    pub(crate) fn env_gradients(&self, env: Env) -> &[(u32, GradientInfo)] {
        &self.envs[env.0 as usize].gradients
    }

    #[inline]
    pub(crate) fn param_key(&self, env: Env, slot: u32) -> &ParamKey {
        &self.envs[env.0 as usize].params[slot as usize]
    }

    pub(crate) fn params(&self, env: Env) -> Vec<Param> {
        self.env_params(env)
            .iter()
            .map(|pk| {
                let b = pk.bounds.whole();
                Param {
                    ty: pk.ty.clone(),
                    domain: pk.domain,
                    range: b.is_finite().then_some((b.min, b.max)),
                }
            })
            .collect()
    }

    #[inline]
    pub(crate) fn find(&mut self, t: Applied<Term>) -> Applied<Term> {
        self.theory.find(t)
    }

    #[inline]
    pub(crate) fn find_imm(&self, t: Applied<Term>) -> Applied<Term> {
        if t.map == SlotMapId::EMPTY {
            Applied::closed(self.theory.uf.term_.find_root_imm(t.id))
        } else {
            let root = self.theory.uf.term_.find_root_imm(t.id);
            if root == t.id {
                t
            } else {
                Applied::new(root, self.theory.uf.term_.live_slots(root))
            }
        }
    }

    #[inline]
    pub(crate) fn is_none_term(&self, t: Applied<Term>) -> bool {
        self.theory.uf.term_.find_root_imm(t.id)
            == self
                .theory
                .uf
                .term_
                .find_root_imm(self.theory.global_none().id)
    }

    #[inline]
    pub(crate) fn meta(&self, t: Applied<Term>) -> TermMeta {
        let root = self.theory.uf.term_.find_root_imm(t.id);
        self.theory
            .term_meta_
            .get_analysis(root)
            .unwrap_or_default()
    }

    #[inline]
    pub(crate) fn meta_of_root(&self, root: Term) -> TermMeta {
        let r = self.theory.uf.term_.find_root_imm(root);
        self.theory.term_meta_.get_analysis(r).unwrap_or_default()
    }

    #[inline]
    pub(crate) fn ty(&self, t: Applied<Term>) -> &Type {
        self.ty_of_root(t.id)
    }

    #[inline]
    pub(crate) fn ty_of_root(&self, root: Term) -> &Type {
        self.interner.ty_ref(self.meta_of_root(root).ty)
    }

    #[cfg(any(test, feature = "tooling"))]
    #[inline]
    pub(crate) fn stage(&self, t: Applied<Term>) -> u8 {
        self.meta(t).min_stage
    }

    #[inline]
    pub(crate) fn bounds(&self, t: Applied<Term>) -> Band {
        self.meta(t).bounds
    }

    #[cfg(any(test, feature = "tooling"))]
    #[inline]
    pub(crate) fn is_closed(&self, t: Applied<Term>) -> bool {
        t.map == SlotMapId::EMPTY && self.stage(t) == 0
    }

    #[inline]
    pub(crate) fn is_const(&self, t: Applied<Term>) -> bool {
        self.meta(t).const_datum != NO_DATUM
    }

    #[inline]
    pub(crate) fn as_const(&self, t: Applied<Term>) -> Option<&Constant> {
        let d = self.meta(t).const_datum;
        (d != NO_DATUM).then(|| self.interner.datum_ref(d))
    }

    #[inline]
    pub(crate) fn shape_enode_by_root(&self, root: Term) -> Option<ShapeEnode> {
        let r = self.theory.uf.term_.find_root_imm(root);
        self.enodes.get(r.0 as usize).copied().flatten()
    }

    #[inline]
    pub(crate) fn shape_enode(&self, t: Applied<Term>) -> Option<ShapeEnode> {
        self.shape_enode_by_root(t.id)
    }

    #[inline]
    pub(crate) fn enode_mut(&mut self, t: Applied<Term>) -> Option<TermEnode> {
        let ct = self.theory.find(t);
        let shape = self.enodes.get(ct.id.0 as usize).copied().flatten()?;
        Some(lift_shape_enode(&mut self.theory.uf.slots, ct.map, shape))
    }

    #[inline]
    pub(crate) fn const_val(&mut self, v: Value) -> Applied<Term> {
        let v = scalar::numeric(v);
        let ty = scalar::value_type(&v);
        self.const_typed(v, ty)
    }

    #[inline]
    pub(crate) fn const_typed(&mut self, v: Value, ty: Type) -> Applied<Term> {
        let c = Constant {
            ty,
            value: scalar::numeric(v),
        };
        let d = self.interner.intern_datum(&c);
        self.theory.make_const(d)
    }

    #[inline]
    pub(crate) fn make_const(&mut self, c: &Constant) -> Applied<Term> {
        let d = self.interner.intern_datum(c);
        self.theory.make_const(d)
    }

    fn ensure_children_meta(&mut self, idx: Option<Applied<Term>>, xs: &[Applied<Term>]) {
        let missing = |s: &Self, t: Applied<Term>| {
            let r = s.theory.uf.term_.find_root_imm(t.id);
            s.theory.term_meta_.get_analysis(r).is_none()
        };
        let needs_canon =
            idx.is_some_and(|i| missing(self, i)) || xs.iter().any(|&x| missing(self, x));
        if needs_canon {
            self.theory.canonicalize(&mut self.interner);
            self.sync_enodes();
        }
    }

    pub(crate) fn make_switch(
        &mut self,
        idx: Applied<Term>,
        xs: &[Applied<Term>],
    ) -> Applied<Term> {
        self.ensure_children_meta(Some(idx), xs);
        let idx = self.theory.find(idx);
        let canon_xs: Vec<Applied<Term>> = xs.iter().map(|&x| self.theory.find(x)).collect();
        if let Some(target) = self.try_fold_switch(idx, &canon_xs) {
            return target;
        }
        let v = make_term_list(&mut self.theory, &canon_xs);
        let t = self.theory.make_switch(idx, v);
        let meta = self.compute_select_list_meta(idx, &canon_xs);
        self.theory.insert_term_meta((t, meta));
        t
    }

    pub(crate) fn make_items(&mut self, xs: &[Applied<Term>]) -> Applied<Term> {
        self.ensure_children_meta(None, xs);
        let canon_xs: Vec<Applied<Term>> = xs.iter().map(|&x| self.theory.find(x)).collect();
        let v = make_term_list(&mut self.theory, &canon_xs);
        let t = self.theory.make_items(v);
        let meta = self.compute_items_meta(&canon_xs);
        self.theory.insert_term_meta((t, meta));
        t
    }

    pub(crate) fn make_pick(&mut self, idx: Applied<Term>, xs: &[Applied<Term>]) -> Applied<Term> {
        self.ensure_children_meta(Some(idx), xs);
        let idx = self.theory.find(idx);
        let canon_xs: Vec<Applied<Term>> = xs.iter().map(|&x| self.theory.find(x)).collect();
        if let Some(target) = self.try_fold_pick(idx, &canon_xs) {
            return target;
        }
        let v = make_term_list(&mut self.theory, &canon_xs);
        let t = self.theory.make_pick(idx, v);
        let meta = self.compute_select_list_meta(idx, &canon_xs);
        self.theory.insert_term_meta((t, meta));
        t
    }

    pub(crate) fn make_fold(
        &mut self,
        op: Reducer,
        s: Slot,
        j: Applied<Term>,
        body: Applied<Term>,
        filter: Applied<Term>,
        default: Applied<Term>,
    ) -> Applied<Term> {
        let t = self
            .theory
            .make_fold(Name::from(op), s, j, body, filter, default);
        if op == Reducer::Sum {
            self.pending_center_folds.push(t);
        }
        t
    }

    /// Legalize `Unary::Len` on local arrays (`Items`, `Fold Table/RunningSum`,
    /// `Choose`, `Switch`) or emit `Unary(Len, a)`.
    pub(crate) fn make_unary_legal(&mut self, op: Unary, a: Applied<Term>) -> Applied<Term> {
        if op == Unary::Len
            && let Some(res) = self.try_legal_len(a)
        {
            return res;
        }
        self.theory.make_unary(Name::from(op), a)
    }

    /// Legalize `Binary::Index` on local arrays (`Items`, `Fold Table/RunningSum`,
    /// `Choose`, `Switch`) or emit `Binary(Index, a, i)`.
    pub(crate) fn make_binary_legal(
        &mut self,
        op: Binary,
        a: Applied<Term>,
        b: Applied<Term>,
    ) -> Applied<Term> {
        if op == Binary::Index
            && let Some(res) = self.try_legal_index(a, b)
        {
            return res;
        }
        self.theory.make_binary(Name::from(op), a, b)
    }

    fn is_local_array_rec(&self, id: Term) -> bool {
        let Some(shape) = self.shape_enode_by_root(id) else {
            return false;
        };
        match shape.node {
            TermEnode::Items(_) => true,
            TermEnode::Fold(Name::Table | Name::RunningSum, ..) => true,
            TermEnode::Choose(_, a, b) => {
                self.is_local_array_rec(a.id) || self.is_local_array_rec(b.id)
            }
            TermEnode::Switch(_, xs) => {
                let elems =
                    expand_term_list_readonly(&self.theory.uf.slots, &self.list_shapes, xs, &[]);
                elems.iter().any(|&(arm, _)| self.is_local_array_rec(arm))
            }
            _ => false,
        }
    }

    fn try_length_expr(&mut self, a: Applied<Term>) -> Option<Applied<Term>> {
        let TermEnode::Fold(op, _, j, _, _, _) = self.enode_mut(a)? else {
            return None;
        };
        if !matches!(op, Name::Table | Name::RunningSum) {
            return None;
        }
        let TermEnode::Index(_, start, end, _, _) = self.enode_mut(j)? else {
            return None;
        };
        let max = self.theory.make_binary(Name::Max, end, start);
        let span = self.theory.make_binary(Name::Subtract, max, start);
        if op == Name::RunningSum {
            let io = self.theory.global_io();
            Some(self.theory.make_binary(Name::Add, span, io))
        } else {
            Some(span)
        }
    }

    fn try_legal_len(&mut self, a: Applied<Term>) -> Option<Applied<Term>> {
        let node = self.enode_mut(a)?;
        if let TermEnode::Items(xs) = node {
            let elems = expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
            return Some(self.const_val(Value::Int(elems.len() as i32)));
        }
        if let Some(count) = self.try_length_expr(a) {
            return Some(count);
        }
        if self.is_local_array_rec(a.id) {
            match node {
                TermEnode::Choose(c, x, y) => {
                    let lx = self.make_unary_legal(Unary::Len, x);
                    let ly = self.make_unary_legal(Unary::Len, y);
                    return Some(self.theory.make_choose(c, lx, ly));
                }
                TermEnode::Switch(j, xs) => {
                    let elems = expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
                    let ys: Vec<Applied<Term>> = elems
                        .into_iter()
                        .map(|x| self.make_unary_legal(Unary::Len, x))
                        .collect();
                    return Some(self.make_switch(j, &ys));
                }
                _ => {}
            }
        }
        None
    }

    fn try_legal_index(&mut self, a: Applied<Term>, i: Applied<Term>) -> Option<Applied<Term>> {
        let node = self.enode_mut(a)?;
        if let TermEnode::Items(xs) = node {
            let elems = expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
            return Some(self.make_pick(i, &elems));
        }
        if let Some(count) = self.try_length_expr(a) {
            let elem_ty = self.ty(a).element_type();
            let iz = self.theory.global_iz();
            let io = self.theory.global_io();
            let last = self.theory.make_binary(Name::Subtract, count, io);
            let capped = self.theory.make_binary(Name::Min, i, last);
            let at = self.theory.make_binary(Name::Max, capped, iz);
            let nonempty = self.theory.make_binary(Name::Greater, count, iz);
            let entry = self.theory.make_binary(Name::Entry, a, at);
            let def = self.const_typed(elem_ty.default_value(), elem_ty);
            return Some(self.theory.make_choose(nonempty, entry, def));
        }
        if self.is_local_array_rec(a.id) {
            match node {
                TermEnode::Choose(c, x, y) => {
                    let ix = self.make_binary_legal(Binary::Index, x, i);
                    let iy = self.make_binary_legal(Binary::Index, y, i);
                    return Some(self.theory.make_choose(c, ix, iy));
                }
                TermEnode::Switch(j, xs) => {
                    let elems = expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
                    let ys: Vec<Applied<Term>> = elems
                        .into_iter()
                        .map(|x| self.make_binary_legal(Binary::Index, x, i))
                        .collect();
                    return Some(self.make_switch(j, &ys));
                }
                _ => {}
            }
        }
        None
    }

    /// Canonicalize `self.theory`, tighten `includes_center` fold bounds,
    /// and sync the canonical enode cache.
    pub(crate) fn canonicalize(&mut self) {
        self.theory.canonicalize(&mut self.interner);
        self.sync_enodes();

        // Tighten `Fold(Sum)` bounds when the filter includes the pixel center.
        let mut any_center = false;
        if !self.pending_center_folds.is_empty() {
            let pending = std::mem::take(&mut self.pending_center_folds);
            for raw_t in pending {
                let ct = self.theory.find(raw_t);
                if let Some(TermEnode::Fold(Name::Sum, _, j, body, filter, _)) = self.enode_mut(ct)
                    && self.includes_center(j, filter)
                {
                    let cur = self.meta(ct);
                    let mb = self.meta(body);
                    let mj = self.meta(j);
                    let lo_hi_count =
                        if let Some(TermEnode::Index(_, start, end, _, _)) = self.enode_mut(j) {
                            Band::cardinality(self.bounds(start), self.bounds(end))
                        } else {
                            Band::Scalar(mj.iter_count)
                        };
                    let n = lo_hi_count.intersect(Band::scalar(1.0, f64::INFINITY, false));
                    let new_bounds = if *self.interner.ty_ref(mb.ty) == Type::Int {
                        mb.bounds.times(n).wrap()
                    } else {
                        mb.bounds.times(n)
                    };
                    let tightened = Band::intersect(cur.bounds, new_bounds);
                    if tightened != cur.bounds {
                        let mut next = cur;
                        next.bounds = tightened;
                        self.theory.insert_term_meta((ct, next));
                        any_center = true;
                    }
                }
            }
        }

        if any_center {
            self.theory.canonicalize(&mut self.interner);
            self.sync_enodes();
        }
    }

    fn try_fold_switch(
        &mut self,
        idx: Applied<Term>,
        elems: &[Applied<Term>],
    ) -> Option<Applied<Term>> {
        if let Some(first) = elems.first().copied()
            && elems
                .iter()
                .all(|&x| self.theory.find(x) == self.theory.find(first))
        {
            return Some(first);
        }
        let ci = self.as_const(idx)?;
        let (Type::Enum(names), Value::Enum(name)) = (&ci.ty, &ci.value) else {
            return None;
        };
        let arm = names.iter().position(|n| n == name)?;
        elems.get(arm).copied()
    }

    fn try_fold_pick(
        &mut self,
        idx: Applied<Term>,
        elems: &[Applied<Term>],
    ) -> Option<Applied<Term>> {
        if let Some(first) = elems.first().copied()
            && elems
                .iter()
                .all(|&x| self.theory.find(x) == self.theory.find(first))
        {
            return Some(first);
        }
        let ci = self.as_const(idx)?;
        let i = scalar::as_int(&ci.value)?;
        if elems.is_empty() {
            return None;
        }
        let clamped = donder_language::sampling::clamp_array_index(i, elems.len());
        elems.get(clamped).copied()
    }

    fn compute_select_list_meta(
        &mut self,
        idx: Applied<Term>,
        elems: &[Applied<Term>],
    ) -> TermMeta {
        let mi = self.meta(idx);
        let mut st = mi.min_stage;
        let mut flags = mi.flags & (META_HAS_ORDERED | META_HAS_VARYING);
        let mut bounds: Option<Band> = None;
        let ty = elems
            .first()
            .map_or(donder_esat::engine::TY_VOID, |&e| self.meta(e).ty);
        for &e in elems {
            let me = self.meta(e);
            st = st.max(me.min_stage);
            flags |= me.flags & (META_HAS_ORDERED | META_HAS_VARYING);
            bounds = Some(match bounds {
                Some(b) => b.union(me.bounds),
                None => me.bounds,
            });
        }
        TermMeta::with_facts(ty, st, bounds.unwrap_or(Band::ANY), flags)
    }

    fn compute_items_meta(&mut self, elems: &[Applied<Term>]) -> TermMeta {
        let mut st = 0u8;
        let mut flags = 0u8;
        let mut elem_bounds: Option<Band> = None;
        let elem_ty = elems.first().map_or(Type::Void, |&e| self.ty(e).clone());
        let arr_ty = Type::array(elem_ty);
        let ty_id = self.interner.intern_ty(&arr_ty);
        for &e in elems {
            let me = self.meta(e);
            st = st.max(me.min_stage);
            flags |= me.flags & (META_HAS_ORDERED | META_HAS_VARYING);
            elem_bounds = Some(match elem_bounds {
                Some(b) => b.union(me.bounds),
                None => me.bounds,
            });
        }
        let len_band = Band::scalar(elems.len() as f64, elems.len() as f64, false);
        let bounds = Band::list_range(len_band, elem_bounds.unwrap_or(Band::ANY));
        TermMeta::with_facts(ty_id, st, bounds, flags)
    }

    fn sync_enodes(&mut self) {
        let n_terms = self.theory.uf.term_.len();
        let cur_ts = self.theory.latest_timestamp();
        let cur_uprooted = self.theory.uf.term_.total_uprooted();
        let n_lists = self.theory.uf.term_list_.len();
        let any_uprooted = cur_uprooted != self.last_uproot_cursor;

        if n_lists != self.last_list_len || any_uprooted {
            self.list_shapes = collect_term_list_shapes(&self.theory);
            self.last_list_len = n_lists;
        }

        if cur_ts == self.last_sync_ts && !any_uprooted && n_terms == self.enodes.len() {
            return;
        }

        if self.enodes.len() < n_terms {
            self.enodes.resize(n_terms, None);
        }

        if any_uprooted {
            let mut migrated: Vec<(u32, ShapeEnode)> = Vec::new();
            for &raw_u in self.theory.uf.term_.uprooted_since(self.last_uproot_cursor) {
                if let Some(shape) = self.enodes.get_mut(raw_u as usize).and_then(Option::take) {
                    migrated.push((raw_u, shape));
                }
            }
            for (raw_u, shape) in migrated {
                let canon = self.theory.uf.term_.find_applied(
                    &mut self.theory.uf.slots,
                    Applied::new(Term(raw_u), shape.val_map),
                );
                if enode_has_dangling_slot(&self.theory.uf.slots, canon.map, shape.node) {
                    continue;
                }
                if let Some(slot) = self.enodes.get_mut(canon.id.0 as usize) {
                    let better = match slot {
                        None => true,
                        Some(cur) => enode_rank(shape.node) < enode_rank(cur.node),
                    };
                    if better {
                        *slot = Some(ShapeEnode {
                            val_map: canon.map,
                            node: shape.node,
                        });
                    }
                }
            }
        }

        let uf = &self.theory.uf.term_;
        let slots = &self.theory.uf.slots;
        let enodes = &mut self.enodes;
        self.theory
            .for_each_term_enode_since(self.last_sync_ts, |val, node| {
                if enode_has_dangling_slot(slots, val.map, node) {
                    return;
                }
                let root = uf.find_root_imm(val.id).0 as usize;
                if let Some(slot) = enodes.get_mut(root) {
                    let better = match slot {
                        None => true,
                        Some(cur) => enode_rank(node) <= enode_rank(cur.node),
                    };
                    if better {
                        *slot = Some(ShapeEnode {
                            val_map: val.map,
                            node,
                        });
                    }
                }
            });

        self.last_sync_ts = cur_ts;
        self.last_uproot_cursor = cur_uprooted;
    }

    /// Check if a `Fold` filter has the center-including window pattern
    /// `0 <= (j + PixelIndex) && (j + PixelIndex) < TargetCount`.
    pub(crate) fn includes_center(&self, j: Applied<Term>, filter: Applied<Term>) -> bool {
        let j_root = self.theory.uf.term_.find_root_imm(j.id);
        let no_root = self
            .theory
            .uf
            .term_
            .find_root_imm(self.theory.global_no().id);
        let iz_root = self
            .theory
            .uf
            .term_
            .find_root_imm(self.theory.global_iz().id);
        let Some(ShapeEnode {
            node: TermEnode::Choose(cond, then_arm, else_arm),
            ..
        }) = self.shape_enode(filter)
        else {
            return false;
        };
        if self.theory.uf.term_.find_root_imm(else_arm.id) != no_root {
            return false;
        }
        let Some(ShapeEnode {
            node: TermEnode::Binary(Name::GreaterEqual, at1, zero),
            ..
        }) = self.shape_enode(cond)
        else {
            return false;
        };
        if self.theory.uf.term_.find_root_imm(zero.id) != iz_root {
            return false;
        }
        let Some(ShapeEnode {
            node: TermEnode::Binary(Name::Less, at2, count),
            ..
        }) = self.shape_enode(then_arm)
        else {
            return false;
        };
        let at1_r = self.theory.uf.term_.find_root_imm(at1.id);
        let at2_r = self.theory.uf.term_.find_root_imm(at2.id);
        if at1_r != at2_r {
            return false;
        }
        if !matches!(
            self.shape_enode(count),
            Some(ShapeEnode {
                node: TermEnode::Context(Name::TargetCount),
                ..
            })
        ) {
            return false;
        }
        match self.shape_enode_by_root(at1_r) {
            Some(ShapeEnode {
                node: TermEnode::Binary(Name::Add, a, b),
                ..
            }) => {
                let ar = self.theory.uf.term_.find_root_imm(a.id);
                let br = self.theory.uf.term_.find_root_imm(b.id);
                let is_px = |r: Term| {
                    matches!(
                        self.shape_enode_by_root(r),
                        Some(ShapeEnode {
                            node: TermEnode::Context(Name::PixelIndex),
                            ..
                        })
                    )
                };
                (ar == j_root && is_px(br)) || (br == j_root && is_px(ar))
            }
            _ => false,
        }
    }

    /// Proven upper bound on iterations of an `Index` term.
    pub(crate) fn index_capacity(&mut self, index: Applied<Term>) -> u32 {
        let Some(TermEnode::Index(_, start, end, _, limit)) = self.enode_mut(index) else {
            return u32::MAX;
        };
        let count = Band::cardinality(self.bounds(start), self.bounds(end));
        (limit as u32).min(count.upper_int())
    }

    /// Static pixel-varying loop repeat count for specialization priority.
    pub(crate) fn static_loop_repeats(&self, root: Applied<Term>) -> u128 {
        let mut visited: HashSet<Term> = HashSet::new();
        let mut stack = vec![self.theory.uf.term_.find_root_imm(root.id)];
        let mut total = 0u128;
        while let Some(r) = stack.pop() {
            if !visited.insert(r) {
                continue;
            }
            let Some(shape) = self.shape_enode_by_root(r) else {
                continue;
            };
            match shape.node {
                TermEnode::Fold(_, _, j, body, filter, default) => {
                    if self.meta_of_root(body.id).min_stage >= 4
                        && let Some(ShapeEnode {
                            node: TermEnode::Index(_, start, end, _, _),
                            ..
                        }) = self.shape_enode_by_root(j.id)
                        && let (Some(lc), Some(hc)) = (self.as_const(start), self.as_const(end))
                        && let (Some(l), Some(h)) =
                            (scalar::as_int(&lc.value), scalar::as_int(&hc.value))
                    {
                        total = total.saturating_add((i64::from(h) - i64::from(l)).max(0) as u128);
                    }
                    stack.push(self.theory.uf.term_.find_root_imm(j.id));
                    stack.push(self.theory.uf.term_.find_root_imm(body.id));
                    stack.push(self.theory.uf.term_.find_root_imm(filter.id));
                    stack.push(self.theory.uf.term_.find_root_imm(default.id));
                }
                _ => self.for_each_child_root(shape.node, |c| stack.push(c)),
            }
        }
        total
    }

    pub(crate) fn for_each_child_root(&self, node: TermEnode, mut f: impl FnMut(Term)) {
        let uf = &self.theory.uf.term_;
        match node {
            TermEnode::Absent()
            | TermEnode::Const(_)
            | TermEnode::Param(..)
            | TermEnode::Integral(..)
            | TermEnode::Context(_)
            | TermEnode::Neighbor(_) => {}
            TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) | TermEnode::ReadSig(_, _, a) => {
                f(uf.find_root_imm(a.id));
            }
            TermEnode::Binary(_, a, b)
            | TermEnode::Index(_, a, b, _, _)
            | TermEnode::Scan(_, _, _, a, b)
            | TermEnode::ScanSig(_, _, a, b) => {
                f(uf.find_root_imm(a.id));
                f(uf.find_root_imm(b.id));
            }
            TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
                f(uf.find_root_imm(a.id));
                f(uf.find_root_imm(b.id));
                f(uf.find_root_imm(c.id));
            }
            TermEnode::Quaternary(_, a, b, c, d)
            | TermEnode::Tap(_, _, _, a, b, c, d)
            | TermEnode::TapSig(_, _, a, b, c, d) => {
                f(uf.find_root_imm(a.id));
                f(uf.find_root_imm(b.id));
                f(uf.find_root_imm(c.id));
                f(uf.find_root_imm(d.id));
            }
            TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
                f(uf.find_root_imm(x.id));
                for (e, _) in
                    expand_term_list_readonly(&self.theory.uf.slots, &self.list_shapes, xs, &[])
                {
                    f(uf.find_root_imm(e));
                }
            }
            TermEnode::Items(xs) => {
                for (e, _) in
                    expand_term_list_readonly(&self.theory.uf.slots, &self.list_shapes, xs, &[])
                {
                    f(uf.find_root_imm(e));
                }
            }
            TermEnode::Fold(_, _, j, b, flt, d)
            | TermEnode::GuardedFold(_, _, j, b, flt, d, _)
            | TermEnode::PackedFold(_, _, j, b, flt, d, _) => {
                f(uf.find_root_imm(j.id));
                f(uf.find_root_imm(b.id));
                f(uf.find_root_imm(flt.id));
                f(uf.find_root_imm(d.id));
            }
        }
    }

    /// Lower a checked surface definition directly into `self.theory`,
    /// returning `(canonical_root, env, inputs)`.
    pub(crate) fn lower_definition(
        &mut self,
        scope: u32,
        def: &CheckedDefinition,
    ) -> (Applied<Term>, Env, u32) {
        let body = def.body();
        let g = body.graph;
        let env = self.intern_env(EnvSpec::Local {
            scope,
            params: param_keys(g.params()),
        });
        let none_term = self.theory.global_none();
        let mut values: Vec<Applied<Term>> = Vec::with_capacity(g.nodes().len());
        let mut indices: Vec<(Slot, Applied<Term>)> = Vec::new();
        for n in g.nodes() {
            let t = match *g.op(n) {
                SurfaceOp::Call { body, .. } => values[body.index()],
                SurfaceOp::Constant(ref c) => self.make_const(c),
                SurfaceOp::Param(i) => self.theory.make_param(env, i64::from(i)),
                SurfaceOp::ParamIntegral(i) => self.theory.make_integral(env, i64::from(i)),
                SurfaceOp::Context(k) => self.theory.make_context(Name::from(k)),
                SurfaceOp::Unary(k, a) => {
                    let ea = values[a.index()];
                    self.theory.make_unary(Name::from(k), ea)
                }
                SurfaceOp::Binary(k, a, b) => {
                    let ea = values[a.index()];
                    let eb = values[b.index()];
                    self.theory.make_binary(Name::from(k), ea, eb)
                }
                SurfaceOp::Ternary(k, a, b, c) => {
                    let ea = values[a.index()];
                    let eb = values[b.index()];
                    let ec = values[c.index()];
                    self.theory.make_ternary(Name::from(k), ea, eb, ec)
                }
                SurfaceOp::Quaternary(k, a, b, c, d) => {
                    let ea = values[a.index()];
                    let eb = values[b.index()];
                    let ec = values[c.index()];
                    let ed = values[d.index()];
                    self.theory.make_quaternary(Name::from(k), ea, eb, ec, ed)
                }
                SurfaceOp::Select(c, a, b) => {
                    let ec = values[c.index()];
                    let ea = values[a.index()];
                    let eb = values[b.index()];
                    self.theory.make_choose(ec, ea, eb)
                }
                SurfaceOp::Switch { index, ref arms } => {
                    let ex = values[index.index()];
                    let xs: Vec<Applied<Term>> = arms.iter().map(|&a| values[a.index()]).collect();
                    self.make_switch(ex, &xs)
                }
                SurfaceOp::Items(ref items) => {
                    let xs: Vec<Applied<Term>> = items.iter().map(|&a| values[a.index()]).collect();
                    self.make_items(&xs)
                }
                SurfaceOp::LoopIndex(id) => {
                    let r = g.loop_(id);
                    let lo = values[r.start.index()];
                    let hi = values[r.end.index()];
                    let s = self.theory.fresh_slot();
                    let j = self
                        .theory
                        .make_index(s, lo, hi, false, i64::from(u32::MAX));
                    debug_assert_eq!(indices.len(), id.index());
                    indices.push((s, j));
                    j
                }
                SurfaceOp::Reduce(id) => {
                    let r = g.loop_(id);
                    let (s, j) = indices[id.index()];
                    let eb = values[r.body.index()];
                    let ef = r.filter.map_or(none_term, |f| values[f.index()]);
                    let ed = r.default.map_or(none_term, |d| values[d.index()]);
                    self.make_fold(r.reducer, s, j, eb, ef, ed)
                }
                SurfaceOp::Read { input, pixel } => {
                    let (mode, idx) = match pixel {
                        SignalPixel::Current => (Name::Current, none_term),
                        SignalPixel::Local(i) => (Name::Local, values[i.index()]),
                        SignalPixel::Shifted(i, edges) => (Name::from(edges), values[i.index()]),
                    };
                    self.theory.make_read(env, i64::from(input), mode, idx)
                }
                SurfaceOp::Neighbor => self.theory.make_neighbor(env),
                SurfaceOp::Scan {
                    input,
                    direction,
                    decay,
                    contribution,
                } => {
                    let ed = values[decay.index()];
                    let eb = values[contribution.index()];
                    self.theory
                        .make_scan(env, i64::from(input), Name::from(direction), ed, eb)
                }
            };
            values.push(t);
        }
        let raw_root = values[body.root.index()];
        self.canonicalize();
        let legal_root = self.legalize_local_arrays(raw_root);
        let canon = self.find(legal_root);
        (canon, env, g.inputs())
    }

    /// Legalize `Unary::Len` / `Binary::Index` on local arrays (`Items`,
    /// `Fold Table/RunningSum`, `Choose`, `Switch`) after lowering, leaving
    /// `Integral` intact so invocation binding can substitute automated integrals.
    pub(crate) fn legalize_local_arrays(&mut self, root: Applied<Term>) -> Applied<Term> {
        let mut memo = HashMap::new();
        let out = self.legalize_rec(root, false, &mut memo);
        if out != root {
            self.canonicalize();
            self.find(out)
        } else {
            self.find(root)
        }
    }

    /// Legalize both local arrays AND open `Integral(env, i) -> Param(env, i) * Time`
    /// (used for standalone open definitions).
    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn legalize_open(&mut self, root: Applied<Term>) -> Applied<Term> {
        let mut memo = HashMap::new();
        let out = self.legalize_rec(root, true, &mut memo);
        if out != root {
            self.canonicalize();
            self.find(out)
        } else {
            self.find(root)
        }
    }

    fn legalize_rec(
        &mut self,
        t: Applied<Term>,
        lower_integrals: bool,
        memo: &mut HashMap<Applied<Term>, Applied<Term>>,
    ) -> Applied<Term> {
        let ct = self.find(t);
        if let Some(&mapped) = memo.get(&ct) {
            return mapped;
        }
        let Some(node) = self.enode_mut(ct) else {
            return ct;
        };
        let out = match node {
            TermEnode::Absent()
            | TermEnode::Const(_)
            | TermEnode::Param(..)
            | TermEnode::Context(_)
            | TermEnode::Neighbor(_) => ct,
            TermEnode::Integral(e, i) => {
                if lower_integrals {
                    let p = self.theory.make_param(e, i);
                    let now = self.theory.make_context(Name::Time);
                    self.theory.make_binary(Name::Multiply, p, now)
                } else {
                    ct
                }
            }
            TermEnode::Unary(op, a) => {
                let na = self.legalize_rec(a, lower_integrals, memo);
                let u = Unary::from(op);
                if u == Unary::Len {
                    if self.shape_enode(na).is_none() {
                        self.canonicalize();
                    }
                    let na = self.find(na);
                    self.make_unary_legal(u, na)
                } else if na == self.find(a) {
                    ct
                } else {
                    self.theory.make_unary(op, na)
                }
            }
            TermEnode::Binary(op, a, b) => {
                let na = self.legalize_rec(a, lower_integrals, memo);
                let nb = self.legalize_rec(b, lower_integrals, memo);
                let k = Binary::from(op);
                if k == Binary::Index {
                    if self.shape_enode(na).is_none() {
                        self.canonicalize();
                    }
                    let na = self.find(na);
                    let nb = self.find(nb);
                    self.make_binary_legal(k, na, nb)
                } else if na == self.find(a) && nb == self.find(b) {
                    ct
                } else {
                    self.theory.make_binary(op, na, nb)
                }
            }
            TermEnode::Ternary(op, a, b, c) => {
                let na = self.legalize_rec(a, lower_integrals, memo);
                let nb = self.legalize_rec(b, lower_integrals, memo);
                let nc = self.legalize_rec(c, lower_integrals, memo);
                if na == self.find(a) && nb == self.find(b) && nc == self.find(c) {
                    ct
                } else {
                    self.theory.make_ternary(op, na, nb, nc)
                }
            }
            TermEnode::Quaternary(op, a, b, c, d) => {
                let na = self.legalize_rec(a, lower_integrals, memo);
                let nb = self.legalize_rec(b, lower_integrals, memo);
                let nc = self.legalize_rec(c, lower_integrals, memo);
                let nd = self.legalize_rec(d, lower_integrals, memo);
                if na == self.find(a)
                    && nb == self.find(b)
                    && nc == self.find(c)
                    && nd == self.find(d)
                {
                    ct
                } else {
                    self.theory.make_quaternary(op, na, nb, nc, nd)
                }
            }
            TermEnode::Choose(c, a, b) => {
                let nc = self.legalize_rec(c, lower_integrals, memo);
                let na = self.legalize_rec(a, lower_integrals, memo);
                let nb = self.legalize_rec(b, lower_integrals, memo);
                if nc == self.find(c) && na == self.find(a) && nb == self.find(b) {
                    ct
                } else {
                    self.theory.make_choose(nc, na, nb)
                }
            }
            TermEnode::Switch(x, xs) => {
                let nx = self.legalize_rec(x, lower_integrals, memo);
                let elems = expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
                let nxs: Vec<Applied<Term>> = elems
                    .iter()
                    .map(|&e| self.legalize_rec(e, lower_integrals, memo))
                    .collect();
                if nx == self.find(x)
                    && nxs
                        .iter()
                        .zip(elems.iter())
                        .all(|(&a, &b)| a == self.find(b))
                {
                    ct
                } else {
                    self.make_switch(nx, &nxs)
                }
            }
            TermEnode::Items(xs) => {
                let elems = expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
                let nxs: Vec<Applied<Term>> = elems
                    .iter()
                    .map(|&e| self.legalize_rec(e, lower_integrals, memo))
                    .collect();
                if nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == self.find(b))
                {
                    ct
                } else {
                    self.make_items(&nxs)
                }
            }
            TermEnode::Pick(x, xs) => {
                let nx = self.legalize_rec(x, lower_integrals, memo);
                let elems = expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
                let nxs: Vec<Applied<Term>> = elems
                    .iter()
                    .map(|&e| self.legalize_rec(e, lower_integrals, memo))
                    .collect();
                if nx == self.find(x)
                    && nxs
                        .iter()
                        .zip(elems.iter())
                        .all(|(&a, &b)| a == self.find(b))
                {
                    ct
                } else {
                    self.make_pick(nx, &nxs)
                }
            }
            TermEnode::Index(s, lo, hi, shared, limit) => {
                let nlo = self.legalize_rec(lo, lower_integrals, memo);
                let nhi = self.legalize_rec(hi, lower_integrals, memo);
                if nlo == self.find(lo) && nhi == self.find(hi) {
                    ct
                } else {
                    self.theory.make_index(s, nlo, nhi, shared, limit)
                }
            }
            TermEnode::Fold(op, s, j, body, filter, default) => {
                let nj = self.legalize_rec(j, lower_integrals, memo);
                let nb = self.legalize_rec(body, lower_integrals, memo);
                let nf = self.legalize_rec(filter, lower_integrals, memo);
                let nd = self.legalize_rec(default, lower_integrals, memo);
                if nj == self.find(j)
                    && nb == self.find(body)
                    && nf == self.find(filter)
                    && nd == self.find(default)
                {
                    ct
                } else {
                    self.make_fold(Reducer::from(op), s, nj, nb, nf, nd)
                }
            }
            TermEnode::Read(e, port, mode, idx) => {
                let ni = self.legalize_rec(idx, lower_integrals, memo);
                if ni == self.find(idx) {
                    ct
                } else {
                    self.theory.make_read(e, port, mode, ni)
                }
            }
            TermEnode::Scan(e, port, dir, decay, body) => {
                let nd = self.legalize_rec(decay, lower_integrals, memo);
                let nb = self.legalize_rec(body, lower_integrals, memo);
                if nd == self.find(decay) && nb == self.find(body) {
                    ct
                } else {
                    self.theory.make_scan(e, port, dir, nd, nb)
                }
            }
            _ => ct,
        };
        memo.insert(ct, out);
        out
    }
}

/// Rank enodes so canonical selection prefers simpler/leaf forms (especially `Const`)
/// over compound terms in the same e-class.
#[inline]
fn enode_rank(node: TermEnode) -> u8 {
    match node {
        TermEnode::Const(_) => 0,
        TermEnode::Absent() => 1,
        TermEnode::Param(..) | TermEnode::Context(_) | TermEnode::Neighbor(_) => 2,
        TermEnode::Index(..) => 3,
        _ => 4,
    }
}

pub(crate) fn param_keys(params: &[Param]) -> Box<[ParamKey]> {
    params
        .iter()
        .map(|p| ParamKey {
            ty: p.ty.clone(),
            domain: p.domain,
            bounds: Band::Scalar(
                p.range
                    .map_or(Interval::ANY, |(a, b)| Interval::new(a, b, false)),
            ),
        })
        .collect()
}

/// Lower a [`CheckedDefinition`] directly into a fresh unoptimized baseline
/// [`Theory`] + [`SearchInterner`] + canonical enode/meta tables (applying ONLY
/// mandatory `step_legal`: `Integral`, `Len`, `Index` on local arrays — ZERO
/// algebraic simplification) so `Slots::assign_from_theory` can emit the exact
/// baseline schedule without `ir::Arena`.
#[cfg(any(test, feature = "tooling"))]
pub(crate) struct BaselineTheory {
    pub(crate) theory: Theory,
    pub(crate) interner: SearchInterner,
    pub(crate) root: Applied<Term>,
    pub(crate) best: Vec<Option<(u128, ShapeEnode)>>,
    pub(crate) list_shapes: Vec<Option<(SlotMapId, TermListEnode)>>,
    pub(crate) meta: Vec<TermMeta>,
}

#[cfg(any(test, feature = "tooling"))]
pub(crate) fn lower_definition_baseline(def: &CheckedDefinition) -> BaselineTheory {
    let body = def.body();
    let g = body.graph;
    let mut interner = SearchInterner::new();
    let mut theory = Theory::new(&mut interner);
    theory.canonicalize(&mut interner);

    let env: Env = theory.make();
    let pkeys = param_keys(g.params());
    for (slot, pk) in pkeys.iter().enumerate() {
        let ty_id = interner.intern_ty(&pk.ty);
        interner.register_param(
            env.0,
            slot as u32,
            ty_id,
            stage(pk.domain),
            is_varying_domain(pk.domain),
            pk.bounds,
        );
    }

    struct Builder<'a> {
        theory: &'a mut Theory,
        interner: &'a mut SearchInterner,
        best: Vec<Option<(u128, ShapeEnode)>>,
        list_shapes: Vec<Option<(SlotMapId, TermListEnode)>>,
        meta: Vec<TermMeta>,
        types: Vec<Type>,
    }

    impl Builder<'_> {
        fn record(
            &mut self,
            t: Applied<Term>,
            node: TermEnode,
            ty: Type,
            st: u8,
            bounds: Band,
            flags: u8,
        ) -> Applied<Term> {
            let idx = t.id.0 as usize;
            if idx >= self.best.len() {
                self.best.resize(idx + 1, None);
                self.meta.resize(idx + 1, TermMeta::default());
                self.types.resize(idx + 1, Type::Void);
            }
            let ty_id = self.interner.intern_ty(&ty);
            let val_map = self.theory.uf.term_.live_slots(t.id);
            self.best[idx] = Some((1, ShapeEnode { val_map, node }));
            self.meta[idx] = TermMeta::with_facts(ty_id, st, bounds, flags);
            self.types[idx] = ty;
            t
        }

        fn make_list(&mut self, elems: &[Applied<Term>]) -> Applied<donder_esat::engine::TermList> {
            let mut acc = self.theory.make_term_nil();
            let nil_idx = acc.id.0 as usize;
            if nil_idx >= self.list_shapes.len() {
                self.list_shapes.resize(nil_idx + 1, None);
            }
            self.list_shapes[nil_idx] = Some((SlotMapId::EMPTY, TermListEnode::TermNil()));
            for &elem in elems.iter().rev() {
                let next = self.theory.make_term_cons(elem, acc);
                let idx = next.id.0 as usize;
                if idx >= self.list_shapes.len() {
                    self.list_shapes.resize(idx + 1, None);
                }
                let val_map = self.theory.uf.term_list_.live_slots(next.id);
                // Store node in canonical shape namespace (project children via inv(next.map) if open).
                let shape_node = if next.map == SlotMapId::EMPTY {
                    TermListEnode::TermCons(elem, acc)
                } else {
                    let inv = self.theory.uf.slots.invert(next.map);
                    let se = Applied::new(elem.id, self.theory.uf.slots.compose(elem.map, inv));
                    let sa = Applied::new(acc.id, self.theory.uf.slots.compose(acc.map, inv));
                    TermListEnode::TermCons(se, sa)
                };
                self.list_shapes[idx] = Some((val_map, shape_node));
                acc = next;
            }
            acc
        }

        fn project_shape_node(&mut self, t: Applied<Term>, node: TermEnode) -> TermEnode {
            if t.map == SlotMapId::EMPTY {
                return node;
            }
            let inv = self.theory.uf.slots.invert(t.map);
            let slots = &mut self.theory.uf.slots;
            let proj = |a: Applied<Term>, slots: &mut donder_esat::runtime::SlotMapArena| {
                if a.map == SlotMapId::EMPTY {
                    a
                } else {
                    Applied::new(a.id, slots.compose(a.map, inv))
                }
            };
            let proj_list =
                |l: Applied<donder_esat::engine::TermList>,
                 slots: &mut donder_esat::runtime::SlotMapArena| {
                    if l.map == SlotMapId::EMPTY {
                        l
                    } else {
                        Applied::new(l.id, slots.compose(l.map, inv))
                    }
                };
            match node {
                TermEnode::Unary(op, a) => TermEnode::Unary(op, proj(a, slots)),
                TermEnode::Binary(op, a, b) => {
                    TermEnode::Binary(op, proj(a, slots), proj(b, slots))
                }
                TermEnode::Ternary(op, a, b, c) => {
                    TermEnode::Ternary(op, proj(a, slots), proj(b, slots), proj(c, slots))
                }
                TermEnode::Quaternary(op, a, b, c, d) => TermEnode::Quaternary(
                    op,
                    proj(a, slots),
                    proj(b, slots),
                    proj(c, slots),
                    proj(d, slots),
                ),
                TermEnode::Choose(c, a, b) => {
                    TermEnode::Choose(proj(c, slots), proj(a, slots), proj(b, slots))
                }
                TermEnode::Switch(x, xs) => TermEnode::Switch(proj(x, slots), proj_list(xs, slots)),
                TermEnode::Items(xs) => TermEnode::Items(proj_list(xs, slots)),
                TermEnode::Pick(x, xs) => TermEnode::Pick(proj(x, slots), proj_list(xs, slots)),
                TermEnode::Index(s, lo, hi, sh, lim) => {
                    let ns = slots.apply(inv, s).unwrap_or(s);
                    TermEnode::Index(ns, proj(lo, slots), proj(hi, slots), sh, lim)
                }
                TermEnode::Fold(op, s, j, b, f, d) => {
                    // `s` is bound in `Fold`, so map `s` to canonical private slot `Slot(k)`.
                    let num_pub = slots.len_of(t.map) as u32;
                    let bound_canon = Slot(num_pub);
                    let mut pairs = slots.get(inv).to_vec();
                    pairs.push((s, bound_canon));
                    pairs.sort_unstable_by_key(|&(k, _)| k);
                    let full_inv = slots.intern_sorted(&pairs);
                    let pb = |a: Applied<Term>, slots: &mut donder_esat::runtime::SlotMapArena| {
                        if a.map == SlotMapId::EMPTY {
                            a
                        } else {
                            Applied::new(a.id, slots.compose(a.map, full_inv))
                        }
                    };
                    TermEnode::Fold(
                        op,
                        bound_canon,
                        pb(j, slots),
                        pb(b, slots),
                        pb(f, slots),
                        pb(d, slots),
                    )
                }
                TermEnode::Read(e, p, m, idx) => TermEnode::Read(e, p, m, proj(idx, slots)),
                TermEnode::Scan(e, p, d, dec, body) => {
                    TermEnode::Scan(e, p, d, proj(dec, slots), proj(body, slots))
                }
                other => other,
            }
        }

        fn add_const(&mut self, c: &Constant) -> Applied<Term> {
            let d = self.interner.intern_datum(c);
            let t = self.theory.make_const(d);
            let bounds = Band::datum(&c.value);
            self.record(t, TermEnode::Const(d), c.ty.clone(), 0, bounds, 0)
        }

        fn add_binary(&mut self, k: Binary, a: Applied<Term>, b: Applied<Term>) -> Applied<Term> {
            if k == Binary::Index
                && let Some(res) = self.try_legal_index(a, b)
            {
                return res;
            }
            let op = Name::from(k);
            let t = self.theory.make_binary(op, a, b);
            let ty = scalar_output_ty(k.output(), &self.types[a.id.0 as usize]);
            let ty_id = self.interner.intern_ty(&ty);
            let ma = self.meta[a.id.0 as usize];
            let mb = self.meta[b.id.0 as usize];
            let bounds = binary_range_impl(op, ma.bounds, mb.bounds, ma.ty, ty_id);
            let shape = self.project_shape_node(t, TermEnode::Binary(op, a, b));
            self.record(
                t,
                shape,
                ty,
                ma.min_stage.max(mb.min_stage),
                bounds,
                ma.flags | mb.flags,
            )
        }

        fn add_unary(&mut self, k: Unary, a: Applied<Term>) -> Applied<Term> {
            if k == Unary::Len
                && let Some(res) = self.try_legal_len(a)
            {
                return res;
            }
            let op = Name::from(k);
            let t = self.theory.make_unary(op, a);
            let ty = scalar_output_ty(k.output(), &self.types[a.id.0 as usize]);
            let ty_id = self.interner.intern_ty(&ty);
            let ma = self.meta[a.id.0 as usize];
            let st = match k {
                Unary::GroupMin | Unary::GroupMax => 3,
                Unary::Live => ma.min_stage.max(1),
                _ => ma.min_stage,
            };
            let bounds = unary_range_impl(op, ma.bounds, ty_id);
            let shape = self.project_shape_node(t, TermEnode::Unary(op, a));
            self.record(t, shape, ty, st, bounds, ma.flags)
        }

        fn add_choose(
            &mut self,
            c: Applied<Term>,
            a: Applied<Term>,
            b: Applied<Term>,
        ) -> Applied<Term> {
            let t = self.theory.make_choose(c, a, b);
            let ty = self.types[a.id.0 as usize].clone();
            let mc = self.meta[c.id.0 as usize];
            let ma = self.meta[a.id.0 as usize];
            let mb = self.meta[b.id.0 as usize];
            let shape = self.project_shape_node(t, TermEnode::Choose(c, a, b));
            self.record(
                t,
                shape,
                ty,
                mc.min_stage.max(ma.min_stage).max(mb.min_stage),
                ma.bounds.union(mb.bounds),
                mc.flags | ma.flags | mb.flags,
            )
        }

        fn add_switch(&mut self, x: Applied<Term>, xs: &[Applied<Term>]) -> Applied<Term> {
            let list = self.make_list(xs);
            let t = self.theory.make_switch(x, list);
            let ty = xs
                .first()
                .map_or(Type::Void, |&e| self.types[e.id.0 as usize].clone());
            let mut st = self.meta[x.id.0 as usize].min_stage;
            let mut flags = self.meta[x.id.0 as usize].flags;
            let mut bounds: Option<Band> = None;
            for &e in xs {
                let me = self.meta[e.id.0 as usize];
                st = st.max(me.min_stage);
                flags |= me.flags;
                bounds = Some(match bounds {
                    Some(b) => b.union(me.bounds),
                    None => me.bounds,
                });
            }
            let shape = self.project_shape_node(t, TermEnode::Switch(x, list));
            self.record(t, shape, ty, st, bounds.unwrap_or(Band::ANY), flags)
        }

        fn add_pick(&mut self, x: Applied<Term>, xs: &[Applied<Term>]) -> Applied<Term> {
            let list = self.make_list(xs);
            let t = self.theory.make_pick(x, list);
            let ty = xs
                .first()
                .map_or(Type::Void, |&e| self.types[e.id.0 as usize].clone());
            let mut st = self.meta[x.id.0 as usize].min_stage;
            let mut flags = self.meta[x.id.0 as usize].flags;
            let mut bounds: Option<Band> = None;
            for &e in xs {
                let me = self.meta[e.id.0 as usize];
                st = st.max(me.min_stage);
                flags |= me.flags;
                bounds = Some(match bounds {
                    Some(b) => b.union(me.bounds),
                    None => me.bounds,
                });
            }
            let shape = self.project_shape_node(t, TermEnode::Pick(x, list));
            self.record(t, shape, ty, st, bounds.unwrap_or(Band::ANY), flags)
        }

        fn lift_recorded(&mut self, a: Applied<Term>) -> Option<TermEnode> {
            let (_, shape) = self.best.get(a.id.0 as usize).copied().flatten()?;
            Some(lift_shape_enode(&mut self.theory.uf.slots, a.map, shape))
        }

        fn is_local_array(&self, id: Term) -> bool {
            let Some((_, shape)) = self.best.get(id.0 as usize).copied().flatten() else {
                return false;
            };
            match shape.node {
                TermEnode::Items(_) => true,
                TermEnode::Fold(Name::Table | Name::RunningSum, ..) => true,
                TermEnode::Choose(_, a, b) => {
                    self.is_local_array(a.id) || self.is_local_array(b.id)
                }
                TermEnode::Switch(_, xs) => {
                    let elems = expand_term_list_readonly(
                        &self.theory.uf.slots,
                        &self.list_shapes,
                        xs,
                        &[],
                    );
                    elems.iter().any(|&(arm, _)| self.is_local_array(arm))
                }
                _ => false,
            }
        }

        fn try_length_expr(&mut self, a: Applied<Term>) -> Option<Applied<Term>> {
            let TermEnode::Fold(op, _, j, _, _, _) = self.lift_recorded(a)? else {
                return None;
            };
            if !matches!(op, Name::Table | Name::RunningSum) {
                return None;
            }
            let TermEnode::Index(_, start, end, _, _) = self.lift_recorded(j)? else {
                return None;
            };
            let max = self.add_binary(Binary::Max, end, start);
            let span = self.add_binary(Binary::Subtract, max, start);
            if op == Name::RunningSum {
                let io = self.theory.global_io();
                Some(self.add_binary(Binary::Add, span, io))
            } else {
                Some(span)
            }
        }

        fn try_legal_len(&mut self, a: Applied<Term>) -> Option<Applied<Term>> {
            let node = self.lift_recorded(a)?;
            if let TermEnode::Items(xs) = node {
                let elems = expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
                return Some(self.add_const(&Constant {
                    ty: Type::Int,
                    value: Value::Int(elems.len() as i32),
                }));
            }
            if let Some(count) = self.try_length_expr(a) {
                return Some(count);
            }
            if self.is_local_array(a.id) {
                match node {
                    TermEnode::Choose(c, x, y) => {
                        let lx = self.add_unary(Unary::Len, x);
                        let ly = self.add_unary(Unary::Len, y);
                        return Some(self.add_choose(c, lx, ly));
                    }
                    TermEnode::Switch(j, xs) => {
                        let elems =
                            expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
                        let ys: Vec<_> = elems
                            .into_iter()
                            .map(|x| self.add_unary(Unary::Len, x))
                            .collect();
                        return Some(self.add_switch(j, &ys));
                    }
                    _ => {}
                }
            }
            None
        }

        fn try_legal_index(&mut self, a: Applied<Term>, i: Applied<Term>) -> Option<Applied<Term>> {
            let node = self.lift_recorded(a)?;
            if let TermEnode::Items(xs) = node {
                let elems = expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
                return Some(self.add_pick(i, &elems));
            }
            if let Some(count) = self.try_length_expr(a) {
                let elem_ty = self.types[a.id.0 as usize].element_type();
                let iz = self.theory.global_iz();
                let io = self.theory.global_io();
                let last = self.add_binary(Binary::Subtract, count, io);
                let capped = self.add_binary(Binary::Min, i, last);
                let at = self.add_binary(Binary::Max, capped, iz);
                let nonempty = self.add_binary(Binary::Greater, count, iz);
                let entry = self.add_binary(Binary::Entry, a, at);
                let def = self.add_const(&Constant {
                    ty: elem_ty.clone(),
                    value: elem_ty.default_value(),
                });
                return Some(self.add_choose(nonempty, entry, def));
            }
            if self.is_local_array(a.id) {
                match node {
                    TermEnode::Choose(c, x, y) => {
                        let ix = self.add_binary(Binary::Index, x, i);
                        let iy = self.add_binary(Binary::Index, y, i);
                        return Some(self.add_choose(c, ix, iy));
                    }
                    TermEnode::Switch(j, xs) => {
                        let elems =
                            expand_term_list(&self.list_shapes, &mut self.theory.uf.slots, xs);
                        let ys: Vec<_> = elems
                            .into_iter()
                            .map(|x| self.add_binary(Binary::Index, x, i))
                            .collect();
                        return Some(self.add_switch(j, &ys));
                    }
                    _ => {}
                }
            }
            None
        }
    }

    let n_init = theory.uf.term_.len();
    let mut best = vec![None; n_init];
    let mut meta = vec![TermMeta::default(); n_init];
    let mut types = vec![Type::Void; n_init];
    theory.for_each_term_enode(|val, node| {
        let idx = val.id.0 as usize;
        if let Some(slot) = best.get_mut(idx)
            && slot.is_none()
        {
            *slot = Some((
                1,
                ShapeEnode {
                    val_map: val.map,
                    node,
                },
            ));
        }
    });
    for (t, m) in theory.term_meta_.iter_all() {
        let idx = t.id.0 as usize;
        if idx < meta.len() {
            meta[idx] = m;
            types[idx] = interner.ty_ref(m.ty).clone();
        }
    }

    let mut b = Builder {
        theory: &mut theory,
        interner: &mut interner,
        best,
        list_shapes: Vec::new(),
        meta,
        types,
    };

    let none_term = b.theory.global_none();
    let mut values: Vec<Applied<Term>> = Vec::with_capacity(g.nodes().len());
    let mut indices: Vec<(Slot, Applied<Term>)> = Vec::new();
    for n in g.nodes() {
        let t = match *g.op(n) {
            SurfaceOp::Call { body, .. } => values[body.index()],
            SurfaceOp::Constant(ref c) => b.add_const(c),
            SurfaceOp::Param(i) => {
                let t = b.theory.make_param(env, i64::from(i));
                let pk = &pkeys[i as usize];
                let flags = if is_varying_domain(pk.domain) {
                    META_HAS_VARYING
                } else {
                    0
                };
                b.record(
                    t,
                    TermEnode::Param(env, i64::from(i)),
                    pk.ty.clone(),
                    stage(pk.domain),
                    pk.bounds,
                    flags,
                )
            }
            SurfaceOp::ParamIntegral(i) => {
                let pk = &pkeys[i as usize];
                let p = b.theory.make_param(env, i64::from(i));
                let p = b.record(
                    p,
                    TermEnode::Param(env, i64::from(i)),
                    pk.ty.clone(),
                    stage(pk.domain),
                    pk.bounds,
                    0,
                );
                let now = b.theory.make_context(Name::Time);
                let now = b.record(
                    now,
                    TermEnode::Context(Name::Time),
                    Type::Float,
                    1,
                    context_bounds_impl(Name::Time),
                    0,
                );
                b.add_binary(Binary::Multiply, p, now)
            }
            SurfaceOp::Context(k) => {
                let op = Name::from(k);
                let t = b.theory.make_context(op);
                let d = k.domain();
                let flags = if is_varying_domain(d) {
                    META_HAS_VARYING
                } else {
                    0
                };
                b.record(
                    t,
                    TermEnode::Context(op),
                    k.ty(),
                    stage(d),
                    context_bounds_impl(op),
                    flags,
                )
            }
            SurfaceOp::Unary(k, a) => b.add_unary(k, values[a.index()]),
            SurfaceOp::Binary(k, a, b_n) => b.add_binary(k, values[a.index()], values[b_n.index()]),
            SurfaceOp::Ternary(k, a, b_n, c) => {
                let ea = values[a.index()];
                let eb = values[b_n.index()];
                let ec = values[c.index()];
                let op = Name::from(k);
                let t = b.theory.make_ternary(op, ea, eb, ec);
                let ty = scalar_output_ty(k.output(), &b.types[ea.id.0 as usize]);
                let ma = b.meta[ea.id.0 as usize];
                let mb = b.meta[eb.id.0 as usize];
                let mc = b.meta[ec.id.0 as usize];
                let bounds = ternary_range_impl(op, ma.bounds, mb.bounds, mc.bounds);
                let shape = b.project_shape_node(t, TermEnode::Ternary(op, ea, eb, ec));
                b.record(
                    t,
                    shape,
                    ty,
                    ma.min_stage.max(mb.min_stage).max(mc.min_stage),
                    bounds,
                    ma.flags | mb.flags | mc.flags,
                )
            }
            SurfaceOp::Quaternary(k, a, b_n, c, d) => {
                let ea = values[a.index()];
                let eb = values[b_n.index()];
                let ec = values[c.index()];
                let ed = values[d.index()];
                let op = Name::from(k);
                let t = b.theory.make_quaternary(op, ea, eb, ec, ed);
                let ty = scalar_output_ty(k.output(), &b.types[ea.id.0 as usize]);
                let ma = b.meta[ea.id.0 as usize];
                let mb = b.meta[eb.id.0 as usize];
                let mc = b.meta[ec.id.0 as usize];
                let md = b.meta[ed.id.0 as usize];
                let shape = b.project_shape_node(t, TermEnode::Quaternary(op, ea, eb, ec, ed));
                b.record(
                    t,
                    shape,
                    ty,
                    ma.min_stage
                        .max(mb.min_stage)
                        .max(mc.min_stage)
                        .max(md.min_stage),
                    Band::ANY,
                    ma.flags | mb.flags | mc.flags | md.flags,
                )
            }
            SurfaceOp::Select(c, a, b_n) => {
                b.add_choose(values[c.index()], values[a.index()], values[b_n.index()])
            }
            SurfaceOp::Switch { index, ref arms } => {
                let ex = values[index.index()];
                let xs: Vec<_> = arms.iter().map(|&a| values[a.index()]).collect();
                b.add_switch(ex, &xs)
            }
            SurfaceOp::Items(ref items) => {
                let xs: Vec<_> = items.iter().map(|&a| values[a.index()]).collect();
                let list = b.make_list(&xs);
                let t = b.theory.make_items(list);
                let elem_ty = xs
                    .first()
                    .map_or(Type::Void, |&e| b.types[e.id.0 as usize].clone());
                let mut st = 0u8;
                let mut flags = 0u8;
                let mut elem_bounds: Option<Band> = None;
                for &e in &xs {
                    let me = b.meta[e.id.0 as usize];
                    st = st.max(me.min_stage);
                    flags |= me.flags;
                    elem_bounds = Some(match elem_bounds {
                        Some(eb) => eb.union(me.bounds),
                        None => me.bounds,
                    });
                }
                let bounds = Band::array(xs.len(), elem_bounds.unwrap_or(Band::ANY));
                let shape = b.project_shape_node(t, TermEnode::Items(list));
                b.record(t, shape, Type::array(elem_ty), st, bounds, flags)
            }
            SurfaceOp::LoopIndex(id) => {
                let r = g.loop_(id);
                let lo = values[r.start.index()];
                let hi = values[r.end.index()];
                let s = b.theory.fresh_slot();
                let j = b.theory.make_index(s, lo, hi, false, i64::from(u32::MAX));
                let mlo = b.meta[lo.id.0 as usize];
                let mhi = b.meta[hi.id.0 as usize];
                let bounds = Band::half_open(mlo.bounds, mhi.bounds);
                let shape = b
                    .project_shape_node(j, TermEnode::Index(s, lo, hi, false, i64::from(u32::MAX)));
                let j = b.record(
                    j,
                    shape,
                    Type::Int,
                    mlo.min_stage.max(mhi.min_stage),
                    bounds,
                    mlo.flags | mhi.flags,
                );
                indices.push((s, j));
                j
            }
            SurfaceOp::Reduce(id) => {
                let r = g.loop_(id);
                let (s, j) = indices[id.index()];
                let eb = values[r.body.index()];
                let ef = r.filter.map_or(none_term, |f| values[f.index()]);
                let ed = r.default.map_or(none_term, |d| values[d.index()]);
                let op = Name::from(r.reducer);
                let t = b.theory.make_fold(op, s, j, eb, ef, ed);
                let body_ty = b.types[eb.id.0 as usize].clone();
                let ty = match r.reducer {
                    Reducer::Table | Reducer::RunningSum => Type::array(body_ty.clone()),
                    _ => body_ty.clone(),
                };
                let mj = b.meta[j.id.0 as usize];
                let mb = b.meta[eb.id.0 as usize];
                let mf = b.meta[ef.id.0 as usize];
                let md = b.meta[ed.id.0 as usize];
                let mlo = b.meta[values[r.start.index()].id.0 as usize].bounds;
                let mhi = b.meta[values[r.end.index()].id.0 as usize].bounds;
                let count = Band::cardinality(mlo, mhi);
                let bounds = match r.reducer {
                    Reducer::Table => {
                        Band::list_range(count, mb.bounds.union(Band::scalar(0.0, 0.0, false)))
                    }
                    Reducer::RunningSum => {
                        let len = count.plus(Band::scalar(1.0, 1.0, false));
                        let entries = if body_ty == Type::Int && mb.bounds.is_finite() {
                            mb.bounds.times(count.zero_to()).wrap()
                        } else {
                            Band::ANY
                        };
                        Band::list_range(len, entries)
                    }
                    _ => Band::ANY,
                };
                let shape = b.project_shape_node(t, TermEnode::Fold(op, s, j, eb, ef, ed));
                b.record(
                    t,
                    shape,
                    ty,
                    mj.min_stage
                        .max(mb.min_stage)
                        .max(mf.min_stage)
                        .max(md.min_stage),
                    bounds,
                    mj.flags | mb.flags | mf.flags | md.flags | META_HAS_ORDERED,
                )
            }
            SurfaceOp::Read { input, pixel } => {
                let (mode, idx) = match pixel {
                    SignalPixel::Current => (Name::Current, none_term),
                    SignalPixel::Local(i) => (Name::Local, values[i.index()]),
                    SignalPixel::Shifted(i, edges) => (Name::from(edges), values[i.index()]),
                };
                let t = b.theory.make_read(env, i64::from(input), mode, idx);
                let mi = b.meta[idx.id.0 as usize];
                let shape =
                    b.project_shape_node(t, TermEnode::Read(env, i64::from(input), mode, idx));
                b.record(
                    t,
                    shape,
                    Type::Color,
                    4,
                    Band::ANY,
                    mi.flags | META_HAS_VARYING,
                )
            }
            SurfaceOp::Neighbor => {
                let t = b.theory.make_neighbor(env);
                b.record(
                    t,
                    TermEnode::Neighbor(env),
                    Type::Color,
                    4,
                    Band::ANY,
                    META_HAS_VARYING,
                )
            }
            SurfaceOp::Scan {
                input,
                direction,
                decay,
                contribution,
            } => {
                let ed = values[decay.index()];
                let eb = values[contribution.index()];
                let dir = Name::from(direction);
                let t = b.theory.make_scan(env, i64::from(input), dir, ed, eb);
                let md = b.meta[ed.id.0 as usize];
                let mb = b.meta[eb.id.0 as usize];
                let shape =
                    b.project_shape_node(t, TermEnode::Scan(env, i64::from(input), dir, ed, eb));
                b.record(
                    t,
                    shape,
                    Type::Color,
                    4,
                    Band::ANY,
                    md.flags | mb.flags | META_HAS_VARYING | META_HAS_ORDERED,
                )
            }
        };
        values.push(t);
    }

    let root = values[body.root.index()];
    let best = b.best;
    let list_shapes = b.list_shapes;
    let meta = b.meta;
    BaselineTheory {
        theory,
        interner,
        root,
        best,
        list_shapes,
        meta,
    }
}

#[cfg(any(test, feature = "tooling"))]
fn scalar_output_ty(out: ScalarOutput, first: &Type) -> Type {
    match out {
        ScalarOutput::Fixed(t) => t,
        ScalarOutput::First => first.clone(),
        ScalarOutput::Element => first.element_type(),
    }
}
