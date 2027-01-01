//! AOT-compiled `oatlog` equality-saturation engine for per-body search.
//!
//! Uses statically compiled join tries, `Copy` extern sorts (`Band`, `Name`,
//! `TyId`, `DatumId`, `TermMeta`), eager on-insert/on-merge e-class analysis
//! (`(analysis term-meta ...)`), inline `extern-const` jump tables, explicit
//! `SearchInterner` context, named rulesets with dirty-table early skip, and
//! native `:subsume`.
#![allow(clippy::unused_unit, clippy::unit_return_expecting_ord)]
use crate::{
    Band, Interval, Name,
    confluent::{self, ChooseArg, ConstResult, OperandInfo, ScalarKind, SpecialConst},
    stage,
};
use donder_language::{
    ir::{Binary, Constant, Context, Domain, Quaternary, Reducer, Ternary, Unary},
    scalar::{self, ScalarOutput},
    values::{Color, Type, Value as Lit},
};
use oatlog::runtime::{OrdF64, RelationElement, ReprU32};
use std::collections::{HashMap, HashSet};

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TyId(pub u32);

impl RelationElement for TyId {
    const MIN_ID: Self = Self(0);
    const MAX_ID: Self = Self(u32::MAX);
}
impl ReprU32 for TyId {
    #[inline(always)]
    fn into_u32(self) -> u32 {
        self.0
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DatumId(pub u32);

impl RelationElement for DatumId {
    const MIN_ID: Self = Self(0);
    const MAX_ID: Self = Self(u32::MAX);
}
impl ReprU32 for DatumId {
    #[inline(always)]
    fn into_u32(self) -> u32 {
        self.0
    }
}

pub const TY_INT: TyId = TyId(0);
pub const TY_FLOAT: TyId = TyId(1);
pub const TY_BOOL: TyId = TyId(2);
pub const TY_COLOR: TyId = TyId(3);
pub const TY_VOID: TyId = TyId(4);

pub const DATUM_IZ: DatumId = DatumId(0);
pub const DATUM_IO: DatumId = DatumId(1);
pub const DATUM_ZERO: DatumId = DatumId(2);
pub const DATUM_ONE: DatumId = DatumId(3);
pub const DATUM_BLACK: DatumId = DatumId(4);
pub const DATUM_MISSING: DatumId = DatumId(5);
pub const DATUM_YES: DatumId = DatumId(6);
pub const DATUM_NO: DatumId = DatumId(7);
pub const DATUM_NEG_ONE: DatumId = DatumId(8);

const FIXED_TY_COUNT: usize = 5;
const FIXED_DATUM_COUNT: usize = 9;

/// Sentinel bit-pattern indicating a `Term` e-class has no known finite float literal.
pub const NO_FLOAT_LIT: u64 = f64::NAN.to_bits();

/// Sentinel indicating a `Term` e-class has no known constant `DatumId`.
pub const NO_DATUM: DatumId = DatumId(u32::MAX);

pub const META_HAS_ORDERED: u8 = 1 << 0;
pub const META_HAS_VARYING: u8 = 1 << 1;
pub const META_INDEX_BOUND_VARYING: u8 = 1 << 3;
/// Proven finite (non-missing) under normal real arithmetic.
pub const META_DEFINED: u8 = 1 << 4;
/// Proven finite and non-negative (channel-wise for colors).
pub const META_NONNEG: u8 = 1 << 5;

#[inline]
pub fn is_varying_domain(d: Domain) -> bool {
    d.intersects(Domain::PIXEL.union(Domain::SIGNAL).union(Domain::TARGET))
}

/// Eager per-e-class lattice metadata maintained automatically by `oatlog`'s
/// `(analysis term-meta ...)` inside `canonicalize()`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TermMeta {
    pub ty: TyId,
    pub min_stage: u8,
    pub index_bound_stage: u8,
    pub flags: u8,
    pub bounds: Band,
    pub iter_count: Interval,
    pub float_lit_bits: u64,
    pub const_datum: DatumId,
    pub min_depth: u8,
    pub stage4_depth: u8,
}

impl Default for TermMeta {
    fn default() -> Self {
        Self {
            ty: TY_VOID,
            min_stage: 4,
            index_bound_stage: 4,
            flags: META_HAS_ORDERED | META_HAS_VARYING,
            bounds: Band::ANY,
            iter_count: Interval::ANY,
            float_lit_bits: NO_FLOAT_LIT,
            const_datum: NO_DATUM,
            min_depth: u8::MAX,
            stage4_depth: u8::MAX,
        }
    }
}

impl RelationElement for TermMeta {
    const MIN_ID: Self = Self {
        ty: TyId::MIN_ID,
        min_stage: 0,
        index_bound_stage: 0,
        flags: 0,
        bounds: Band::MIN_ID,
        iter_count: Interval::ANY,
        float_lit_bits: 0,
        const_datum: DatumId::MIN_ID,
        min_depth: 0,
        stage4_depth: 0,
    };
    const MAX_ID: Self = Self {
        ty: TyId::MAX_ID,
        min_stage: u8::MAX,
        index_bound_stage: u8::MAX,
        flags: u8::MAX,
        bounds: Band::MAX_ID,
        iter_count: Interval::ANY,
        float_lit_bits: u64::MAX,
        const_datum: DatumId::MAX_ID,
        min_depth: u8::MAX,
        stage4_depth: u8::MAX,
    };
}

#[inline]
const fn s4_depth(min_stage: u8, child_max: u8) -> u8 {
    if min_stage < 4 {
        0
    } else {
        child_max.saturating_add(1)
    }
}

#[inline]
fn bounds_defined_flags(bounds: Band) -> u8 {
    if bounds.is_finite() {
        if bounds.nonnegative() {
            META_DEFINED | META_NONNEG
        } else {
            META_DEFINED
        }
    } else {
        0
    }
}

impl TermMeta {
    #[inline]
    pub fn new(ty: TyId, min_stage: u8, bounds: Band) -> Self {
        let def = bounds_defined_flags(bounds);
        Self {
            ty,
            min_stage,
            index_bound_stage: 4,
            flags: def,
            bounds,
            iter_count: Interval::ANY,
            float_lit_bits: NO_FLOAT_LIT,
            const_datum: NO_DATUM,
            min_depth: 0,
            stage4_depth: s4_depth(min_stage, 0),
        }
    }

    #[inline]
    pub fn with_facts(ty: TyId, min_stage: u8, bounds: Band, flags: u8) -> Self {
        Self::with_depth(ty, min_stage, bounds, flags, 0, s4_depth(min_stage, 0))
    }

    #[inline]
    pub fn with_depth(
        ty: TyId,
        min_stage: u8,
        bounds: Band,
        flags: u8,
        min_depth: u8,
        stage4_depth: u8,
    ) -> Self {
        let def = bounds_defined_flags(bounds);
        Self {
            ty,
            min_stage,
            index_bound_stage: 4,
            flags: flags | def,
            bounds,
            iter_count: Interval::ANY,
            float_lit_bits: NO_FLOAT_LIT,
            const_datum: NO_DATUM,
            min_depth,
            stage4_depth,
        }
    }

    #[inline]
    pub const fn is_defined(self) -> bool {
        (self.flags & META_DEFINED) != 0
    }

    #[inline]
    pub const fn is_nonneg(self) -> bool {
        (self.flags & META_NONNEG) != 0
    }

    #[inline]
    pub const fn has_ordered(self) -> bool {
        (self.flags & META_HAS_ORDERED) != 0
    }

    #[inline]
    pub const fn has_varying(self) -> bool {
        (self.flags & META_HAS_VARYING) != 0
    }

    #[inline]
    pub const fn index_bound_varying(self) -> bool {
        (self.flags & META_INDEX_BOUND_VARYING) != 0
    }

    #[inline]
    fn operand_info(self) -> OperandInfo {
        let kind = match self.ty {
            TY_INT => ScalarKind::Int,
            TY_FLOAT => ScalarKind::Float,
            TY_BOOL => ScalarKind::Bool,
            TY_COLOR => ScalarKind::Color,
            _ => ScalarKind::Other,
        };
        let special = match self.const_datum {
            DATUM_IZ => SpecialConst::IntZero,
            DATUM_IO => SpecialConst::IntOne,
            DATUM_ZERO => SpecialConst::FloatZero,
            DATUM_ONE => SpecialConst::FloatOne,
            DATUM_BLACK => SpecialConst::Black,
            DATUM_MISSING => SpecialConst::Missing,
            DATUM_YES => SpecialConst::Yes,
            DATUM_NO => SpecialConst::No,
            _ if self.float_lit_bits != NO_FLOAT_LIT => {
                let f = f64::from_bits(self.float_lit_bits);
                if f == 0.0 {
                    SpecialConst::FloatZero
                } else if f == 1.0 {
                    SpecialConst::FloatOne
                } else {
                    SpecialConst::None
                }
            }
            _ => SpecialConst::None,
        };
        OperandInfo {
            kind,
            special,
            bounds: self.bounds,
            defined: self.is_defined(),
            nonneg: self.is_nonneg(),
        }
    }
}

#[inline]
fn const_result_datum(res: ConstResult) -> DatumId {
    match res {
        ConstResult::Zero => DATUM_ZERO,
        ConstResult::One => DATUM_ONE,
        ConstResult::Black => DATUM_BLACK,
        ConstResult::Yes => DATUM_YES,
        ConstResult::No => DATUM_NO,
    }
}

#[derive(Copy, Clone, Debug)]
struct ParamMeta {
    ty: TyId,
    stage: u8,
    has_varying: bool,
    bounds: Band,
}

impl Default for ParamMeta {
    fn default() -> Self {
        Self {
            ty: TY_VOID,
            stage: 0,
            has_varying: false,
            bounds: Band::ANY,
        }
    }
}

/// Lightweight checkpoint snapshot for [`SearchInterner`] paired with
/// [`Theory::checkpoint`] / [`Theory::rollback`].
pub struct SearchInternerCheckpoint {
    tys_len: usize,
    datums_len: usize,
    params: Vec<Vec<ParamMeta>>,
    env_finite_nonneg: Vec<bool>,
}

/// Explicit per-session interner for non-`Copy` types, literal constants, and
/// per-environment formal parameter metadata, passed into the `oatlog` theory
/// via `(extern-context "SearchInterner")`.
pub struct SearchInterner {
    tys: Vec<Type>,
    ty_map: HashMap<Type, TyId>,
    datums: Vec<Constant>,
    datum_map: HashMap<Constant, DatumId>,
    params: Vec<Vec<ParamMeta>>,
    env_finite_nonneg: Vec<bool>,
    strip_width: u32,
    // Per-saturation custom-rule dedup & change-tracking state (cleared on `reset_pass_state`).
    loops_last_check: (usize, usize),
    loops_first_run: bool,
    last_affine_root_cost: HashMap<Term, Option<u64>>,
    seen_affine: HashSet<(Term, TermEnode)>,
    seen_cull_folds: HashSet<(Term, u64)>,
    stenciled_folds: HashSet<Term>,
}

impl Default for SearchInterner {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchInterner {
    pub fn new() -> Self {
        let mut this = Self {
            tys: Vec::with_capacity(16),
            ty_map: HashMap::with_capacity(16),
            datums: Vec::with_capacity(64),
            datum_map: HashMap::with_capacity(64),
            params: Vec::with_capacity(16),
            env_finite_nonneg: Vec::with_capacity(16),
            strip_width: 32,
            loops_last_check: (0, 0),
            loops_first_run: true,
            last_affine_root_cost: HashMap::new(),
            seen_affine: HashSet::new(),
            seen_cull_folds: HashSet::new(),
            stenciled_folds: HashSet::new(),
        };
        this.seed_fixed();
        this
    }

    /// Set the target strip width (in pixels) used by loop strip-sharing and
    /// culling rules.
    pub fn set_strip_width(&mut self, width: u32) {
        self.strip_width = width;
    }

    #[inline]
    pub(crate) fn strip_width(&self) -> u32 {
        self.strip_width
    }

    /// Reset per-saturation custom-rule dedup/memo state without touching
    /// interned types, constants, or parameter metadata.
    pub fn reset_pass_state(&mut self) {
        self.loops_last_check = (0, 0);
        self.loops_first_run = true;
        self.last_affine_root_cost.clear();
        self.seen_affine.clear();
        self.seen_cull_folds.clear();
        self.stenciled_folds.clear();
    }

    #[inline]
    pub(crate) fn take_loops_first_run(&mut self) -> bool {
        std::mem::replace(&mut self.loops_first_run, false)
    }

    #[inline]
    pub(crate) fn loops_last_check(&self) -> (usize, usize) {
        self.loops_last_check
    }

    #[inline]
    pub(crate) fn set_loops_last_check(&mut self, key: (usize, usize)) {
        self.loops_last_check = key;
    }

    #[inline]
    pub(crate) fn update_affine_root_cost(&mut self, root: Term, cost: Option<u64>) -> bool {
        let prev = self.last_affine_root_cost.get(&root).copied();
        if prev != Some(cost) {
            self.last_affine_root_cost.insert(root, cost);
            true
        } else {
            false
        }
    }

    #[inline]
    pub(crate) fn seen_affine_mut(&mut self) -> &mut HashSet<(Term, TermEnode)> {
        &mut self.seen_affine
    }

    #[inline]
    pub(crate) fn take_cull_state(&mut self) -> (HashSet<(Term, u64)>, HashSet<Term>) {
        (
            std::mem::take(&mut self.seen_cull_folds),
            std::mem::take(&mut self.stenciled_folds),
        )
    }

    #[inline]
    pub(crate) fn put_cull_state(
        &mut self,
        seen_cull_folds: HashSet<(Term, u64)>,
        stenciled_folds: HashSet<Term>,
    ) {
        self.seen_cull_folds = seen_cull_folds;
        self.stenciled_folds = stenciled_folds;
    }

    fn seed_fixed(&mut self) {
        self.tys.clear();
        self.ty_map.clear();
        for (expected, ty) in [
            (TY_INT, Type::Int),
            (TY_FLOAT, Type::Float),
            (TY_BOOL, Type::Bool),
            (TY_COLOR, Type::Color),
            (TY_VOID, Type::Void),
        ] {
            let id = self.intern_ty_owned(ty);
            debug_assert_eq!(id, expected);
        }

        self.datums.clear();
        self.datum_map.clear();
        let mk = |v: Lit| Constant {
            ty: scalar::value_type(&v),
            value: v,
        };
        for (expected, c) in [
            (DATUM_IZ, mk(Lit::Int(0))),
            (DATUM_IO, mk(Lit::Int(1))),
            (DATUM_ZERO, mk(Lit::Float(0.0))),
            (DATUM_ONE, mk(Lit::Float(1.0))),
            (DATUM_BLACK, mk(Lit::Color(Color::BLACK))),
            (DATUM_MISSING, mk(Lit::Float(f32::NAN))),
            (DATUM_YES, mk(Lit::Bool(true))),
            (DATUM_NO, mk(Lit::Bool(false))),
            (DATUM_NEG_ONE, mk(Lit::Float(-1.0))),
        ] {
            let id = self.intern_datum_owned(c);
            debug_assert_eq!(id, expected);
        }
    }

    pub fn reset(&mut self) {
        if self.tys.len() > FIXED_TY_COUNT {
            for ty in self.tys.drain(FIXED_TY_COUNT..) {
                self.ty_map.remove(&ty);
            }
        }
        if self.datums.len() > FIXED_DATUM_COUNT {
            for c in self.datums.drain(FIXED_DATUM_COUNT..) {
                self.datum_map.remove(&c);
            }
        }
        for slots in &mut self.params {
            slots.clear();
        }
        self.env_finite_nonneg.clear();
        self.reset_pass_state();
    }

    pub fn checkpoint(&self) -> SearchInternerCheckpoint {
        SearchInternerCheckpoint {
            tys_len: self.tys.len(),
            datums_len: self.datums.len(),
            params: self.params.clone(),
            env_finite_nonneg: self.env_finite_nonneg.clone(),
        }
    }

    pub fn rollback(&mut self, cp: SearchInternerCheckpoint) {
        while self.tys.len() > cp.tys_len {
            if let Some(ty) = self.tys.pop() {
                self.ty_map.remove(&ty);
            }
        }
        while self.datums.len() > cp.datums_len {
            if let Some(d) = self.datums.pop() {
                self.datum_map.remove(&d);
            }
        }
        self.params = cp.params;
        self.env_finite_nonneg = cp.env_finite_nonneg;
    }

    pub fn set_env_finite_nonneg(&mut self, env_id: u32, val: bool) {
        let ei = env_id as usize;
        if ei >= self.env_finite_nonneg.len() {
            self.env_finite_nonneg.resize(ei + 1, false);
        }
        self.env_finite_nonneg[ei] = val;
    }

    #[inline]
    pub fn env_finite_nonneg(&self, env_id: u32) -> bool {
        self.env_finite_nonneg
            .get(env_id as usize)
            .copied()
            .unwrap_or(false)
    }

    pub fn register_param(
        &mut self,
        env_id: u32,
        slot: u32,
        ty: TyId,
        stage: u8,
        has_varying: bool,
        bounds: Band,
    ) {
        let ei = env_id as usize;
        if ei >= self.params.len() {
            self.params.resize_with(ei + 1, Vec::new);
        }
        let slots = &mut self.params[ei];
        let si = slot as usize;
        if si >= slots.len() {
            slots.resize(si + 1, ParamMeta::default());
        }
        slots[si] = ParamMeta {
            ty,
            stage,
            has_varying,
            bounds,
        };
    }

    #[inline]
    pub fn param_bounds(&self, env_id: u32, slot: i64) -> Band {
        self.get_param(env_id, slot).bounds
    }

    #[inline]
    fn get_param(&self, env_id: u32, slot: i64) -> ParamMeta {
        self.params
            .get(env_id as usize)
            .and_then(|slots| slots.get(slot as usize))
            .copied()
            .unwrap_or_default()
    }

    pub fn intern_ty(&mut self, ty: &Type) -> TyId {
        match ty {
            Type::Int => TY_INT,
            Type::Float => TY_FLOAT,
            Type::Bool => TY_BOOL,
            Type::Color => TY_COLOR,
            Type::Void => TY_VOID,
            _ => self.intern_ty_owned(ty.clone()),
        }
    }

    fn intern_ty_owned(&mut self, ty: Type) -> TyId {
        match ty {
            Type::Int if !self.tys.is_empty() => return TY_INT,
            Type::Float if self.tys.len() > 1 => return TY_FLOAT,
            Type::Bool if self.tys.len() > 2 => return TY_BOOL,
            Type::Color if self.tys.len() > 3 => return TY_COLOR,
            Type::Void if self.tys.len() > 4 => return TY_VOID,
            _ => {}
        }
        if let Some(&id) = self.ty_map.get(&ty) {
            return id;
        }
        let id = TyId(self.tys.len() as u32);
        self.ty_map.insert(ty.clone(), id);
        self.tys.push(ty);
        id
    }

    fn get_ty(&self, id: TyId) -> &Type {
        &self.tys[id.0 as usize]
    }

    pub fn intern_datum(&mut self, c: &Constant) -> DatumId {
        if let Some(&id) = self.datum_map.get(c) {
            return id;
        }
        self.intern_datum_owned(c.clone())
    }

    fn intern_datum_owned(&mut self, c: Constant) -> DatumId {
        if let Some(&id) = self.datum_map.get(&c) {
            return id;
        }
        let id = DatumId(self.datums.len() as u32);
        self.datum_map.insert(c.clone(), id);
        self.datums.push(c);
        id
    }

    fn get_datum(&self, id: DatumId) -> &Constant {
        &self.datums[id.0 as usize]
    }

    pub fn ty_ref(&self, id: TyId) -> &Type {
        self.get_ty(id)
    }

    pub fn datum_ref(&self, id: DatumId) -> &Constant {
        self.get_datum(id)
    }

    pub fn datum_value(&self, id: DatumId) -> Constant {
        self.get_datum(id).clone()
    }

    fn resolve_output_ty(&mut self, out: ScalarOutput, first_arg: TyId) -> TyId {
        match out {
            ScalarOutput::First => first_arg,
            ScalarOutput::Element => {
                let elem = self.get_ty(first_arg).element_type();
                self.intern_ty_owned(elem)
            }
            ScalarOutput::Fixed(ty) => self.intern_ty_owned(ty),
        }
    }
}

#[inline]
pub fn context_bounds_impl(op: Name) -> Band {
    match Context::from(op) {
        Context::Time | Context::Origin => Band::time(),
        Context::Duration => Band::duration(),
        Context::PixelX
        | Context::PixelY
        | Context::PixelZ
        | Context::TargetMinX
        | Context::TargetMinY
        | Context::TargetMaxX
        | Context::TargetMaxY
        | Context::TargetMinZ
        | Context::TargetMaxZ => Band::real(),
        Context::PixelIndex
        | Context::PixelMember
        | Context::PixelStrand
        | Context::PixelAlong
        | Context::TargetCount
        | Context::TargetMembers
        | Context::TargetStrands
        | Context::TargetStrandLength => Band::ordinal(),
        Context::FrameRate => Band::ANY,
    }
}

#[inline(never)]
pub fn unary_range_impl(op: Name, x: Band, ty_t: TyId) -> Band {
    match Unary::from(op) {
        Unary::Negate => {
            let r = x.negate();
            if ty_t == TY_INT { r.wrap() } else { r }
        }
        Unary::Abs => {
            let r = x.abs();
            if ty_t == TY_INT { r.wrap() } else { r }
        }
        Unary::Floor => x.floor(),
        Unary::Ceil => x.ceil(),
        Unary::Round => x.round(),
        Unary::Exp => x.exp(),
        Unary::Log => x.log(),
        Unary::Sqrt => x.sqrt(),
        Unary::IntToFloat => x.to_float(),
        Unary::Intensity => x,
        Unary::Sin | Unary::Cos => Band::scalar(-1.0, 1.0, !x.is_finite()),
        Unary::Smoothstep | Unary::Rand => Band::scalar(0.0, 1.0, !x.is_finite()),
        Unary::FloatToInt => {
            let tr = x.trunc();
            if x.is_finite() {
                tr
            } else {
                tr.union(Band::scalar(0.0, 0.0, false))
            }
        }
        Unary::Red => x.channel(0),
        Unary::Green => x.channel(1),
        Unary::Blue => x.channel(2),
        Unary::Len => x.length_band(),
        _ => Band::ANY,
    }
}

#[inline(never)]
pub fn binary_range_impl(op: Name, x: Band, y: Band, ty_a: TyId, ty_t: TyId) -> Band {
    match Binary::from(op) {
        Binary::Add => {
            let r = x.plus(y);
            if ty_t == TY_INT { r.wrap() } else { r }
        }
        Binary::Subtract => {
            let r = x.minus(y);
            if ty_t == TY_INT { r.wrap() } else { r }
        }
        Binary::Multiply => {
            let r = x.times(y);
            if ty_t == TY_INT { r.wrap() } else { r }
        }
        Binary::Max => x.max_band(y),
        Binary::Min => x.min_band(y),
        Binary::ValueOr => x.coalesce(y),
        Binary::Divide if ty_a != TY_INT => x.quotient(y),
        Binary::Remainder if ty_a != TY_INT => x.remainder(y, 0),
        Binary::Remainder => x.present_only().remainder(y.present_only(), 1),
        Binary::CurveSample if x.is_finite() => x.optional(),
        Binary::Index | Binary::Entry => x.entry(),
        Binary::MarkLastIndex => x.last_mark(),
        _ => Band::ANY,
    }
}

#[inline(never)]
pub fn ternary_range_impl(op: Name, x: Band, y: Band, z: Band) -> Band {
    match Ternary::from(op) {
        Ternary::Rgb => Band::color(x, y, z),
        Ternary::Hsv => Band::hsv(x, y, z),
        Ternary::Mix => x.plus(y.minus(x).times(z)),
        Ternary::Clamp => x.max_band(y).min_band(z),
        _ => Band::ANY,
    }
}

oatlog::compile_egraph_strict!(
    (
        (no-budget)
        (extern-context "SearchInterner")
        (extern-sort Band "crate::Band")
        (extern-sort TermMeta "TermMeta")
        (extern-sort Name "crate::Name" :repr-u32)
        (extern-sort TyId "TyId" :repr-u32)
        (extern-sort DatumId "DatumId" :repr-u32)

        // --- Fixed type, datum, band, and opcode constants ---
        (extern-const $TY_INT TyId "TY_INT")
        (extern-const $TY_FLOAT TyId "TY_FLOAT")
        (extern-const $TY_BOOL TyId "TY_BOOL")
        (extern-const $TY_COLOR TyId "TY_COLOR")
        (extern-const $TY_VOID TyId "TY_VOID")

        (extern-const $DATUM_IZ DatumId "DATUM_IZ")
        (extern-const $DATUM_IO DatumId "DATUM_IO")
        (extern-const $DATUM_ZERO DatumId "DATUM_ZERO")
        (extern-const $DATUM_ONE DatumId "DATUM_ONE")
        (extern-const $DATUM_BLACK DatumId "DATUM_BLACK")
        (extern-const $DATUM_MISSING DatumId "DATUM_MISSING")
        (extern-const $DATUM_YES DatumId "DATUM_YES")
        (extern-const $DATUM_NO DatumId "DATUM_NO")
        (extern-const $DATUM_NEG_ONE DatumId "DATUM_NEG_ONE")

        (extern-const $ANY_BAND Band "Band::ANY")

        (extern-const $Red Name "Name::Red")
        (extern-const $Green Name "Name::Green")
        (extern-const $Blue Name "Name::Blue")
        (extern-const $Hue Name "Name::Hue")
        (extern-const $Saturation Name "Name::Saturation")
        (extern-const $Intensity Name "Name::Intensity")
        (extern-const $Not Name "Name::Not")
        (extern-const $Negate Name "Name::Negate")
        (extern-const $Abs Name "Name::Abs")
        (extern-const $Sqrt Name "Name::Sqrt")
        (extern-const $Floor Name "Name::Floor")
        (extern-const $Exp Name "Name::Exp")
        (extern-const $Log Name "Name::Log")
        (extern-const $Add Name "Name::Add")
        (extern-const $Subtract Name "Name::Subtract")
        (extern-const $Multiply Name "Name::Multiply")
        (extern-const $Divide Name "Name::Divide")
        (extern-const $Min Name "Name::Min")
        (extern-const $Max Name "Name::Max")
        (extern-const $Power Name "Name::Power")
        (extern-const $Equal Name "Name::Equal")
        (extern-const $NotEqual Name "Name::NotEqual")
        (extern-const $Less Name "Name::Less")
        (extern-const $LessEqual Name "Name::LessEqual")
        (extern-const $Greater Name "Name::Greater")
        (extern-const $GreaterEqual Name "Name::GreaterEqual")
        (extern-const $ValueOr Name "Name::ValueOr")
        (extern-const $CurveSample Name "Name::CurveSample")
        (extern-const $CurveIntegral Name "Name::CurveIntegral")
        (extern-const $GradientSample Name "Name::GradientSample")
        (extern-const $CurveFirstCrossing Name "Name::CurveFirstCrossing")
        (extern-const $CurveLastCrossing Name "Name::CurveLastCrossing")
        (extern-const $Rgb Name "Name::Rgb")
        (extern-const $Hsv Name "Name::Hsv")
        (extern-const $Mix Name "Name::Mix")
        (extern-const $Clamp Name "Name::Clamp")
        (extern-const $Sum Name "Name::Sum")
        (extern-const $Any Name "Name::Any")
        (extern-const $All Name "Name::All")
        (extern-const $First Name "Name::First")
        (extern-const $Last Name "Name::Last")
        (extern-const $Table Name "Name::Table")
        (extern-const $RunningSum Name "Name::RunningSum")
        (extern-const $Current Name "Name::Current")
        (extern-const $Local Name "Name::Local")
        (extern-const $Skip Name "Name::Skip")
        (extern-const $PixelIndex Name "Name::PixelIndex")
        (extern-const $TargetCount Name "Name::TargetCount")

        (datatype Env
            (BodyEnv i64)
        )

        (sort Signal)

        (datatype*
            (Term :slotted
                (Absent)
                (Const DatumId)
                (Param Env i64)
                (Integral Env i64)
                (Context Name)
                (Unary Name Term)
                (Binary Name Term Term)
                (Ternary Name Term Term Term)
                (Quaternary Name Term Term Term Term)
                (Choose Term Term Term)
                (Switch Term TermList)
                (Items TermList)
                (Pick Term TermList)
                (Index Slot Term Term bool i64)
                (Fold Name (bind Slot) Term Term Term Term)
                (GuardedFold Name (bind Slot) Term Term Term Term i64)
                (PackedFold Name (bind Slot) Term Term Term Term bool)
                (Read Env i64 Name Term)
                (Neighbor Env)
                (Scan Env i64 Name Term Term)
                (Tap Env i64 Name Term Term Term Term)
                (ReadSig Signal Name Term)
                (ScanSig Signal Name Term Term)
                (TapSig Signal Name Term Term Term Term)
            )
            (TermList :slotted
                (TermNil)
                (TermCons Term TermList)
            )
        )

        (constructor SigBlack () Signal)
        (constructor SigLayer (i64) Signal)
        (constructor SigMix (Signal Signal) Signal :commutative)
        (constructor SigOp (i64 Term) Signal)
    )
    {
        // --- Eager TermMeta analysis transfer & merge primitives ---
        #[inline(never)]
        #[prim_func(name = "merge-term-meta")]
        fn prim_merge_term_meta(a: TermMeta, b: TermMeta) -> TermMeta {
            debug_assert_eq!(a.ty, b.ty);
            let float_lit_bits = if a.float_lit_bits == NO_FLOAT_LIT {
                b.float_lit_bits
            } else if b.float_lit_bits == NO_FLOAT_LIT {
                a.float_lit_bits
            } else {
                a.float_lit_bits.min(b.float_lit_bits)
            };
            let const_datum = if a.const_datum == NO_DATUM {
                b.const_datum
            } else if b.const_datum == NO_DATUM {
                a.const_datum
            } else {
                a.const_datum.min(b.const_datum)
            };
            let mut flags = (a.flags & b.flags)
                & (META_HAS_ORDERED | META_HAS_VARYING | META_INDEX_BOUND_VARYING);
            flags |= (a.flags | b.flags) & (META_DEFINED | META_NONNEG);
            let bounds = a.bounds.intersect(b.bounds);
            flags |= bounds_defined_flags(bounds);
            TermMeta {
                ty: a.ty,
                min_stage: a.min_stage.min(b.min_stage),
                index_bound_stage: a.index_bound_stage.min(b.index_bound_stage),
                flags,
                bounds,
                iter_count: a.iter_count.intersect(b.iter_count),
                float_lit_bits,
                const_datum,
                min_depth: a.min_depth.min(b.min_depth),
                stage4_depth: a.stage4_depth.min(b.stage4_depth),
            }
        }

        #[prim_func(name = "meta-absent")]
        fn prim_meta_absent() -> TermMeta {
            TermMeta::new(TY_VOID, 0, Band::ANY)
        }

        #[prim_func(name = "meta-const")]
        fn prim_meta_const(ctx: &mut SearchInterner, d: DatumId) -> TermMeta {
            let (ty_val, bounds, float_lit_bits) = {
                let c = ctx.get_datum(d);
                let bounds = Band::datum(&c.value);
                let float_lit_bits = scalar::as_float(&c.value)
                    .filter(|x| !x.is_nan())
                    .map_or(NO_FLOAT_LIT, |x| (f64::from(x) + 0.0).to_bits());
                (c.ty.clone(), bounds, float_lit_bits)
            };
            let ty = ctx.intern_ty_owned(ty_val);
            TermMeta {
                ty,
                min_stage: 0,
                index_bound_stage: 4,
                flags: bounds_defined_flags(bounds),
                bounds,
                iter_count: Interval::ANY,
                float_lit_bits,
                const_datum: d,
                min_depth: 0,
                stage4_depth: 0,
            }
        }

        #[prim_func(name = "meta-param")]
        fn prim_meta_param(ctx: &SearchInterner, e: Env, i: i64) -> TermMeta {
            let p = ctx.get_param(e.0, i);
            let flags = if p.has_varying { META_HAS_VARYING } else { 0 };
            TermMeta::with_facts(p.ty, p.stage, p.bounds, flags)
        }

        #[prim_func(name = "meta-integral")]
        fn prim_meta_integral(_e: Env, _i: i64) -> TermMeta {
            TermMeta::new(TY_FLOAT, 1, Band::ANY)
        }

        #[prim_func(name = "meta-context")]
        fn prim_meta_context(ctx: &mut SearchInterner, k: Name) -> TermMeta {
            let c = Context::from(k);
            let ty = ctx.intern_ty_owned(c.ty());
            let dom = c.domain();
            let st = stage(dom);
            let mut flags = if is_varying_domain(dom) {
                META_HAS_VARYING
            } else {
                0
            };
            if !matches!(c, Context::FrameRate) {
                flags |= META_DEFINED;
            }
            TermMeta::with_facts(ty, st, context_bounds_impl(k), flags)
        }

        #[prim_func(name = "meta-neighbor")]
        fn prim_meta_neighbor(ctx: &SearchInterner, e: Env) -> TermMeta {
            let mut flags = META_HAS_VARYING;
            if ctx.env_finite_nonneg(e.0) {
                flags |= META_DEFINED | META_NONNEG;
            }
            TermMeta::with_facts(TY_COLOR, 4, Band::ANY, flags)
        }

        #[prim_func(name = "meta-read")]
        fn prim_meta_read(ctx: &SearchInterner, e: Env, _i: i64, _m: Name, a: TermMeta) -> TermMeta {
            let mut flags = (a.flags & META_HAS_ORDERED) | META_HAS_VARYING;
            if ctx.env_finite_nonneg(e.0) && (a.ty == TY_VOID || a.is_defined()) {
                flags |= META_DEFINED | META_NONNEG;
            }
            TermMeta::with_depth(
                TY_COLOR,
                4,
                Band::ANY,
                flags,
                a.min_depth.saturating_add(1),
                s4_depth(4, a.stage4_depth),
            )
        }

        #[prim_func(name = "meta-scan")]
        fn prim_meta_scan(
            ctx: &SearchInterner,
            e: Env,
            _i: i64,
            _d: Name,
            a: TermMeta,
            b: TermMeta,
        ) -> TermMeta {
            let mut flags = META_HAS_ORDERED | META_HAS_VARYING;
            if ctx.env_finite_nonneg(e.0) && a.is_defined() && b.is_defined() {
                flags |= META_DEFINED;
                if a.is_nonneg() && b.is_nonneg() {
                    flags |= META_NONNEG;
                }
            }
            TermMeta::with_depth(
                TY_COLOR,
                4,
                Band::ANY,
                flags,
                a.min_depth.max(b.min_depth).saturating_add(1),
                s4_depth(4, a.stage4_depth.max(b.stage4_depth)),
            )
        }

        #[allow(clippy::too_many_arguments)]
        #[prim_func(name = "meta-tap")]
        fn prim_meta_tap(
            ctx: &SearchInterner,
            e: Env,
            _i: i64,
            _m: Name,
            j: TermMeta,
            a: TermMeta,
            b: TermMeta,
            c: TermMeta,
        ) -> TermMeta {
            let mut flags = META_HAS_ORDERED | META_HAS_VARYING;
            if ctx.env_finite_nonneg(e.0) && a.is_defined() && b.is_defined() && c.is_defined() {
                flags |= META_DEFINED;
            }
            let md = j
                .min_depth
                .max(a.min_depth)
                .max(b.min_depth)
                .max(c.min_depth)
                .saturating_add(1);
            let s4d = s4_depth(
                4,
                j.stage4_depth
                    .max(a.stage4_depth)
                    .max(b.stage4_depth)
                    .max(c.stage4_depth),
            );
            TermMeta::with_depth(TY_COLOR, 4, Band::ANY, flags, md, s4d)
        }

        #[prim_func(name = "meta-read-sig")]
        fn prim_meta_read_sig(_s: Signal, _m: Name, a: TermMeta) -> TermMeta {
            let flags = (a.flags & META_HAS_ORDERED) | META_HAS_VARYING;
            TermMeta::with_depth(
                TY_COLOR,
                4,
                Band::ANY,
                flags,
                a.min_depth.saturating_add(1),
                s4_depth(4, a.stage4_depth),
            )
        }

        #[prim_func(name = "meta-scan-sig")]
        fn prim_meta_scan_sig(_s: Signal, _d: Name, a: TermMeta, b: TermMeta) -> TermMeta {
            let flags = META_HAS_ORDERED | META_HAS_VARYING;
            TermMeta::with_depth(
                TY_COLOR,
                4,
                Band::ANY,
                flags,
                a.min_depth.max(b.min_depth).saturating_add(1),
                s4_depth(4, a.stage4_depth.max(b.stage4_depth)),
            )
        }

        #[allow(clippy::too_many_arguments)]
        #[prim_func(name = "meta-tap-sig")]
        fn prim_meta_tap_sig(
            _s: Signal,
            _m: Name,
            j: TermMeta,
            a: TermMeta,
            b: TermMeta,
            c: TermMeta,
        ) -> TermMeta {
            let flags = META_HAS_ORDERED | META_HAS_VARYING;
            let md = j
                .min_depth
                .max(a.min_depth)
                .max(b.min_depth)
                .max(c.min_depth)
                .saturating_add(1);
            let s4d = s4_depth(
                4,
                j.stage4_depth
                    .max(a.stage4_depth)
                    .max(b.stage4_depth)
                    .max(c.stage4_depth),
            );
            TermMeta::with_depth(TY_COLOR, 4, Band::ANY, flags, md, s4d)
        }

        #[prim_func(name = "is-void-or-defined")]
        fn prim_is_void_or_defined(m: TermMeta) -> bool {
            m.ty == TY_VOID || m.is_defined()
        }

        #[prim_func(name = "with-read-sig-nonneg")]
        fn prim_with_read_sig_nonneg(a: TermMeta) -> TermMeta {
            let flags = (a.flags & META_HAS_ORDERED)
                | META_HAS_VARYING
                | META_DEFINED
                | META_NONNEG;
            TermMeta::with_depth(
                TY_COLOR,
                4,
                Band::ANY,
                flags,
                a.min_depth.saturating_add(1),
                s4_depth(4, a.stage4_depth),
            )
        }

        #[prim_func(name = "with-scan-sig-nonneg")]
        fn prim_with_scan_sig_nonneg(a: TermMeta, b: TermMeta) -> TermMeta {
            let mut flags = META_HAS_ORDERED | META_HAS_VARYING | META_DEFINED;
            if a.is_nonneg() && b.is_nonneg() {
                flags |= META_NONNEG;
            }
            TermMeta::with_depth(
                TY_COLOR,
                4,
                Band::ANY,
                flags,
                a.min_depth.max(b.min_depth).saturating_add(1),
                s4_depth(4, a.stage4_depth.max(b.stage4_depth)),
            )
        }

        #[prim_func(name = "with-tap-sig-defined")]
        fn prim_with_tap_sig_defined() -> TermMeta {
            TermMeta::with_facts(
                TY_COLOR,
                4,
                Band::ANY,
                META_HAS_ORDERED | META_HAS_VARYING | META_DEFINED,
            )
        }

        #[prim_func(name = "meta-unary")]
        fn prim_meta_unary(ctx: &mut SearchInterner, op: Name, a: TermMeta) -> TermMeta {
            let u = Unary::from(op);
            let ty = ctx.resolve_output_ty(u.output(), a.ty);
            let st = match u {
                Unary::GroupMin | Unary::GroupMax => 3,
                Unary::Live => a.min_stage.max(1),
                _ => a.min_stage,
            };
            let bounds = unary_range_impl(op, a.bounds, ty);
            let mut flags = a.flags & (META_HAS_ORDERED | META_HAS_VARYING);
            if matches!(u, Unary::GroupMin | Unary::GroupMax) {
                flags &= !META_HAS_VARYING;
            }
            if a.is_defined()
                && (matches!(
                    u,
                    Unary::Negate
                        | Unary::Abs
                        | Unary::Floor
                        | Unary::Ceil
                        | Unary::Round
                        | Unary::Sin
                        | Unary::Cos
                        | Unary::Smoothstep
                        | Unary::Rand
                        | Unary::IntToFloat
                        | Unary::FloatToInt
                        | Unary::Red
                        | Unary::Green
                        | Unary::Blue
                        | Unary::Hue
                        | Unary::Saturation
                        | Unary::Intensity
                        | Unary::Invert
                        | Unary::Not
                        | Unary::Len
                ) || (u == Unary::Sqrt && a.is_nonneg()))
            {
                flags |= META_DEFINED;
                if matches!(
                    u,
                    Unary::Abs
                        | Unary::Smoothstep
                        | Unary::Rand
                        | Unary::Saturation
                        | Unary::Intensity
                        | Unary::Sqrt
                ) || (a.is_nonneg()
                    && matches!(
                        u,
                        Unary::Red
                            | Unary::Green
                            | Unary::Blue
                            | Unary::Floor
                            | Unary::Ceil
                            | Unary::Round
                            | Unary::IntToFloat
                            | Unary::FloatToInt
                    ))
                {
                    flags |= META_NONNEG;
                }
            }
            TermMeta::with_depth(
                ty,
                st,
                bounds,
                flags,
                a.min_depth.saturating_add(1),
                s4_depth(st, a.stage4_depth),
            )
        }

        #[prim_func(name = "meta-binary")]
        fn prim_meta_binary(
            ctx: &mut SearchInterner,
            op: Name,
            a_id: Applied<Term>,
            a: TermMeta,
            b_id: Applied<Term>,
            b: TermMeta,
        ) -> TermMeta {
            let bin = Binary::from(op);
            let ty = ctx.resolve_output_ty(bin.output(), a.ty);
            let st = a.min_stage.max(b.min_stage);
            let mut bounds = binary_range_impl(op, a.bounds, b.bounds, a.ty, ty);
            if op == Name::Multiply && a_id == b_id && a.ty != TY_INT {
                let abs = a.bounds.abs();
                bounds = bounds.intersect(abs.times(abs));
            }
            let mut flags = (a.flags | b.flags) & (META_HAS_ORDERED | META_HAS_VARYING);
            let defined = match bin {
                Binary::ValueOr => a.is_defined() || b.is_defined(),
                Binary::Divide => {
                    a.is_defined()
                        && b.is_defined()
                        && (a.ty == TY_INT || b.bounds.away_from_zero())
                }
                Binary::Remainder => a.ty == TY_INT && a.is_defined() && b.is_defined(),
                Binary::CurveSample | Binary::GradientSample => b.is_defined(),
                Binary::Add
                | Binary::Subtract
                | Binary::Multiply
                | Binary::Min
                | Binary::Max
                | Binary::Atan2
                | Binary::Equal
                | Binary::NotEqual
                | Binary::Less
                | Binary::LessEqual
                | Binary::Greater
                | Binary::GreaterEqual => a.is_defined() && b.is_defined(),
                _ => false,
            };
            if defined {
                flags |= META_DEFINED;
                if matches!(bin, Binary::GradientSample)
                    || (a.is_nonneg()
                        && b.is_nonneg()
                        && (matches!(
                            bin,
                            Binary::Add
                                | Binary::Multiply
                                | Binary::Min
                                | Binary::Max
                                | Binary::ValueOr
                        ) || (bin == Binary::Divide && b.bounds.away_from_zero())))
                {
                    flags |= META_NONNEG;
                }
            }
            TermMeta::with_depth(
                ty,
                st,
                bounds,
                flags,
                a.min_depth.max(b.min_depth).saturating_add(1),
                s4_depth(st, a.stage4_depth.max(b.stage4_depth)),
            )
        }

        #[prim_func(name = "meta-ternary")]
        fn prim_meta_ternary(
            ctx: &mut SearchInterner,
            op: Name,
            a: TermMeta,
            b: TermMeta,
            c: TermMeta,
        ) -> TermMeta {
            let tern = Ternary::from(op);
            let ty = ctx.resolve_output_ty(tern.output(), a.ty);
            let st = a.min_stage.max(b.min_stage).max(c.min_stage);
            let bounds = ternary_range_impl(op, a.bounds, b.bounds, c.bounds);
            let mut flags = (a.flags | b.flags | c.flags) & (META_HAS_ORDERED | META_HAS_VARYING);
            if matches!(
                tern,
                Ternary::Rgb | Ternary::Hsv | Ternary::Mix | Ternary::Clamp
            ) && a.is_defined()
                && b.is_defined()
                && c.is_defined()
            {
                flags |= META_DEFINED;
                let nonneg = match tern {
                    Ternary::Rgb => a.is_nonneg() && b.is_nonneg() && c.is_nonneg(),
                    Ternary::Hsv => c.is_nonneg(),
                    Ternary::Mix => {
                        let tb = c.bounds.whole();
                        tb.is_finite()
                            && tb.min >= 0.0
                            && tb.max <= 1.0
                            && a.is_nonneg()
                            && b.is_nonneg()
                    }
                    Ternary::Clamp => b.is_nonneg() && c.is_nonneg(),
                    _ => false,
                };
                if nonneg {
                    flags |= META_NONNEG;
                }
            }
            TermMeta::with_depth(
                ty,
                st,
                bounds,
                flags,
                a.min_depth.max(b.min_depth).max(c.min_depth).saturating_add(1),
                s4_depth(st, a.stage4_depth.max(b.stage4_depth).max(c.stage4_depth)),
            )
        }

        #[prim_func(name = "meta-quaternary")]
        fn prim_meta_quaternary(
            ctx: &mut SearchInterner,
            op: Name,
            a: TermMeta,
            b: TermMeta,
            c: TermMeta,
            d: TermMeta,
        ) -> TermMeta {
            let ty = ctx.resolve_output_ty(Quaternary::from(op).output(), a.ty);
            let st = a
                .min_stage
                .max(b.min_stage)
                .max(c.min_stage)
                .max(d.min_stage);
            let flags =
                (a.flags | b.flags | c.flags | d.flags) & (META_HAS_ORDERED | META_HAS_VARYING);
            TermMeta::with_depth(
                ty,
                st,
                Band::ANY,
                flags,
                a.min_depth
                    .max(b.min_depth)
                    .max(c.min_depth)
                    .max(d.min_depth)
                    .saturating_add(1),
                s4_depth(
                    st,
                    a.stage4_depth
                        .max(b.stage4_depth)
                        .max(c.stage4_depth)
                        .max(d.stage4_depth),
                ),
            )
        }

        #[prim_func(name = "meta-choose")]
        fn prim_meta_choose(c: TermMeta, a: TermMeta, b: TermMeta) -> TermMeta {
            let st = c.min_stage.max(a.min_stage).max(b.min_stage);
            let mut flags = (c.flags | a.flags | b.flags) & (META_HAS_ORDERED | META_HAS_VARYING);
            if c.is_defined() && a.is_defined() && b.is_defined() {
                flags |= META_DEFINED;
                if a.is_nonneg() && b.is_nonneg() {
                    flags |= META_NONNEG;
                }
            }
            TermMeta::with_depth(
                a.ty,
                st,
                a.bounds.union(b.bounds),
                flags,
                c.min_depth.max(a.min_depth).max(b.min_depth).saturating_add(1),
                s4_depth(st, c.stage4_depth.max(a.stage4_depth).max(b.stage4_depth)),
            )
        }

        #[prim_func(name = "meta-index")]
        fn prim_meta_index(
            _s: Slot,
            lo: TermMeta,
            hi: TermMeta,
            shared: bool,
            _limit: i64,
        ) -> TermMeta {
            let bound_stage = lo.min_stage.max(hi.min_stage);
            let min_stage = if shared { 0 } else { bound_stage };
            let bounds = Band::half_open(lo.bounds, hi.bounds);
            let iter_count = Band::cardinality(lo.bounds, hi.bounds).whole();
            let bound_varying = lo.has_varying() || hi.has_varying();
            let mut flags = (lo.flags | hi.flags) & META_HAS_ORDERED;
            if bound_varying {
                flags |= META_INDEX_BOUND_VARYING;
                if !shared {
                    flags |= META_HAS_VARYING;
                }
            }
            TermMeta {
                ty: TY_INT,
                min_stage,
                index_bound_stage: bound_stage,
                flags,
                bounds,
                iter_count,
                float_lit_bits: NO_FLOAT_LIT,
                const_datum: NO_DATUM,
                min_depth: lo.min_depth.max(hi.min_depth).saturating_add(1),
                stage4_depth: s4_depth(min_stage, lo.stage4_depth.max(hi.stage4_depth)),
            }
        }

        #[allow(clippy::too_many_arguments)]
        #[inline(never)]
        #[prim_func(name = "meta-fold")]
        fn prim_meta_fold(
            ctx: &mut SearchInterner,
            op: Name,
            _s: Slot,
            j: TermMeta,
            body: TermMeta,
            filter: TermMeta,
            seed: TermMeta,
        ) -> TermMeta {
            let reducer = Reducer::from(op);
            let ty = match reducer {
                Reducer::Table | Reducer::RunningSum => {
                    let t = ctx.get_ty(body.ty).clone();
                    ctx.intern_ty_owned(Type::array(t))
                }
                _ => body.ty,
            };
            let st = j
                .index_bound_stage
                .max(body.min_stage)
                .max(filter.min_stage)
                .max(seed.min_stage);
            let n = Band::Scalar(j.iter_count);
            let contrib = if filter.ty == TY_VOID { n } else { n.zero_to() };
            let bounds = match reducer {
                Reducer::Sum if body.ty == TY_INT && body.bounds.is_finite() => {
                    body.bounds.times(contrib).wrap()
                }
                Reducer::Min | Reducer::Max if body.ty == TY_FLOAT => {
                    if Band::scalar(1.0, 1.0, false).entirely_le(contrib) {
                        body.bounds
                    } else {
                        body.bounds.optional()
                    }
                }
                Reducer::Table => {
                    Band::list_range(n, body.bounds.union(Band::scalar(0.0, 0.0, false)))
                }
                Reducer::RunningSum => {
                    let len = n.plus(Band::scalar(1.0, 1.0, false));
                    if body.ty == TY_INT && body.bounds.is_finite() {
                        Band::list_range(len, body.bounds.times(n.zero_to()).wrap())
                    } else {
                        Band::list_range(len, Band::ANY)
                    }
                }
                _ => Band::ANY,
            };
            let mut flags = META_HAS_ORDERED;
            if j.index_bound_varying()
                || body.has_varying()
                || filter.has_varying()
                || seed.has_varying()
            {
                flags |= META_HAS_VARYING;
            }
            let md = j
                .min_depth
                .max(body.min_depth)
                .max(filter.min_depth)
                .max(seed.min_depth)
                .saturating_add(1);
            let s4d = s4_depth(
                st,
                j.stage4_depth
                    .max(body.stage4_depth)
                    .max(filter.stage4_depth)
                    .max(seed.stage4_depth),
            );
            TermMeta::with_depth(ty, st, bounds, flags, md, s4d)
        }

        #[prim_func(name = "with-fract-bounds")]
        fn prim_with_fract_bounds(ma: TermMeta) -> TermMeta {
            let mut flags = ma.flags & (META_HAS_ORDERED | META_HAS_VARYING);
            if ma.is_defined() {
                flags |= META_DEFINED | META_NONNEG;
            }
            TermMeta::with_depth(
                ma.ty,
                ma.min_stage,
                Band::scalar(0.0, 1.0, !ma.bounds.is_finite()),
                flags,
                ma.min_depth.saturating_add(2),
                s4_depth(ma.min_stage, ma.stage4_depth.saturating_add(1)),
            )
        }

        // --- Inline TermMeta predicates & accessors ---
        #[prim_func(name = "meta-ty")]
        fn prim_meta_ty(m: TermMeta) -> TyId {
            m.ty
        }

        #[prim_func(name = "meta-bounds")]
        fn prim_meta_bounds(m: TermMeta) -> Band {
            m.bounds
        }

        #[prim_func(name = "meta-float-lit")]
        fn prim_meta_float_lit(m: TermMeta) -> Option<OrdF64> {
            (m.float_lit_bits != NO_FLOAT_LIT).then(|| OrdF64(f64::from_bits(m.float_lit_bits)))
        }

        #[prim_func(name = "is-float")]
        fn prim_is_float(m: TermMeta) -> bool {
            m.ty == TY_FLOAT
        }

        #[prim_func(name = "is-color")]
        fn prim_is_color(m: TermMeta) -> bool {
            m.ty == TY_COLOR
        }

        #[prim_func(name = "is-int")]
        fn prim_is_int(m: TermMeta) -> bool {
            m.ty == TY_INT
        }

        #[prim_func(name = "is-color-or-int")]
        fn prim_is_color_or_int(m: TermMeta) -> bool {
            m.ty == TY_COLOR || m.ty == TY_INT
        }

        #[prim_func(name = "is-real")]
        fn prim_is_real(m: TermMeta) -> bool {
            m.ty == TY_FLOAT || m.ty == TY_COLOR
        }

        #[prim_func(name = "is-numeric")]
        fn prim_is_numeric(m: TermMeta) -> bool {
            matches!(m.ty, TY_INT | TY_FLOAT | TY_COLOR)
        }

        #[prim_func(name = "is-scalar")]
        fn prim_is_scalar(m: TermMeta) -> bool {
            matches!(m.ty, TY_INT | TY_FLOAT | TY_BOOL | TY_COLOR)
        }

        #[prim_func(name = "same-ty")]
        fn prim_same_ty(a: TermMeta, b: TermMeta) -> bool {
            a.ty == b.ty
        }

        #[prim_func(name = "is-stage4")]
        fn prim_is_stage4(m: TermMeta) -> bool {
            m.min_stage == 4
        }

        #[prim_func(name = "is-low-stage")]
        fn prim_is_low_stage(m: TermMeta) -> bool {
            m.min_stage < 4
        }

        #[prim_func(name = "stage-lt")]
        fn prim_stage_lt(a: TermMeta, b: TermMeta) -> bool {
            a.min_stage < b.min_stage
        }

        #[prim_func(name = "depth-lt")]
        fn prim_depth_lt(a: TermMeta, b: TermMeta) -> bool {
            a.min_depth < b.min_depth
        }

        #[prim_func(name = "s4-depth-lt")]
        fn prim_s4_depth_lt(a: TermMeta, b: TermMeta) -> bool {
            a.stage4_depth < b.stage4_depth
        }

        #[prim_func(name = "const-reciprocal")]
        fn prim_const_reciprocal(ctx: &mut SearchInterner, m: TermMeta) -> Option<DatumId> {
            if m.const_datum == NO_DATUM {
                return None;
            }
            let inv = confluent::reciprocal(ctx.get_datum(m.const_datum))?;
            Some(ctx.intern_datum_owned(inv))
        }

        #[prim_func(name = "is-movable-choose")]
        fn prim_is_movable_choose(
            c: Applied<Term>,
            mc: TermMeta,
            a: Applied<Term>,
            ma: TermMeta,
            b: Applied<Term>,
            mb: TermMeta,
        ) -> bool {
            (mc.min_stage == 4 || ma.min_stage.max(mb.min_stage) < 4)
                && (c.map != SlotMapId::EMPTY
                    || (a.map == SlotMapId::EMPTY && b.map == SlotMapId::EMPTY))
        }

        #[prim_func(name = "fold-identity")]
        fn prim_fold_identity(ctx: &mut SearchInterner, op: Name, mb: TermMeta) -> Option<DatumId> {
            let val = scalar::reduce_identity(Reducer::from(op), ctx.get_ty(mb.ty))?;
            let ty = scalar::value_type(&val);
            Some(ctx.intern_datum_owned(Constant {
                ty,
                value: scalar::numeric(val),
            }))
        }

        #[prim_func(name = "is-fold-identity")]
        fn prim_is_fold_identity(ctx: &SearchInterner, op: Name, mb: TermMeta) -> bool {
            if mb.const_datum == NO_DATUM {
                return false;
            }
            let Some(val) = scalar::reduce_identity(Reducer::from(op), ctx.get_ty(mb.ty)) else {
                return false;
            };
            ctx.get_datum(mb.const_datum).value == scalar::numeric(val)
        }

        #[prim_func(name = "is-first-or-last")]
        fn prim_is_first_or_last(op: Name) -> bool {
            matches!(op, Name::First | Name::Last)
        }

        #[prim_func(name = "is-curve-or-grad-bin")]
        fn prim_is_curve_or_grad_bin(op: Name) -> bool {
            matches!(
                op,
                Name::CurveSample | Name::CurveIntegral | Name::GradientSample
            )
        }

        #[prim_func(name = "is-curve-crossing")]
        fn prim_is_curve_crossing(op: Name) -> bool {
            matches!(op, Name::CurveFirstCrossing | Name::CurveLastCrossing)
        }

        #[prim_func(name = "is-finite-meta")]
        fn prim_is_finite_meta(m: TermMeta) -> bool {
            m.bounds.is_finite()
        }

        #[prim_func(name = "is-defined-meta")]
        fn prim_is_defined_meta(m: TermMeta) -> bool {
            m.is_defined()
        }

        #[prim_func(name = "is-nonneg-meta")]
        fn prim_is_nonneg_meta(m: TermMeta) -> bool {
            m.is_nonneg()
        }

        #[prim_func(name = "is-stage1-guard-var")]
        fn prim_is_stage1_guard_var(t: Applied<Term>, m: TermMeta) -> bool {
            t.map == SlotMapId::EMPTY
                && m.ty == TY_FLOAT
                && m.min_stage == 1
                && m.const_datum == NO_DATUM
                && m.float_lit_bits == NO_FLOAT_LIT
        }

        #[prim_func(name = "is-stage0-meta")]
        fn prim_is_stage0_meta(m: TermMeta) -> bool {
            m.min_stage == 0
        }

        #[prim_func(name = "is-add-sub")]
        fn prim_is_add_sub(op: Name) -> bool {
            matches!(op, Name::Add | Name::Subtract)
        }

        #[prim_func(name = "is-color-propagate-bin")]
        fn prim_is_color_propagate_bin(op: Name) -> bool {
            matches!(op, Name::Add | Name::Max | Name::Multiply)
        }

        #[prim_func(name = "is-nonnegative-meta")]
        fn prim_is_nonnegative_meta(m: TermMeta) -> bool {
            m.bounds.nonnegative()
        }

        #[prim_func(name = "is-may-be-negative-meta")]
        fn prim_is_may_be_negative_meta(m: TermMeta) -> bool {
            !m.bounds.nonnegative()
        }

        #[prim_func(name = "is-away-from-zero-meta")]
        fn prim_is_away_from_zero_meta(m: TermMeta) -> bool {
            m.bounds.away_from_zero()
        }

        #[prim_func(name = "is-zero-range-meta")]
        fn prim_is_zero_range_meta(m: TermMeta) -> bool {
            m.bounds.zero_range()
        }

        #[prim_func(name = "is-entirely-le-meta")]
        fn prim_is_entirely_le_meta(a: TermMeta, b: TermMeta) -> bool {
            a.bounds.entirely_le(b.bounds)
        }

        #[prim_func(name = "is-zero-lit")]
        fn prim_is_zero_lit(m: TermMeta) -> bool {
            m.float_lit_bits != NO_FLOAT_LIT && f64::from_bits(m.float_lit_bits) == 0.0
        }

        #[prim_func(name = "is-one-lit")]
        fn prim_is_one_lit(m: TermMeta) -> bool {
            m.float_lit_bits != NO_FLOAT_LIT && f64::from_bits(m.float_lit_bits) == 1.0
        }

        #[prim_func(name = "is-half-lit")]
        fn prim_is_half_lit(m: TermMeta) -> bool {
            m.float_lit_bits != NO_FLOAT_LIT && f64::from_bits(m.float_lit_bits) == 0.5
        }

        #[prim_func(name = "is-neg-one-lit")]
        fn prim_is_neg_one_lit(m: TermMeta) -> bool {
            m.float_lit_bits != NO_FLOAT_LIT && f64::from_bits(m.float_lit_bits) == -1.0
        }

        #[prim_func(name = "param-bounds")]
        fn prim_param_bounds(ctx: &SearchInterner, e: Env, i: i64) -> Band {
            ctx.get_param(e.0, i).bounds
        }

        #[prim_func(name = "is-pointwise-unary")]
        fn prim_is_pointwise_unary(op: Name) -> bool {
            !matches!(
                Unary::from(op),
                Unary::GroupMin | Unary::GroupMax | Unary::Live
            )
        }

        #[prim_func(name = "is-order-cmp")]
        fn prim_is_order_cmp(op: Name) -> bool {
            matches!(
                op,
                Name::Less | Name::LessEqual | Name::Greater | Name::GreaterEqual
            )
        }

        #[prim_func(name = "is-lt-cmp")]
        fn prim_is_lt_cmp(op: Name) -> bool {
            matches!(op, Name::Less | Name::LessEqual)
        }

        #[prim_func(name = "is-gt-cmp")]
        fn prim_is_gt_cmp(op: Name) -> bool {
            matches!(op, Name::Greater | Name::GreaterEqual)
        }

        #[prim_func(name = "is-min-max")]
        fn prim_is_min_max(op: Name) -> bool {
            matches!(op, Name::Min | Name::Max)
        }

        #[prim_func(name = "is-edge-arith")]
        fn prim_is_edge_arith(op: Name) -> bool {
            matches!(op, Name::Add | Name::Subtract | Name::Multiply)
        }

        #[prim_func(name = "is-liftable")]
        fn prim_is_liftable(op: Name) -> bool {
            matches!(
                op,
                Name::Add
                    | Name::Subtract
                    | Name::Multiply
                    | Name::Divide
                    | Name::Min
                    | Name::Max
                    | Name::GradientSample
                    | Name::CurveSample
                    | Name::Power
                    | Name::ValueOr
                    | Name::Atan2
            )
        }

        #[prim_func(name = "is-scalar-fold")]
        fn prim_is_scalar_fold(op: Name) -> bool {
            !matches!(op, Name::Table | Name::RunningSum)
        }

        // --- Confluent single-pass simplifiers (O(1) match dispatch using TermMeta) ---
        #[prim_func(name = "is-const-meta")]
        fn prim_is_const_meta(m: TermMeta) -> bool {
            m.const_datum != NO_DATUM
        }

        #[inline(never)]
        #[prim_func(name = "simplify-unary-const")]
        fn prim_simplify_unary_const(
            ctx: &mut SearchInterner,
            op: Name,
            ma: TermMeta,
            mt: TermMeta,
        ) -> Option<DatumId> {
            if ma.const_datum != NO_DATUM {
                let res = {
                    let val = &ctx.get_datum(ma.const_datum).value;
                    let ty = ctx.get_ty(mt.ty);
                    scalar::unary(Unary::from(op), val).map(|x| Constant {
                        ty: ty.clone(),
                        value: scalar::numeric(x),
                    })
                };
                if let Some(c) = res {
                    return Some(ctx.intern_datum_owned(c));
                }
            }
            if mt.const_datum == NO_DATUM
                && let Some(val) = confluent::exact_scalar_value(mt.operand_info().kind, mt.bounds)
            {
                let ty = scalar::value_type(&val);
                return Some(ctx.intern_datum_owned(Constant { ty, value: val }));
            }
            None
        }

        #[prim_func(name = "simplify-binary-term")]
        fn prim_simplify_binary_term(
            op: Name,
            a: Applied<Term>,
            ma: TermMeta,
            b: Applied<Term>,
            mb: TermMeta,
        ) -> Option<Applied<Term>> {
            confluent::simplify_binary_term(
                Binary::from(op),
                a == b,
                ma.operand_info(),
                mb.operand_info(),
            )
            .map(|arg| match arg {
                ChooseArg::First => a,
                ChooseArg::Second | ChooseArg::Third => b,
            })
        }

        #[inline(never)]
        #[prim_func(name = "simplify-binary-const")]
        fn prim_simplify_binary_const(
            ctx: &mut SearchInterner,
            op: Name,
            a: Applied<Term>,
            ma: TermMeta,
            b: Applied<Term>,
            mb: TermMeta,
            mt: TermMeta,
        ) -> Option<DatumId> {
            let bin = Binary::from(op);
            if ma.const_datum != NO_DATUM && mb.const_datum != NO_DATUM {
                let res = {
                    let va = &ctx.get_datum(ma.const_datum).value;
                    let vb = &ctx.get_datum(mb.const_datum).value;
                    let ty = ctx.get_ty(mt.ty);
                    scalar::binary(bin, va, vb, ty).map(|x| Constant {
                        ty: ty.clone(),
                        value: scalar::numeric(x),
                    })
                };
                if let Some(c) = res {
                    return Some(ctx.intern_datum_owned(c));
                }
            }
            if let Some(res) = confluent::simplify_binary_const(
                bin,
                a == b,
                ma.operand_info(),
                mb.operand_info(),
            ) {
                return Some(const_result_datum(res));
            }
            if mt.const_datum == NO_DATUM
                && let Some(val) = confluent::exact_scalar_value(mt.operand_info().kind, mt.bounds)
            {
                let ty = scalar::value_type(&val);
                return Some(ctx.intern_datum_owned(Constant { ty, value: val }));
            }
            None
        }

        #[prim_func(name = "simplify-ternary-term")]
        fn prim_simplify_ternary_term(
            op: Name,
            a: Applied<Term>,
            ma: TermMeta,
            b: Applied<Term>,
            mb: TermMeta,
            c: Applied<Term>,
            mc: TermMeta,
        ) -> Option<Applied<Term>> {
            confluent::simplify_ternary_term(
                Ternary::from(op),
                a == b,
                ma.operand_info(),
                mb.operand_info(),
                mc.operand_info(),
            )
            .map(|arg| match arg {
                ChooseArg::First => a,
                ChooseArg::Second => b,
                ChooseArg::Third => c,
            })
        }

        #[inline(never)]
        #[prim_func(name = "simplify-ternary-const")]
        fn prim_simplify_ternary_const(
            ctx: &mut SearchInterner,
            op: Name,
            ma: TermMeta,
            mb: TermMeta,
            mc: TermMeta,
            mt: TermMeta,
        ) -> Option<DatumId> {
            let tern = Ternary::from(op);
            if ma.const_datum != NO_DATUM
                && mb.const_datum != NO_DATUM
                && mc.const_datum != NO_DATUM
            {
                let res = {
                    let va = &ctx.get_datum(ma.const_datum).value;
                    let vb = &ctx.get_datum(mb.const_datum).value;
                    let vc = &ctx.get_datum(mc.const_datum).value;
                    let ty = ctx.get_ty(mt.ty);
                    scalar::ternary(tern, va, vb, vc).map(|x| Constant {
                        ty: ty.clone(),
                        value: scalar::numeric(x),
                    })
                };
                if let Some(c) = res {
                    return Some(ctx.intern_datum_owned(c));
                }
            }
            if let Some(res) = confluent::simplify_ternary_const(
                tern,
                ma.operand_info(),
                mb.operand_info(),
                mc.operand_info(),
            ) {
                return Some(const_result_datum(res));
            }
            if mt.const_datum == NO_DATUM
                && let Some(val) = confluent::exact_scalar_value(mt.operand_info().kind, mt.bounds)
            {
                let ty = scalar::value_type(&val);
                return Some(ctx.intern_datum_owned(Constant { ty, value: val }));
            }
            None
        }

        #[prim_func(name = "simplify-choose-term")]
        fn prim_simplify_choose_term(
            c: Applied<Term>,
            mc: TermMeta,
            a: Applied<Term>,
            ma: TermMeta,
            b: Applied<Term>,
            mb: TermMeta,
        ) -> Option<Applied<Term>> {
            confluent::simplify_choose_term(
                a == b,
                mc.operand_info(),
                ma.operand_info(),
                mb.operand_info(),
            )
            .map(|arg| match arg {
                ChooseArg::First => c,
                ChooseArg::Second => a,
                ChooseArg::Third => b,
            })
        }

        #[prim_func(name = "simplify-choose-const")]
        fn prim_simplify_choose_const(
            ctx: &mut SearchInterner,
            _mc: TermMeta,
            _ma: TermMeta,
            _mb: TermMeta,
            mt: TermMeta,
        ) -> Option<DatumId> {
            if mt.const_datum == NO_DATUM
                && let Some(val) = confluent::exact_scalar_value(mt.operand_info().kind, mt.bounds)
            {
                let ty = scalar::value_type(&val);
                return Some(ctx.intern_datum_owned(Constant { ty, value: val }));
            }
            None
        }

        // --- Exponent helpers ---
        #[prim_func(name = "int-exponent")]
        fn prim_int_exponent(e: OrdF64) -> Option<i64> {
            let k = e.0 as i64;
            ((2..=64).contains(&k) && e.0 == k as f64).then_some(k)
        }

        #[prim_func(name = "neg-int-exponent")]
        fn prim_neg_int_exponent(e: OrdF64) -> Option<i64> {
            let k = (-e.0) as i64;
            ((2..=8).contains(&k) && -e.0 == k as f64).then_some(k)
        }

        #[prim_func(name = "power-ratio")]
        fn prim_power_ratio(p: OrdF64, q: OrdF64) -> Option<i64> {
            let ratio = f64::from((p.0 / q.0) as f32);
            let k = ratio as i64;
            ((2..=64).contains(&k) && ratio == k as f64).then_some(k)
        }

        // --- Band interval transfer primitives (for conditional `under(h, t)`) ---
        #[prim_func(name = "meet-bounds")]
        fn prim_meet_bounds(a: Band, b: Band) -> Band {
            a.intersect(b)
        }

        #[prim_func(name = "join-bounds")]
        fn prim_join_bounds(a: Band, b: Band) -> Band {
            a.union(b)
        }

        #[prim_func(name = "value-bounds")]
        fn prim_value_bounds(ctx: &SearchInterner, d: DatumId) -> Band {
            Band::datum(&ctx.get_datum(d).value)
        }

        #[prim_func(name = "context-bounds")]
        fn prim_context_bounds(op: Name) -> Band {
            context_bounds_impl(op)
        }

        #[prim_func(name = "unary-range")]
        fn prim_unary_range(op: Name, x: Band, ty_t: TyId) -> Band {
            unary_range_impl(op, x, ty_t)
        }

        #[prim_func(name = "binary-range")]
        fn prim_binary_range(op: Name, x: Band, y: Band, ty_a: TyId, ty_t: TyId) -> Band {
            binary_range_impl(op, x, y, ty_a, ty_t)
        }

        #[prim_func(name = "ternary-range")]
        fn prim_ternary_range(op: Name, x: Band, y: Band, z: Band) -> Band {
            ternary_range_impl(op, x, y, z)
        }

        #[prim_func(name = "square-range")]
        fn prim_square_range(x: Band) -> Band {
            let a = x.abs();
            a.times(a)
        }

        #[prim_func(name = "fract-range")]
        fn prim_fract_range(x: Band) -> Band {
            Band::scalar(0.0, 1.0, !x.is_finite())
        }

        #[prim_func(name = "present-only")]
        fn prim_present_only(x: Band) -> Band {
            x.present_only()
        }

        #[prim_func(name = "optional-band")]
        fn prim_optional_band(x: Band) -> Band {
            x.optional()
        }

        #[prim_func(name = "half-open")]
        fn prim_half_open(lo: Band, hi: Band) -> Band {
            Band::half_open(lo, hi)
        }

        #[prim_func(name = "cardinality")]
        fn prim_cardinality(lo: Band, hi: Band) -> Band {
            Band::cardinality(lo, hi)
        }

        #[prim_func(name = "zero-to")]
        fn prim_zero_to(n: Band) -> Band {
            n.zero_to()
        }

        #[prim_func(name = "sum-int-range")]
        fn prim_sum_int_range(x: Band, n: Band) -> Band {
            x.times(n).wrap()
        }

        #[prim_func(name = "table-range")]
        fn prim_table_range(x: Band, n: Band) -> Band {
            Band::list_range(n, x.union(Band::scalar(0.0, 0.0, false)))
        }

        #[prim_func(name = "running-sum-unknown")]
        fn prim_running_sum_unknown(n: Band) -> Band {
            Band::list_range(n.plus(Band::scalar(1.0, 1.0, false)), Band::ANY)
        }

        #[prim_func(name = "running-sum-int")]
        fn prim_running_sum_int(x: Band, n: Band) -> Band {
            let entries = x.times(n.zero_to()).wrap();
            Band::list_range(n.plus(Band::scalar(1.0, 1.0, false)), entries)
        }

        #[prim_func(name = "is-finite")]
        fn prim_is_finite(x: Band) -> bool {
            x.is_finite()
        }

        #[prim_func(name = "is-at-least-one")]
        fn prim_is_at_least_one(n: Band) -> bool {
            Band::scalar(1.0, 1.0, false).entirely_le(n)
        }

        #[prim_func(name = "is-disk-reducer")]
        fn prim_is_disk_reducer(op: Name) -> bool {
            matches!(
                op,
                Name::Sum | Name::Min | Name::Max | Name::First | Name::Last
            )
        }

        #[prim_func(name = "is-covers")]
        fn prim_is_covers(b: Band, lo: OrdF64, hi: OrdF64) -> bool {
            b.covers(lo.0, hi.0)
        }

        #[prim_func(name = "is-neg-one")]
        fn prim_is_neg_one(x: OrdF64) -> bool {
            x.0 == -1.0
        }
    }
    (
        // Canonical constant terms (exposed via `theory.global_*()`).
        (let $none (Absent))
        (let $iz (Const $DATUM_IZ))
        (let $io (Const $DATUM_IO))
        (let $zero (Const $DATUM_ZERO))
        (let $one (Const $DATUM_ONE))
        (let $black (Const $DATUM_BLACK))
        (let $missing (Const $DATUM_MISSING))
        (let $yes (Const $DATUM_YES))
        (let $no (Const $DATUM_NO))
        (let $neg_one (Const $DATUM_NEG_ONE))
        (let $sig_black (SigBlack))

        // Eager per-e-class metadata analysis (`ty`, `min_stage`, `bounds`, `iter_count`, `float_lit`).
        (analysis term-meta (Term) TermMeta
            :merge (merge-term-meta old new)
            :on-insert (
                (Absent meta-absent)
                (Const meta-const)
                (Param meta-param)
                (Integral meta-integral)
                (Context meta-context)
                (Neighbor meta-neighbor)
                (Read meta-read)
                (Scan meta-scan)
                (Tap meta-tap)
                (ReadSig meta-read-sig)
                (ScanSig meta-scan-sig)
                (TapSig meta-tap-sig)
                (Unary meta-unary)
                (Binary meta-binary)
                (Ternary meta-ternary)
                (Quaternary meta-quaternary)
                (Choose meta-choose)
                (Index meta-index)
                (Fold meta-fold)
            ))

        // Incremental current-best enode tracking per `Term` e-class for
        // `:best`-gated unordered rules and O(1) representative lookup.
        (best-enode Term :analysis term-meta :cost "term_best_cost")

        // Conditional interval analysis for `CheckZero` (`h` hypothesis means
        // `{ h -> present_only(bounds(h)) }`).
        (ruleset ranges)
        (function under (Term Term) Band :merge (meet-bounds old new))
        (relation Estimate (Term Term))
        (relation Compute (Term Term))

        (rule ((Estimate h t) (= h t) (= mh (term-meta h)))
              ((set (under h t) (present-only (meta-bounds mh)))) :ruleset ranges)
        (rule ((Estimate h t) (!= h t)) ((Compute h t)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Unary _ a))) ((Estimate h a)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Binary _ a b))) ((Estimate h a) (Estimate h b)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Ternary _ a b c)))
              ((Estimate h a) (Estimate h b) (Estimate h c)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Choose a b c)))
              ((Estimate h a) (Estimate h b) (Estimate h c)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Index _ a b _ _)))
              ((Estimate h a) (Estimate h b)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Fold _ _ j a b c)))
              ((Estimate h j) (Estimate h a) (Estimate h b) (Estimate h c)) :ruleset ranges)

        (rule ((Compute h t) (= t (Const v))) ((set (under h t) (value-bounds v))) :ruleset ranges)
        (rule ((Compute h t) (= t (Param e i))) ((set (under h t) (param-bounds e i))) :ruleset ranges)
        (rule ((Compute h t) (= t (Context k))) ((set (under h t) (context-bounds k))) :ruleset ranges)
        (rule ((Compute h t) (= t (Absent))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (Integral e i))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (Read e p k x))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (Scan e p k a b))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (Tap e p k j a b c))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (ReadSig s k x))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (ScanSig s k a b))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (TapSig s k j a b c))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (Neighbor e))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (Quaternary op a b c d))) ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t)
               (any-of ((= t (Switch _ _))) ((= t (Items _))) ((= t (Pick _ _))))
               (= mt (term-meta t)))
              ((set (under h t) (meta-bounds mt))) :ruleset ranges)

        (rule ((Compute h t) (= t (Unary op a)) (= x (under h a)) (= mt (term-meta t)))
              ((set (under h t) (unary-range op x (meta-ty mt)))) :ruleset ranges)
        (rule ((Compute h t) (= t (Binary op a b)) (= x (under h a)) (= y (under h b))
               (= ma (term-meta a)) (= mt (term-meta t)))
              ((set (under h t) (binary-range op x y (meta-ty ma) (meta-ty mt)))) :ruleset ranges)
        (rule ((Compute h t) (= t (Binary $Multiply a a)) (= x (under h a))
               (= ma (term-meta a)) (!= (meta-ty ma) $TY_INT))
              ((set (under h t) (square-range x))) :ruleset ranges)
        (rule ((Compute h t) (= t (Binary $Subtract a (Unary $Floor a))) (= x (under h a)))
              ((set (under h t) (fract-range x))) :ruleset ranges)
        (rule ((Compute h t) (= t (Ternary op a b c)) (= x (under h a)) (= y (under h b)) (= z (under h c)))
              ((set (under h t) (ternary-range op x y z))) :ruleset ranges)
        (rule ((Compute h t) (= t (Choose _ a b)) (= x (under h a)) (= y (under h b)))
              ((set (under h t) (join-bounds x y))) :ruleset ranges)

        (function count-of (Term Term) Band :merge (meet-bounds old new))
        (function contributions (Term Term) Band :merge (meet-bounds old new))
        (rule ((Compute h j) (= j (Index s lo hi share limit)) (= a (under h lo)) (= b (under h hi)))
              ((set (under h j) (half-open a b)) (set (count-of h j) (cardinality a b))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op _ j x $none d)) (= n (count-of h j)))
              ((set (contributions h t) n)) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op _ j x f d)) (!= f $none) (= n (count-of h j)))
              ((set (contributions h t) (zero-to n))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op _ j x f d)) (is-scalar-fold op))
              ((set (under h t) $ANY_BAND)) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold $Sum _ j a f d)) (= ma (term-meta a)) (is-int ma) (= x (under h a))
               (is-finite x) (= n (contributions h t)))
              ((set (under h t) (sum-int-range x n))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op _ j a f d)) (is-min-max op) (= ma (term-meta a)) (is-float ma) (= x (under h a)))
              ((set (under h t) (optional-band x))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op _ j a f d)) (is-min-max op) (= ma (term-meta a)) (is-float ma)
               (= x (under h a)) (= n (contributions h t)) (is-at-least-one n))
              ((set (under h t) x)) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold $Table _ j a f d)) (= x (under h a)) (= n (count-of h j)))
              ((set (under h t) (table-range x n))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold $RunningSum _ j a f d)) (= n (count-of h j)))
              ((set (under h t) (running-sum-unknown n))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold $RunningSum _ j a f d)) (= x (under h a)) (= n (count-of h j))
               (= ma (term-meta a)) (is-int ma) (is-finite x))
              ((set (under h t) (running-sum-int x n))) :ruleset ranges)

        // Eager confluent hooks: run directly inside `canonicalize()` before
        // `update_finalize()` on newly inserted/re-canonicalized rows and
        // tightened `term-meta` keys — zero Datalog joins, zero secondary indexes.
        (confluent Term
            :analysis term-meta
            :on-insert (
                (Unary simplify-unary-const -> Const)
                (Binary simplify-binary-term -> id)
                (Binary simplify-binary-const -> Const)
                (Ternary simplify-ternary-term -> id)
                (Ternary simplify-ternary-const -> Const)
                (Choose simplify-choose-term -> id)
                (Choose simplify-choose-const -> Const)
            ))

        // Structural 2-level confluent simplifications: settled automatically
        // inside `canonicalize()` with dirty-table early skip and auto `:subsume`.
        (ruleset simplify :confluent)

        (rule ((= t (Binary $Subtract a (Unary $Floor a))) (= ma (term-meta a)))
              ((set (term-meta t) (with-fract-bounds ma))) :ruleset simplify)

        // Confluent Signal simplifications, parameter identity bindings, and
        // cross-sort Term -> Signal collapse.
        (relation SigParamVal (Env i64 Term))
        (relation SigNonneg (Signal))
        (SigNonneg $sig_black)
        (rule ((= s (SigLayer _))) ((SigNonneg s)) :ruleset simplify)
        (rule ((= s (SigMix a b)) (SigNonneg a) (SigNonneg b))
              ((SigNonneg s)) :ruleset simplify)
        (rule ((= s (SigOp _ body)) (= mb (term-meta body)) (is-nonneg-meta mb))
              ((SigNonneg s)) :ruleset simplify)
        (rule ((= t (ReadSig s _ a)) (SigNonneg s) (= ma (term-meta a)) (is-void-or-defined ma))
              ((set (term-meta t) (with-read-sig-nonneg ma))) :ruleset simplify)
        (rule ((= t (ScanSig s _ a b)) (SigNonneg s)
               (= ma (term-meta a)) (= mb (term-meta b))
               (is-defined-meta ma) (is-defined-meta mb))
              ((set (term-meta t) (with-scan-sig-nonneg ma mb))) :ruleset simplify)
        (rule ((= t (TapSig s _ _ a b c)) (SigNonneg s)
               (= ma (term-meta a)) (= mb (term-meta b)) (= mc (term-meta c))
               (is-defined-meta ma) (is-defined-meta mb) (is-defined-meta mc))
              ((set (term-meta t) (with-tap-sig-defined))) :ruleset simplify)
        (rule ((= p (Param e i)) (SigParamVal e i c))
              ((union p c) (subsume (Param e i))) :ruleset simplify)

        // Confluent resource-shape rewrites for empty/flat/2-point curves and
        // flat/2-stop linear-RGB gradients (keyed per Env).
        (relation CurveEmpty (Env i64 Term))
        (relation CurveFlat (Env i64 Term i64))
        (relation CurveSegment (Env i64 Term Term Term Term))
        (relation CurveCrossing (Env i64 Term Term Term Term))
        (relation CurveLinearIntegral (Env i64 Term Term Term Term Term Term))
        (relation CurveStep (Env i64 Term Term Term Term))
        (relation CurveStepCrossing (Env i64 Term Term Term Term Term Term i64))
        (relation CurveExp (Env i64 Term Term Term Term Term))
        (relation CurveExpIntegral (Env i64 Term Term Term Term Term Term))
        (relation CurveExpCrossing (Env i64 Term Term Term Term Term Term Term Term))
        (relation GradFlat (Env i64 Term i64))
        (relation GradLinear (Env i64 Term Term Term Term))

        (rule ((= t (Binary $CurveSample (Param e i) p)) (CurveEmpty e i r))
              ((union t r)
               (subsume (Binary $CurveSample (Param e i) p))) :ruleset simplify)
        (rule ((= t (Binary $CurveIntegral (Param e i) p)) (CurveEmpty e i r))
              ((union t r)
               (subsume (Binary $CurveIntegral (Param e i) p))) :ruleset simplify)
        (rule ((= t (Ternary $CurveFirstCrossing (Param e i) x b)) (CurveEmpty e i r))
              ((union t r)
               (subsume (Ternary $CurveFirstCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Ternary $CurveLastCrossing (Param e i) x b)) (CurveEmpty e i r))
              ((union t r)
               (subsume (Ternary $CurveLastCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Binary $CurveSample (Param e i) p)) (CurveFlat e i r 0))
              ((union t r)
               (subsume (Binary $CurveSample (Param e i) p))) :ruleset simplify)
        (rule ((= t (Binary $CurveSample (Param e i) p)) (CurveFlat e i r 1)
               (= mp (term-meta p)) (is-finite-meta mp))
              ((union t r)
               (subsume (Binary $CurveSample (Param e i) p))) :ruleset simplify)
        (rule ((= t (Binary $CurveIntegral (Param e i) p)) (CurveFlat e i r _))
              ((let prod (Binary $Multiply r p))
               (union t prod)
               (subsume (Binary $CurveIntegral (Param e i) p))) :ruleset simplify)
        (rule ((= t (Binary $CurveSample (Param e i) p))
               (CurveSegment e i pa pb pbase pslope))
              ((let x (Ternary $Clamp p pa pb))
               (let prod (Binary $Multiply x pslope))
               (let r (Binary $Add pbase prod))
               (union t r)
               (subsume (Binary $CurveSample (Param e i) p))) :ruleset simplify)
        (rule ((= t (Binary $CurveIntegral (Param e i) p))
               (CurveLinearIntegral e i pa pb pya pyb phalf parea0))
              ((let clamped (Ternary $Clamp p pa pb))
               (let d (Binary $Subtract clamped pa))
               (let seg (Binary $Multiply d (Binary $Add pya (Binary $Multiply d phalf))))
               (let lo (Binary $Multiply (Binary $Min $zero (Binary $Subtract p pa)) pya))
               (let hi (Binary $Multiply (Binary $Max $zero (Binary $Subtract p pb)) pyb))
               (let r (Binary $Subtract (Binary $Add (Binary $Add seg lo) hi) parea0))
               (union t r)
               (subsume (Binary $CurveIntegral (Param e i) p))) :ruleset simplify)
        (rule ((= t (Ternary $CurveFirstCrossing (Param e i) x b))
               (CurveCrossing e i pbias pscale plo phi))
              ((let prod (Binary $Multiply x pscale))
               (let pos (Binary $Add pbias prod))
               (let ge (Binary $GreaterEqual x plo))
               (let le (Binary $LessEqual x phi))
               (let ok_pos (Binary $GreaterEqual pos b))
               (let r1 (Choose ok_pos pos $missing))
               (let r2 (Choose le r1 $missing))
               (let r (Choose ge r2 $missing))
               (union t r)
               (subsume (Ternary $CurveFirstCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Ternary $CurveLastCrossing (Param e i) x b))
               (CurveCrossing e i pbias pscale plo phi))
              ((let prod (Binary $Multiply x pscale))
               (let pos (Binary $Add pbias prod))
               (let ge (Binary $GreaterEqual x plo))
               (let le (Binary $LessEqual x phi))
               (let ok_pos (Binary $LessEqual pos b))
               (let r1 (Choose ok_pos pos $missing))
               (let r2 (Choose le r1 $missing))
               (let r (Choose ge r2 $missing))
               (union t r)
               (subsume (Ternary $CurveLastCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Binary $CurveSample (Param e i) p))
               (CurveStep e i pthresh py0 py1 _)
               (= mp (term-meta p)) (is-finite-meta mp))
              ((let ge (Binary $GreaterEqual p pthresh))
               (let r (Choose ge py1 py0))
               (union t r)
               (subsume (Binary $CurveSample (Param e i) p))) :ruleset simplify)
        (rule ((= t (Binary $CurveIntegral (Param e i) p))
               (CurveStep e i pthresh py0 _ pdy))
              ((let base (Binary $Multiply p py0))
               (let past (Binary $Max $zero (Binary $Subtract p pthresh)))
               (let extra (Binary $Multiply pdy past))
               (let r (Binary $Add base extra))
               (union t r)
               (subsume (Binary $CurveIntegral (Param e i) p))) :ruleset simplify)
        (rule ((= t (Ternary $CurveFirstCrossing (Param e i) x b))
               (CurveStepCrossing e i pa pb _ py1 plo phi 1))
              ((let ge (Binary $GreaterEqual x plo))
               (let le (Binary $LessEqual x phi))
               (let ok_end (Binary $GreaterEqual pb b))
               (let hit_plat (Choose (Binary $Equal x py1) b $missing))
               (let inner (Choose (Binary $GreaterEqual pa b) pa hit_plat))
               (let r1 (Choose ok_end inner $missing))
               (let r2 (Choose le r1 $missing))
               (let r (Choose ge r2 $missing))
               (union t r)
               (subsume (Ternary $CurveFirstCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Ternary $CurveFirstCrossing (Param e i) x b))
               (CurveStepCrossing e i pa pb py0 _ plo phi 0))
              ((let ge (Binary $GreaterEqual x plo))
               (let le (Binary $LessEqual x phi))
               (let ok_end (Binary $GreaterEqual pb b))
               (let inner (Choose (Binary $Equal x py0) (Binary $Max pa b) pb))
               (let r1 (Choose ok_end inner $missing))
               (let r2 (Choose le r1 $missing))
               (let r (Choose ge r2 $missing))
               (union t r)
               (subsume (Ternary $CurveFirstCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Ternary $CurveLastCrossing (Param e i) x b))
               (CurveStepCrossing e i pa _ py0 py1 _ _ 1))
              ((let hit0 (Choose (Binary $Equal x py0)
                                 (Choose (Binary $LessEqual pa b) pa $missing)
                                 $missing))
               (let r (Choose (Binary $Equal x py1)
                              (Choose (Binary $LessEqual pa b) pa hit0)
                              hit0))
               (union t r)
               (subsume (Ternary $CurveLastCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Ternary $CurveLastCrossing (Param e i) x b))
               (CurveStepCrossing e i pa pb py0 py1 _ _ 0))
              ((let hit0 (Choose (Binary $Equal x py0)
                                 (Choose (Binary $LessEqual pa b) pa $missing)
                                 $missing))
               (let r (Choose (Binary $Equal x py1)
                              (Choose (Binary $LessEqual pb b) pb hit0)
                              hit0))
               (union t r)
               (subsume (Ternary $CurveLastCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Binary $CurveSample (Param e i) p))
               (CurveExp e i pxref prate plo_exp pscale pbase))
              ((let d (Binary $Subtract p pxref))
               (let w (Ternary $Clamp (Binary $Multiply d prate) plo_exp $zero))
               (let ew (Unary $Exp w))
               (let r (Binary $Add pbase (Binary $Multiply pscale ew)))
               (union t r)
               (subsume (Binary $CurveSample (Param e i) p))) :ruleset simplify)
        (rule ((= t (Binary $CurveIntegral (Param e i) p))
               (CurveExp e i pxref prate plo_exp pscale pbase)
               (CurveExpIntegral e i pa pb pya pyb pinv_rate parea0))
              ((let d (Binary $Subtract p pxref))
               (let w (Ternary $Clamp (Binary $Multiply d prate) plo_exp $zero))
               (let y (Binary $Add pbase (Binary $Multiply pscale (Unary $Exp w))))
               (let clamped (Ternary $Clamp p pa pb))
               (let seg (Binary $Add (Binary $Multiply pbase (Binary $Subtract clamped pa))
                                     (Binary $Multiply (Binary $Subtract y pya) pinv_rate)))
               (let lo (Binary $Multiply (Binary $Min $zero (Binary $Subtract p pa)) pya))
               (let hi (Binary $Multiply (Binary $Max $zero (Binary $Subtract p pb)) pyb))
               (let r (Binary $Subtract (Binary $Add (Binary $Add seg lo) hi) parea0))
               (union t r)
               (subsume (Binary $CurveIntegral (Param e i) p))) :ruleset simplify)
        (rule ((= t (Ternary $CurveFirstCrossing (Param e i) x b))
               (CurveExpCrossing e i pa pb pxref pinv_rate pinv_scale pshift plo phi))
              ((let arg (Binary $Add (Binary $Multiply x pinv_scale) pshift))
               (let raw (Binary $Add pxref (Binary $Multiply (Unary $Log arg) pinv_rate)))
               (let pos (Ternary $Clamp raw pa pb))
               (let ge (Binary $GreaterEqual x plo))
               (let le (Binary $LessEqual x phi))
               (let ok_pos (Binary $GreaterEqual pos b))
               (let r1 (Choose ok_pos pos $missing))
               (let r2 (Choose le r1 $missing))
               (let r (Choose ge r2 $missing))
               (union t r)
               (subsume (Ternary $CurveFirstCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Ternary $CurveLastCrossing (Param e i) x b))
               (CurveExpCrossing e i pa pb pxref pinv_rate pinv_scale pshift plo phi))
              ((let arg (Binary $Add (Binary $Multiply x pinv_scale) pshift))
               (let raw (Binary $Add pxref (Binary $Multiply (Unary $Log arg) pinv_rate)))
               (let pos (Ternary $Clamp raw pa pb))
               (let ge (Binary $GreaterEqual x plo))
               (let le (Binary $LessEqual x phi))
               (let ok_pos (Binary $LessEqual pos b))
               (let r1 (Choose ok_pos pos $missing))
               (let r2 (Choose le r1 $missing))
               (let r (Choose ge r2 $missing))
               (union t r)
               (subsume (Ternary $CurveLastCrossing (Param e i) x b))) :ruleset simplify)
        (rule ((= t (Binary $GradientSample (Param e i) p)) (GradFlat e i r 0))
              ((union t r)
               (subsume (Binary $GradientSample (Param e i) p))) :ruleset simplify)
        (rule ((= t (Binary $GradientSample (Param e i) p)) (GradFlat e i r 1)
               (= mp (term-meta p)) (is-finite-meta mp))
              ((union t r)
               (subsume (Binary $GradientSample (Param e i) p))) :ruleset simplify)
        (rule ((= t (Binary $GradientSample (Param e i) p))
               (GradLinear e i pa pb pstart pinv))
              ((let diff (Binary $Subtract p pstart))
               (let alpha (Binary $Multiply diff pinv))
               (let clamped (Ternary $Clamp alpha $zero $one))
               (let r (Ternary $Mix pa pb clamped))
               (union t r)
               (subsume (Binary $GradientSample (Param e i) p))) :ruleset simplify)
        (rule ((= t (Ternary $Hsv (Unary $Hue c) (Unary $Saturation c) (Unary $Intensity c)))
               (= mc (term-meta c)) (is-nonneg-meta mc))
              ((union t c)
               (subsume (Ternary $Hsv (Unary $Hue c) (Unary $Saturation c) (Unary $Intensity c))))
              :ruleset simplify)

        (rewrite (SigMix $sig_black x) x :ruleset simplify)
        (rewrite (SigMix x $sig_black) x :ruleset simplify)
        (rewrite (SigMix x x) x :ruleset simplify)
        (rewrite (ReadSig $sig_black m x) $black :ruleset simplify)
        (rewrite (TapSig $sig_black m j w sh v) $black :ruleset simplify)
        (rule ((= t (ScanSig $sig_black d decay $black))
               (= md (term-meta decay)) (is-finite-meta md))
              ((union t $black) (subsume (ScanSig $sig_black d decay $black))) :ruleset simplify)
        (rule ((= s (SigOp op $black)))
              ((union s $sig_black) (subsume (SigOp op $black))) :ruleset simplify)
        (rule ((= s (SigOp op (ReadSig src $Current $none))))
              ((union s src) (subsume (SigOp op (ReadSig src $Current $none)))) :ruleset simplify)

        (rewrite (Read e p $Local (Binary $Add (Context $PixelIndex) x))
                 (Read e p $Skip x) :ruleset simplify)
        (rewrite (Read e p $Local (Binary $Add x (Context $PixelIndex)))
                 (Read e p $Skip x) :ruleset simplify)
        (rewrite (ReadSig s $Local (Binary $Add (Context $PixelIndex) x))
                 (ReadSig s $Skip x) :ruleset simplify)
        (rewrite (ReadSig s $Local (Binary $Add x (Context $PixelIndex)))
                 (ReadSig s $Skip x) :ruleset simplify)

        // Non-subsuming in-e-graph exclusive-producer Op(Op) and Op(Mix) fusion.
        (relation FuseTarget (Signal))
        (ruleset fuse)
        (rule ((= r (ReadSig src $Current $none))
               (FuseTarget src)
               (= src (SigOp _ prod_body)))
              ((union r prod_body)) :ruleset fuse)
        (rule ((= r (ReadSig src $Current $none))
               (FuseTarget src)
               (= src (SigMix a b)))
              ((let ra (ReadSig a $Current $none))
               (let rb (ReadSig b $Current $none))
               (let m (Binary $Max ra rb))
               (union r m)) :ruleset fuse)
        (schedule run_fuse (saturate fuse))
        (rewrite (Unary $Red (Ternary $Rgb r g b)) r :ruleset simplify)
        (rewrite (Unary $Green (Ternary $Rgb r g b)) g :ruleset simplify)
        (rewrite (Unary $Blue (Ternary $Rgb r g b)) b :ruleset simplify)
        (rewrite (Unary $Not (Unary $Not a)) a :ruleset simplify)
        (rewrite (Unary $Negate (Unary $Negate a)) a :ruleset simplify)
        (rule ((= t (Binary $Equal a b)) (= ma (term-meta a)) (is-color ma))
              ((let ar (Unary $Red a)) (let br (Unary $Red b))
               (let ag (Unary $Green a)) (let bg (Unary $Green b))
               (let ab (Unary $Blue a)) (let bb (Unary $Blue b))
               (let eqr (Binary $Equal ar br))
               (let eqg (Binary $Equal ag bg))
               (let eqb (Binary $Equal ab bb))
               (let rg (Choose eqr eqg $no))
               (let r (Choose rg eqb $no))
               (union t r) (subsume (Binary $Equal a b))) :ruleset simplify)
        (rule ((= t (Binary $NotEqual a b)) (= ma (term-meta a)) (is-color ma))
              ((let ar (Unary $Red a)) (let br (Unary $Red b))
               (let ag (Unary $Green a)) (let bg (Unary $Green b))
               (let ab (Unary $Blue a)) (let bb (Unary $Blue b))
               (let eqr (Binary $Equal ar br))
               (let eqg (Binary $Equal ag bg))
               (let eqb (Binary $Equal ab bb))
               (let rg (Choose eqr eqg $no))
               (let all (Choose rg eqb $no))
               (let r (Unary $Not all))
               (union t r) (subsume (Binary $NotEqual a b))) :ruleset simplify)
        (rule ((= t (Binary $Divide a b)) (!= a $one) (!= b $one)
               (= mb (term-meta b)) (= inv (const-reciprocal mb)))
              ((let ic (Const inv))
               (let r (Binary $Multiply a ic))
               (union t r) (subsume (Binary $Divide a b))) :ruleset simplify)
        (rule ((= t (Ternary $Hsv h s v)) (= ms (term-meta s)) (is-zero-lit ms)
               (= mv (term-meta v)) (is-finite-meta mv))
              ((let r (Ternary $Rgb v v v)) (union t r) (subsume (Ternary $Hsv h s v))) :ruleset simplify)
        (rule ((= t (Unary $Sqrt (Binary $Multiply x x))) (= mx (term-meta x)) (is-float mx)
               (= mt (term-meta t)) (is-finite-meta mt))
              ((let r (Unary $Abs x)) (union t r) (subsume (Unary $Sqrt (Binary $Multiply x x)))) :ruleset simplify)
        (rewrite (Choose c $no $yes) (Unary $Not c) :ruleset simplify)
        // Non-subsuming: `Not` is an involution, so if `c` simultaneously rewrites to
        // `Not(x)` on the same tick, subsuming would delete both orientations.
        (rule ((= t (Choose (Unary $Not c) a b)))
              ((let r (Choose c b a)) (union t r)) :ruleset simplify)
        (rule ((= t (Choose cond a b)) (= cond (Choose cc x $yes))
               (!= cc $yes) (!= cc $no) (!= cond cc) (!= cond x)
               (= mc (term-meta cond)) (= ma (term-meta a)) (= mb (term-meta b))
               (is-movable-choose cond mc a ma b mb))
              ((let inner (Choose x a b))
               (let r (Choose cc inner a))
               (union t r)
               (subsume (Choose cond a b))) :ruleset simplify)
        (rule ((= t (Choose cond a b)) (= cond (Choose cc x $no))
               (!= cc $yes) (!= cc $no) (!= cond cc) (!= cond x)
               (= mc (term-meta cond)) (= ma (term-meta a)) (= mb (term-meta b))
               (is-movable-choose cond mc a ma b mb))
              ((let inner (Choose x a b))
               (let r (Choose cc inner b))
               (union t r)
               (subsume (Choose cond a b))) :ruleset simplify)
        (rule ((= t (Choose cond a b)) (= cond (Choose cc $yes y))
               (!= cc $yes) (!= cc $no) (!= cond cc) (!= cond y)
               (= mc (term-meta cond)) (= ma (term-meta a)) (= mb (term-meta b))
               (is-movable-choose cond mc a ma b mb))
              ((let inner (Choose y a b))
               (let r (Choose cc a inner))
               (union t r)
               (subsume (Choose cond a b))) :ruleset simplify)
        (rule ((= t (Choose cond a b)) (= cond (Choose cc $no y))
               (!= cc $yes) (!= cc $no) (!= cond cc) (!= cond y)
               (= mc (term-meta cond)) (= ma (term-meta a)) (= mb (term-meta b))
               (is-movable-choose cond mc a ma b mb))
              ((let inner (Choose y a b))
               (let r (Choose cc b inner))
               (union t r)
               (subsume (Choose cond a b))) :ruleset simplify)
        (rule ((= t (Choose c ch b)) (= ch (Choose c x y)) (!= c $yes) (!= c $no) (!= ch x))
              ((let r (Choose c x b)) (union t r) (subsume (Choose c ch b))) :ruleset simplify)
        (rule ((= t (Choose c a ch)) (= ch (Choose c x y)) (!= c $yes) (!= c $no) (!= ch y))
              ((let r (Choose c a y)) (union t r) (subsume (Choose c a ch))) :ruleset simplify)
        (rule ((= t (Binary $ValueOr ch b)) (= ch (Choose c $missing y)) (!= c $yes) (!= c $no) (!= ch y))
              ((let inner (Binary $ValueOr y b))
               (let r (Choose c b inner))
               (union t r)
               (subsume (Binary $ValueOr ch b))) :ruleset simplify)
        (rule ((= t (Binary $ValueOr ch b)) (= ch (Choose c x $missing)) (!= c $yes) (!= c $no) (!= ch x))
              ((let inner (Binary $ValueOr x b))
               (let r (Choose c inner b))
               (union t r)
               (subsume (Binary $ValueOr ch b))) :ruleset simplify)
        (rule ((= t (Binary $ValueOr ch b)) (= ch (Choose c b y)) (!= c $yes) (!= c $no) (!= ch y))
              ((let inner (Binary $ValueOr y b))
               (let r (Choose c b inner))
               (union t r)
               (subsume (Binary $ValueOr ch b))) :ruleset simplify)
        (rule ((= t (Binary $ValueOr ch b)) (= ch (Choose c x b)) (!= c $yes) (!= c $no) (!= ch x))
              ((let inner (Binary $ValueOr x b))
               (let r (Choose c inner b))
               (union t r)
               (subsume (Binary $ValueOr ch b))) :ruleset simplify)
        // Scalar fold collapse when empty, identity-valued, or loop-invariant.
        (rule ((= t (Fold op s j body $no d)) (is-scalar-fold op) (!= d $none))
              ((union t d) (subsume (Fold op s j body $no d))) :ruleset simplify)
        (rule ((= t (Fold op s j body $no $none)) (is-scalar-fold op)
               (= mb (term-meta body)) (= z (fold-identity op mb)))
              ((let zc (Const z)) (union t zc) (subsume (Fold op s j body $no $none))) :ruleset simplify)
        (rule ((= t (Fold op s j body f d)) (is-scalar-fold op) (!= d $none)
               (= j (Index s lo hi _ _)) (= mlo (term-meta lo)) (= mhi (term-meta hi))
               (is-entirely-le-meta mhi mlo))
              ((union t d) (subsume (Fold op s j body f d))) :ruleset simplify)
        (rule ((= t (Fold op s j body f $none)) (is-scalar-fold op)
               (= j (Index s lo hi _ _)) (= mlo (term-meta lo)) (= mhi (term-meta hi))
               (is-entirely-le-meta mhi mlo)
               (= mb (term-meta body)) (= z (fold-identity op mb)))
              ((let zc (Const z)) (union t zc) (subsume (Fold op s j body f $none))) :ruleset simplify)
        (rule ((= t (Fold op s j d f d)) (is-scalar-fold op) (!= d $none))
              ((union t d) (subsume (Fold op s j d f d))) :ruleset simplify)
        (rule ((= t (Fold op s j body f $none)) (is-scalar-fold op)
               (= mb (term-meta body)) (is-fold-identity op mb))
              ((union t body) (subsume (Fold op s j body f $none))) :ruleset simplify)
        (rule ((= t (Fold $Any s j body $none d))
               (= j (Index s lo hi _ _))
               (slot-not-free-in body s))
              ((let ne (Binary $Less lo hi))
               (let r (Choose ne body $no))
               (union t r) (subsume (Fold $Any s j body $none d))) :ruleset simplify)
        (rule ((= t (Fold $Any s j body f d)) (!= f $none)
               (= j (Index s lo hi _ _))
               (slot-not-free-in body s)
               (slot-not-free-in f s))
              ((let ne (Binary $Less lo hi))
               (let contribs (Choose ne f $no))
               (let r (Choose contribs body $no))
               (union t r) (subsume (Fold $Any s j body f d))) :ruleset simplify)
        (rule ((= t (Fold $All s j body $none d))
               (= j (Index s lo hi _ _))
               (slot-not-free-in body s))
              ((let ne (Binary $Less lo hi))
               (let r (Choose ne body $yes))
               (union t r) (subsume (Fold $All s j body $none d))) :ruleset simplify)
        (rule ((= t (Fold $All s j body f d)) (!= f $none)
               (= j (Index s lo hi _ _))
               (slot-not-free-in body s)
               (slot-not-free-in f s))
              ((let ne (Binary $Less lo hi))
               (let contribs (Choose ne f $no))
               (let r (Choose contribs body $yes))
               (union t r) (subsume (Fold $All s j body f d))) :ruleset simplify)
        (rule ((= t (Fold op s j body $none d)) (is-first-or-last op) (!= d $none)
               (= j (Index s lo hi _ _))
               (slot-not-free-in body s))
              ((let ne (Binary $Less lo hi))
               (let r (Choose ne body d))
               (union t r) (subsume (Fold op s j body $none d))) :ruleset simplify)
        (rule ((= t (Fold op s j body f d)) (is-first-or-last op) (!= f $none) (!= d $none)
               (= j (Index s lo hi _ _))
               (slot-not-free-in body s)
               (slot-not-free-in f s))
              ((let ne (Binary $Less lo hi))
               (let contribs (Choose ne f $no))
               (let r (Choose contribs body d))
               (union t r) (subsume (Fold op s j body f d))) :ruleset simplify)
        (rule ((= t (Fold op s j body $none $none)) (is-first-or-last op)
               (= j (Index s lo hi _ _))
               (slot-not-free-in body s)
               (= mb (term-meta body)) (= z (fold-identity op mb)))
              ((let zc (Const z))
               (let ne (Binary $Less lo hi))
               (let r (Choose ne body zc))
               (union t r) (subsume (Fold op s j body $none $none))) :ruleset simplify)
        (rule ((= t (Fold op s j body f $none)) (is-first-or-last op) (!= f $none)
               (= j (Index s lo hi _ _))
               (slot-not-free-in body s)
               (slot-not-free-in f s)
               (= mb (term-meta body)) (= z (fold-identity op mb)))
              ((let zc (Const z))
               (let ne (Binary $Less lo hi))
               (let contribs (Choose ne f $no))
               (let r (Choose contribs body zc))
               (union t r) (subsume (Fold op s j body f $none))) :ruleset simplify)
        (rule ((= t (Fold op s j body $none $none)) (is-min-max op)
               (= j (Index s lo hi _ _))
               (= mb (term-meta body)) (is-float mb) (slot-not-free-in body s)
               (= z (fold-identity op mb)))
              ((let zc (Const z))
               (let ne (Binary $Less lo hi))
               (let r (Choose ne body zc))
               (union t r) (subsume (Fold op s j body $none $none))) :ruleset simplify)
        (rule ((= t (Fold op s j body f $none)) (is-min-max op) (!= f $none)
               (= j (Index s lo hi _ _))
               (= mb (term-meta body)) (is-float mb) (slot-not-free-in body s)
               (slot-not-free-in f s)
               (= z (fold-identity op mb)))
              ((let zc (Const z))
               (let ne (Binary $Less lo hi))
               (let contribs (Choose ne f $no))
               (let r (Choose contribs body zc))
               (union t r) (subsume (Fold op s j body f $none))) :ruleset simplify)
        (rule ((= t (Fold op s j body $none d)) (is-min-max op) (!= d $none)
               (= j (Index s lo hi _ _))
               (= mb (term-meta body)) (is-float mb) (slot-not-free-in body s))
              ((let ne (Binary $Less lo hi))
               (let r (Choose ne body d))
               (union t r) (subsume (Fold op s j body $none d))) :ruleset simplify)
        (rule ((= t (Fold op s j body f d)) (is-min-max op) (!= f $none) (!= d $none)
               (= j (Index s lo hi _ _))
               (= mb (term-meta body)) (is-float mb) (slot-not-free-in body s)
               (slot-not-free-in f s))
              ((let ne (Binary $Less lo hi))
               (let contribs (Choose ne f $no))
               (let r (Choose contribs body d))
               (union t r) (subsume (Fold op s j body f d))) :ruleset simplify)
        (rule ((= t (Fold op s j body $none $none)) (is-min-max op)
               (= j (Index s lo hi _ _))
               (= mb (term-meta body)) (is-color-or-int mb) (slot-not-free-in body s)
               (= z (fold-identity op mb)))
              ((let zc (Const z))
               (let ne (Binary $Less lo hi))
               (let comb (Binary op zc body))
               (let r (Choose ne comb zc))
               (union t r) (subsume (Fold op s j body $none $none))) :ruleset simplify)
        (rule ((= t (Fold op s j body f $none)) (is-min-max op) (!= f $none)
               (= j (Index s lo hi _ _))
               (= mb (term-meta body)) (is-color-or-int mb) (slot-not-free-in body s)
               (slot-not-free-in f s)
               (= z (fold-identity op mb)))
              ((let zc (Const z))
               (let ne (Binary $Less lo hi))
               (let contribs (Choose ne f $no))
               (let comb (Binary op zc body))
               (let r (Choose contribs comb zc))
               (union t r) (subsume (Fold op s j body f $none))) :ruleset simplify)
        (rule ((= t (Fold op s j body $none d)) (is-min-max op) (!= d $none)
               (= j (Index s lo hi _ _))
               (= mb (term-meta body)) (is-color-or-int mb) (slot-not-free-in body s))
              ((let ne (Binary $Less lo hi))
               (let comb (Binary op d body))
               (let r (Choose ne comb d))
               (union t r) (subsume (Fold op s j body $none d))) :ruleset simplify)
        (rule ((= t (Fold op s j body f d)) (is-min-max op) (!= f $none) (!= d $none)
               (= j (Index s lo hi _ _))
               (= mb (term-meta body)) (is-color-or-int mb) (slot-not-free-in body s)
               (slot-not-free-in f s))
              ((let ne (Binary $Less lo hi))
               (let contribs (Choose ne f $no))
               (let comb (Binary op d body))
               (let r (Choose contribs comb d))
               (union t r) (subsume (Fold op s j body f d))) :ruleset simplify)

        (schedule settle
            (saturate ranges))

        // Equality saturation rules directly on Term.
        (ruleset analyze)
        (ruleset shapes)
        (ruleset explore)
        (ruleset derive)
        (ruleset validate)

        (rule ((= n (Ternary $Clamp c l h)) (= c (Ternary $Clamp x l h)) (!= n c) (!= c x))
              ((union n c) (subsume (Ternary $Clamp c l h))) :ruleset explore)
        (relation Extremum (Term Name Term Term))
        (rule ((= n (Binary op x y)) (is-min-max op))
              ((Extremum n op x y) (Extremum n op y x)) :ruleset analyze)
        (rule ((Extremum n op x m) (Extremum m op x _))
              ((union n m)) :ruleset explore)

        (relation Zero (Term))
        (relation Factor (Term Term f64))
        (relation Exponential (Term Term Term f64))
        (relation FiniteFactor (Term Term Term))

        (rule ((= mt (term-meta t)) (is-float mt) (is-zero-range-meta mt))
              ((Zero t)) :ruleset analyze)

        (rule ((= n (Unary $Exp x))) ((Factor x x 1.0)) :ruleset analyze)
        (rule ((= n (Unary $Exp (Binary $Divide x y))))
              ((Factor x x 1.0) (Factor y y 1.0)) :ruleset analyze)
        (rule ((any-of ((= p (Binary $Multiply x y))) ((= p (Binary $Multiply y x))))
               (= my (term-meta y)) (= k (meta-float-lit my)))
              ((Factor p x k)) :ruleset analyze)
        (rule ((= n (Unary $Exp p)) (Factor p x k))
              ((Exponential n x $none k)) :ruleset shapes)
        (rule ((= n (Unary $Exp (Binary $Divide a b))) (Factor a x k) (Factor b y l) (= q (/ k l)))
              ((Exponential n x y q)) :ruleset shapes)

        (relation Candidate (Term Term i64))
        (relation CheckAffine (Term Term i64))
        (relation CheckZero (Term Term Term))
        (relation CheckScale (Term Term Term))
        (relation CheckProduct (Term Term Term))
        (relation StageShift (Term Term Term i64))
        (relation CheckExpSplit (Term Term Term))
        (relation CheckSqCmp (Term Name Term Term Term))
        (relation CheckDiskBound (Term Term Term))
        (relation NonEmptyFold (Term))

        // Detect guaranteed non-empty Sum folds directly in the e-graph after
        // confluent simplification and loop tightening.
        (rule ((= n (Fold $Sum s j _ $none _))
               (= j (Index s lo hi _ _)) (= mlo (term-meta lo)) (= mhi (term-meta hi))
               (is-at-least-one (cardinality (meta-bounds mlo) (meta-bounds mhi))))
              ((NonEmptyFold n)) :ruleset analyze)
        (rule ((= n (Fold $Sum _ j _ f _))
               (= f (Choose (Binary $GreaterEqual at $iz)
                            (Binary $Less at (Context $TargetCount))
                            $no))
               (any-of ((= at (Binary $Add (Context $PixelIndex) j)))
                       ((= at (Binary $Add j (Context $PixelIndex))))))
              ((NonEmptyFold n)) :ruleset analyze)

        (rule ((CheckAffine orig dist pref) (!= orig dist))
              ((Candidate orig dist pref)) :ruleset validate)

        // Validate sqrt-comparison squaring only when `r * r` stays finite.
        (rule ((CheckSqCmp n op a b sq) (= ms (term-meta sq)) (is-finite-meta ms))
              ((let r (Binary op a b)) (Candidate n r 0)) :ruleset validate)

        // Validate ring-to-disk outer bound only when `(c + w)^2` stays finite.
        (rule ((CheckDiskBound n hi2 r) (= mh (term-meta hi2)) (is-finite-meta mh))
              ((Candidate n r 1)) :ruleset validate)

        // Validate exponential splitting only when both split factors stay finite.
        (rule ((CheckExpSplit n ea eb) (= ma (term-meta ea)) (is-finite-meta ma)
               (= mb (term-meta eb)) (is-finite-meta mb))
              ((let r (Binary $Multiply ea eb)) (Candidate n r 2)) :ruleset validate)

        // x +/- z equals x if z is always zero whenever x is present.
        (rule ((CheckZero n x z)) ((Estimate x z)) :ruleset ranges)
        (rule ((CheckZero n x z) (= b (under x z)) (is-finite b))
              ((Candidate n x 7)) :ruleset validate)

        // A color operand always comes first in a well-typed product.
        (rule ((CheckScale n x k) (= mk (term-meta k)) (is-finite-meta mk) (= mx (term-meta x)) (is-color mx))
              ((let r (Binary $Multiply x k)) (Candidate n r 8)) :ruleset validate)
        (rule ((CheckScale n x k) (= mk (term-meta k)) (is-finite-meta mk) (is-float mk) (= mx (term-meta x)) (is-float mx))
              ((let r (Binary $Multiply x k)) (Candidate n r 8)) :ruleset validate)
        (rule ((CheckScale n x k) (= mk (term-meta k)) (is-finite-meta mk) (is-color mk) (= mx (term-meta x)) (is-float mx))
              ((let r (Binary $Multiply k x)) (Candidate n r 8)) :ruleset validate)
        (rule ((CheckProduct n x k) (= mk (term-meta k)) (is-finite-meta mk))
              ((let r (Binary $Multiply x k)) (Candidate n r 9)) :ruleset validate)

        // Integral powers by squaring (positive and negative integer exponents).
        (relation Raise (Term Term i64 i64))
        (relation RaiseNeg (Term Term i64 i64))
        (relation RequiredPower (Term i64))
        (function raised (Term i64) Term :no-merge)
        (rule ((Raise n x k pref)) ((RequiredPower x k)) :ruleset derive)
        (rule ((RaiseNeg n x k pref)) ((RequiredPower x k)) :ruleset derive)
        (rule ((RequiredPower x k) (> k 1)) ((RequiredPower x (/ k 2))) :ruleset derive)
        (rule ((RequiredPower x 1)) ((set (raised x 1) x)) :ruleset derive)
        (rule ((RequiredPower x k) (> k 1) (= 0 (% k 2)) (= h (raised x (/ k 2))))
              ((let r (Binary $Multiply h h)) (set (raised x k) r)) :ruleset derive)
        (rule ((RequiredPower x k) (> k 1) (= 1 (% k 2)) (= h (raised x (/ k 2))))
              ((let sq (Binary $Multiply h h)) (let r (Binary $Multiply sq x)) (set (raised x k) r)) :ruleset derive)
        (rule ((Raise n x k pref) (= y (raised x k)))
              ((Candidate n y pref)) :ruleset validate)
        (rule ((RaiseNeg n x k pref) (= y (raised x k)))
              ((let r (Binary $Divide $one y)) (Candidate n r pref)) :ruleset validate)

        (rule ((= n (Binary $Power x y)) (= mx (term-meta x)) (is-float mx)
               (= my (term-meta y)) (= exponent (meta-float-lit my)) (= k (int-exponent exponent)))
              ((Raise n x k 0)) :ruleset explore)
        (rule ((= n (Binary $Power x y)) (= mx (term-meta x)) (is-float mx) (is-finite-meta mx)
               (= my (term-meta y)) (= exponent (meta-float-lit my)) (= k (neg-int-exponent exponent)))
              ((RaiseNeg n x k 0)) :ruleset explore)
        (rule ((= n (Binary $Power x y)) (= mx (term-meta x)) (is-float mx) (is-finite-meta mx) (is-nonnegative-meta mx)
               (= my (term-meta y)) (is-half-lit my))
              ((let r (Unary $Sqrt x)) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Binary $Power x y)) (= mx (term-meta x)) (is-float mx) (is-finite-meta mx)
               (= my (term-meta y)) (is-neg-one-lit my))
              ((let r (Binary $Divide $one x)) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Binary $Multiply (Unary $Sqrt x) (Unary $Sqrt x)))
               (= mx (term-meta x)) (is-float mx) (is-nonnegative-meta mx))
              ((Candidate n x 0)) :ruleset explore)
        // Distribute unary negation out of float products so `(-sqrt(u)) * sqrt(u)`
        // simplifies to `-u` and constant factors fold cleanly.
        (rule ((any-of ((= n (Binary $Multiply (Unary $Negate a) b)))
                       ((= n (Binary $Multiply a (Unary $Negate b)))))
               (= ma (term-meta a)) (is-float ma) (= mb (term-meta b)) (is-float mb))
              ((let p (Binary $Multiply a b))
               (let r (Unary $Negate p))
               (Candidate n r 1)) :ruleset explore)
        (rule ((any-of ((= n (Unary $Exp (Binary $Add a b))))
                       ((= n (Unary $Exp (Binary $Add b a)))))
               (= ma (term-meta a)) (is-float ma) (is-finite-meta ma)
               (= mb (term-meta b)) (is-float mb) (is-finite-meta mb)
               (stage-lt mb ma))
              ((let ea (Unary $Exp a)) (let eb (Unary $Exp b))
               (CheckExpSplit n ea eb)) :ruleset explore)
        (rule ((Exponential n x y p) (Exponential base x y q) (= k (power-ratio p q)))
              ((Raise n base k -1)) :ruleset explore)
        (rule ((= n (Ternary $Mix a b t)) (= ma (term-meta a)) (is-zero-lit ma))
              ((let r (Binary $Multiply b t)) (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Ternary $Mix a b t)) (= mt (term-meta t)) (is-half-lit mt)
               (= ma (term-meta a)) (is-real ma) (is-finite-meta ma)
               (= mb (term-meta b)) (is-finite-meta mb))
              ((let s (Binary $Add a b)) (CheckScale n s t)) :ruleset explore)

        // Evaluate a tail expression under a strict comparison at the clamp boundary.
        (relation Threshold (Term bool Term Term Term Term))
        (rule ((= c (Binary $Less x k)) (= n (Choose c a b)) (= mn (term-meta n)) (is-float mn))
              ((Threshold n true x k a b)) :ruleset shapes)
        (rule ((= c (Binary $Greater x k)) (= n (Choose c a b)) (= mn (term-meta n)) (is-float mn))
              ((Threshold n false x k a b)) :ruleset shapes)
        (relation At (bool Term Term Term i64))
        (relation AtValue (bool Term Term Term i64 Term))
        (rule ((Threshold n side x k a y)) ((At side x k y 4)) :ruleset derive)
        (rule ((At side x k y d) (= my (term-meta y)) (is-const-meta my))
              ((AtValue side x k y d y)) :ruleset derive)
        (rule ((At true x k y d) (> d 0) (= y (Ternary $Clamp x k h))
               (= mk (term-meta k)) (is-finite-meta mk)
               (= mh (term-meta h)) (is-finite-meta mh) (is-entirely-le-meta mk mh))
              ((AtValue true x k y d k)) :ruleset derive)
        (rule ((At false x k y d) (> d 0) (= y (Ternary $Clamp x l k))
               (= ml (term-meta l)) (is-finite-meta ml)
               (= mk (term-meta k)) (is-finite-meta mk) (is-entirely-le-meta ml mk))
              ((AtValue false x k y d k)) :ruleset derive)
        (rule ((At s x k y d) (> d 0) (= y (Binary op a b)) (is-edge-arith op))
              ((At s x k a (- d 1)) (At s x k b (- d 1))) :ruleset derive)
        (rule ((At s x k y d) (> d 0) (= y (Binary op a b)) (is-edge-arith op)
               (= h (- d 1)) (AtValue s x k a h u) (AtValue s x k b h v))
              ((let r (Binary op u v)) (AtValue s x k y d r)) :ruleset derive)
        (rule ((Threshold n s x k a y) (AtValue s x k y 4 a))
              ((Candidate n y 2)) :ruleset validate)

        // Lift pure pointwise work out of a pixel-dependent select.
        (relation PixelSelect (Term Term Term Term))
        (rule ((= n (Choose c a b)) (= mc (term-meta c)) (is-stage4 mc))
              ((PixelSelect n c a b)) :ruleset analyze)
        (rule ((PixelSelect n c a b) (!= a b) (= a (Unary op x)) (= b (Unary op y))
               (= mx (term-meta x)) (is-scalar mx) (= my (term-meta y)) (same-ty mx my) (is-pointwise-unary op))
              ((let inner (Choose c x y)) (let r (Unary op inner)) (Candidate n r 3)) :ruleset explore)
        (rule ((PixelSelect n c a b) (!= a b) (= a (Binary op x y)) (= b (Binary op x v))
               (is-liftable op) (= my (term-meta y)) (= mv (term-meta v)) (same-ty my mv))
              ((let inner (Choose c y v)) (let r (Binary op x inner)) (Candidate n r 3)) :ruleset explore)
        (rule ((PixelSelect n c a b) (!= a b) (= a (Binary op x y)) (= b (Binary op u y))
               (is-liftable op) (= mx (term-meta x)) (is-numeric mx) (= mu (term-meta u)) (same-ty mx mu))
              ((let inner (Choose c x u)) (let r (Binary op inner y)) (Candidate n r 3)) :ruleset explore)
        (rule ((PixelSelect n c a b) (= b (Binary $Multiply a k))
               (= ma (term-meta a)) (is-color ma) (= mk (term-meta k)) (is-float mk))
              ((let inner (Choose c $one k)) (let r (Binary $Multiply a inner)) (Candidate n r 4)) :ruleset explore)
        (rule ((PixelSelect n c a b) (= a (Binary $Multiply b k))
               (= mb (term-meta b)) (is-color mb) (= mk (term-meta k)) (is-float mk))
              ((let inner (Choose c k $one)) (let r (Binary $Multiply b inner)) (Candidate n r 4)) :ruleset explore)

        (rule ((= n (Binary $GradientSample p (Ternary $Clamp x l h)))
               (= p (Param e i)) (= ml (term-meta l)) (= lo (meta-float-lit ml))
               (= mh (term-meta h)) (= hi (meta-float-lit mh))
               (is-covers (param-bounds e i) lo hi))
              ((let r (Binary $GradientSample p x)) (Candidate n r 5)) :ruleset explore)

        // Push curve/gradient queries into lower-stage `Choose` arms so constant
        // or flat branches exposed during e-sat collapse cleanly.
        (rule ((= n (Binary op (Choose test x y) a)) (is-curve-or-grad-bin op)
               (= mt (term-meta test)) (is-low-stage mt))
              ((let qx (Binary op x a)) (let qy (Binary op y a))
               (let r (Choose test qx qy)) (Candidate n r 2)) :ruleset explore)
        (rule ((= n (Ternary op (Choose test x y) a b)) (is-curve-crossing op)
               (= mt (term-meta test)) (is-low-stage mt))
              ((let qx (Ternary op x a b)) (let qy (Ternary op y a b))
               (let r (Choose test qx qy)) (Candidate n r 2)) :ruleset explore)

        (rule ((any-of ((= n (Binary $Add x b))) ((= n (Binary $Add b x))))
               (Factor b t v) (is-neg-one v) (= mn (term-meta n)) (is-real mn))
              ((let r (Binary $Subtract x t)) (Candidate n r 6)) :ruleset explore)
        (rule ((= n (Binary $Subtract x b)) (Factor b t v) (is-neg-one v) (= mn (term-meta n)) (is-real mn))
              ((let r (Binary $Add x t)) (Candidate n r 6)) :ruleset explore)

        // Factor a shared multiplier.
        (rule ((= p (Binary $Multiply a b)) (= mp (term-meta p)) (is-finite-meta mp))
              ((FiniteFactor p a b) (FiniteFactor p b a)) :ruleset analyze)
        (rule ((= n (Binary $Add a b)) (= mn (term-meta n)) (is-real mn)
               (FiniteFactor a common t) (FiniteFactor b common u)
               (= mt (term-meta t)) (is-real mt) (= mu (term-meta u)) (same-ty mt mu))
              ((let r (Binary $Add t u)) (CheckScale n common r)) :ruleset explore)
        (rule ((= n (Binary $Subtract a b)) (= mn (term-meta n)) (is-real mn)
               (FiniteFactor a common t) (FiniteFactor b common u)
               (= mt (term-meta t)) (is-real mt) (= mu (term-meta u)) (same-ty mt mu))
              ((let r (Binary $Subtract t u)) (CheckScale n common r)) :ruleset explore)

        (rule ((= n (Binary $Add a b)) (= mn (term-meta n)) (is-float mn) (Zero b))
              ((CheckZero n a b)) :ruleset explore)
        (rule ((= n (Binary $Subtract a b)) (= mn (term-meta n)) (is-float mn) (Zero b))
              ((CheckZero n a b)) :ruleset explore)

        (relation Product (Term Term Term Term))
        (rule ((= n (Binary $Multiply inner k)) (!= n inner) (FiniteFactor inner x t) (!= n x) (!= inner x)
               (= mn (term-meta n)) (= mi (term-meta inner)) (= mx (term-meta x))
               (depth-lt mx mi) (depth-lt mx mn))
              ((Product n k x t)) :ruleset shapes)
        (rule ((= n (Binary $Multiply k inner)) (!= n inner) (FiniteFactor inner x t) (!= n x) (!= inner x)
               (= mk (term-meta k)) (is-float mk)
               (= mn (term-meta n)) (= mi (term-meta inner)) (is-float mi) (= mx (term-meta x))
               (depth-lt mx mi) (depth-lt mx mn))
              ((Product n k x t)) :ruleset shapes)
        (rule ((Product n k x t) (= mx (term-meta x)) (is-color mx) (= mt (term-meta t)) (is-float mt))
              ((let r (Binary $Multiply k t)) (CheckProduct n x r)) :ruleset explore)
        (rule ((Product n k x t) (= mx (term-meta x)) (is-stage4 mx) (is-float mx)
               (= mn (term-meta n)) (s4-depth-lt mx mn)
               (= mt (term-meta t)) (is-low-stage mt) (is-float mt)
               (= mk (term-meta k)) (is-low-stage mk))
              ((let r (Binary $Multiply t k)) (CheckProduct n x r)) :ruleset explore)

        // Reciprocal hoisting: hoist lower-stage float divisors (`real(x / d)`
        // maps `d == 0` and missing `d` to `NaN`, matching `real(x * real(1 / d))`).
        (rule ((= n (Binary $Divide x d)) (!= x $one) (!= d $one) (!= d $zero)
               (= mx (term-meta x)) (is-real mx)
               (= md (term-meta d)) (is-float md) (stage-lt md mx))
              ((let inv (Binary $Divide $one d))
               (let r (Binary $Multiply x inv))
               (Candidate n r 4)) :ruleset explore)

        // Stage-directed per-pixel additive LICM via sparse StageShift helper:
        //   kind 0: parent = high + low
        //   kind 1: parent = high - low
        //   kind 2: parent = low - high
        // Strictly ordered by `stage4_depth` (`high < p < n`) so cyclic e-classes
        // (e.g., `p = q + d` and `q = p - d` under affine rewrites) cannot ping-pong.
        (rule ((any-of ((= p (Binary $Add high low))) ((= p (Binary $Add low high))))
               (= mp (term-meta p)) (is-real mp)
               (= mh (term-meta high)) (is-stage4 mh) (s4-depth-lt mh mp)
               (= ml (term-meta low)) (same-ty mh ml) (is-low-stage ml) (is-finite-meta ml))
              ((StageShift p high low 0)) :ruleset shapes)
        (rule ((= p (Binary $Subtract high low)) (= mp (term-meta p)) (is-real mp)
               (= mh (term-meta high)) (is-stage4 mh) (s4-depth-lt mh mp)
               (= ml (term-meta low)) (same-ty mh ml) (is-low-stage ml) (is-finite-meta ml))
              ((StageShift p high low 1)) :ruleset shapes)
        (rule ((= p (Binary $Subtract low high)) (= mp (term-meta p)) (is-real mp)
               (= mh (term-meta high)) (is-stage4 mh) (s4-depth-lt mh mp)
               (= ml (term-meta low)) (same-ty mh ml) (is-low-stage ml) (is-finite-meta ml))
              ((StageShift p high low 2)) :ruleset shapes)

        (rule ((any-of ((= n (Binary $Add p low2))) ((= n (Binary $Add low2 p))))
               (StageShift p high low1 0) (!= n p) (!= n high)
               (= mh (term-meta high)) (= mn (term-meta n)) (s4-depth-lt mh mn)
               (= m2 (term-meta low2)) (same-ty mh m2) (is-low-stage m2) (is-finite-meta m2))
              ((let inner (Binary $Add low1 low2))
               (let r (Binary $Add high inner))
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract p low2)) (StageShift p high low1 0) (!= n p) (!= n high)
               (= mh (term-meta high)) (= mn (term-meta n)) (s4-depth-lt mh mn)
               (= m2 (term-meta low2)) (same-ty mh m2) (is-low-stage m2) (is-finite-meta m2))
              ((let inner (Binary $Subtract low1 low2))
               (let r (Binary $Add high inner))
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract low2 p)) (StageShift p high low1 0) (!= n p) (!= n high)
               (= mh (term-meta high)) (= mn (term-meta n)) (s4-depth-lt mh mn)
               (= m2 (term-meta low2)) (same-ty mh m2) (is-low-stage m2) (is-finite-meta m2))
              ((let inner (Binary $Subtract low2 low1))
               (let r (Binary $Subtract inner high))
               (Candidate n r 4)) :ruleset explore)
        (rule ((any-of ((= n (Binary $Add p low2))) ((= n (Binary $Add low2 p))))
               (StageShift p high low1 1) (!= n p) (!= n high)
               (= mh (term-meta high)) (= mn (term-meta n)) (s4-depth-lt mh mn)
               (= m2 (term-meta low2)) (same-ty mh m2) (is-low-stage m2) (is-finite-meta m2))
              ((let inner (Binary $Subtract low2 low1))
               (let r (Binary $Add high inner))
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract p low2)) (StageShift p high low1 1) (!= n p) (!= n high)
               (= mh (term-meta high)) (= mn (term-meta n)) (s4-depth-lt mh mn)
               (= m2 (term-meta low2)) (same-ty mh m2) (is-low-stage m2) (is-finite-meta m2))
              ((let inner (Binary $Add low1 low2))
               (let r (Binary $Subtract high inner))
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract low2 p)) (StageShift p high low1 1) (!= n p) (!= n high)
               (= mh (term-meta high)) (= mn (term-meta n)) (s4-depth-lt mh mn)
               (= m2 (term-meta low2)) (same-ty mh m2) (is-low-stage m2) (is-finite-meta m2))
              ((let inner (Binary $Add low2 low1))
               (let r (Binary $Subtract inner high))
               (Candidate n r 4)) :ruleset explore)
        (rule ((any-of ((= n (Binary $Add p low2))) ((= n (Binary $Add low2 p))))
               (StageShift p high low1 2) (!= n p) (!= n high)
               (= mh (term-meta high)) (= mn (term-meta n)) (s4-depth-lt mh mn)
               (= m2 (term-meta low2)) (same-ty mh m2) (is-low-stage m2) (is-finite-meta m2))
              ((let inner (Binary $Add low1 low2))
               (let r (Binary $Subtract inner high))
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract p low2)) (StageShift p high low1 2) (!= n p) (!= n high)
               (= mh (term-meta high)) (= mn (term-meta n)) (s4-depth-lt mh mn)
               (= m2 (term-meta low2)) (same-ty mh m2) (is-low-stage m2) (is-finite-meta m2))
              ((let inner (Binary $Subtract low1 low2))
               (let r (Binary $Subtract inner high))
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract low2 p)) (StageShift p high low1 2) (!= n p) (!= n high)
               (= mh (term-meta high)) (= mn (term-meta n)) (s4-depth-lt mh mn)
               (= m2 (term-meta low2)) (same-ty mh m2) (is-low-stage m2) (is-finite-meta m2))
              ((let inner (Binary $Subtract low2 low1))
               (let r (Binary $Add high inner))
               (Candidate n r 4)) :ruleset explore)

        // Color & HSV hoisting / factoring / RGB-space desaturation.
        (rule ((any-of ((= n (Ternary $Hsv (Unary $Hue c) (Unary $Saturation c) (Binary $Multiply (Unary $Intensity c) k))))
                       ((= n (Ternary $Hsv (Unary $Hue c) (Unary $Saturation c) (Binary $Multiply k (Unary $Intensity c))))))
               (= mk (term-meta k)) (is-float mk)
               (= mc (term-meta c)) (is-finite-meta mc) (is-nonnegative-meta mc))
              ((let r (Binary $Multiply c k))
               (Candidate n r 1)) :ruleset explore)
        (rule ((any-of ((= n (Ternary $Hsv (Unary $Hue c) (Binary $Multiply (Unary $Saturation c) k) v)))
                       ((= n (Ternary $Hsv (Unary $Hue c) (Binary $Multiply k (Unary $Saturation c)) v))))
               (= v (Unary $Intensity c))
               (= mk (term-meta k)) (is-float mk) (is-finite-meta mk)
               (= mc (term-meta c)) (is-finite-meta mc) (is-nonnegative-meta mc))
              ((let gray (Ternary $Rgb v v v))
               (let r (Ternary $Mix gray c k))
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Ternary $Hsv (Unary $Hue c) (Ternary $Mix (Unary $Saturation c) z t) v))
               (= v (Unary $Intensity c)) (= mz (term-meta z)) (is-zero-lit mz)
               (= mc (term-meta c)) (is-finite-meta mc) (is-nonnegative-meta mc)
               (= mt (term-meta t)) (is-finite-meta mt))
              ((let gray (Ternary $Rgb v v v))
               (let r (Ternary $Mix c gray t))
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Ternary $Hsv h s v)) (!= v $one)
               (= mh (term-meta h)) (is-finite-meta mh)
               (= ms (term-meta s)) (is-finite-meta ms)
               (= mv (term-meta v)) (is-finite-meta mv)
               (stage-lt mh mv) (stage-lt ms mv))
              ((let unit (Ternary $Hsv h s $one))
               (let r (Binary $Multiply unit v))
               (Candidate n r 3)) :ruleset explore)
        (rule ((= n (Ternary $Hsv h s v)) (FiniteFactor v v1 v2)
               (= mh (term-meta h)) (is-finite-meta mh)
               (= ms (term-meta s)) (is-finite-meta ms)
               (= m1 (term-meta v1)) (is-finite-meta m1)
               (= m2 (term-meta v2)) (is-finite-meta m2)
               (stage-lt m2 m1))
              ((let inner (Ternary $Hsv h s v1))
               (let r (Binary $Multiply inner v2))
               (Candidate n r 5)) :ruleset explore)
        (rule ((= n (Ternary $Rgb r1 g1 b1))
               (FiniteFactor r1 a k) (FiniteFactor g1 b k) (FiniteFactor b1 c k)
               (= mk (term-meta k)) (is-float mk)
               (= ma (term-meta a)) (is-finite-meta ma)
               (= mb (term-meta b)) (is-finite-meta mb)
               (= mc (term-meta c)) (is-finite-meta mc))
              ((let base (Ternary $Rgb a b c))
               (let r (Binary $Multiply base k))
               (Candidate n r 5)) :ruleset explore)

        // Eliminate sqrt in order comparisons against finite bounds:
        // `sqrt(u) <op> r` <=> `u <op> r * r` when `u >= 0`, `r >= 0`, and `r * r` is finite.
        // For a possibly-negative lower-stage `r`, guard the sign at `r`'s stage (`r >= 0 ? r * r : -1.0 | missing`).
        // Unlocks `I::Disk` tile culling for `length(p - c) <= r` and avoids per-pixel `Sqrt`.
        (rule ((= n (Binary op (Unary $Sqrt u) r)) (is-order-cmp op)
               (= mu (term-meta u)) (is-float mu) (is-nonnegative-meta mu)
               (= mr (term-meta r)) (is-float mr) (is-finite-meta mr) (is-nonnegative-meta mr))
              ((let r2 (Binary $Multiply r r))
               (CheckSqCmp n op u r2 r2)) :ruleset explore)
        (rule ((= n (Binary op r (Unary $Sqrt u))) (is-order-cmp op)
               (= mu (term-meta u)) (is-float mu) (is-nonnegative-meta mu)
               (= mr (term-meta r)) (is-float mr) (is-finite-meta mr) (is-nonnegative-meta mr))
              ((let r2 (Binary $Multiply r r))
               (CheckSqCmp n op r2 u r2)) :ruleset explore)
        (rule ((= n (Binary op (Unary $Sqrt u) r)) (is-lt-cmp op)
               (= mu (term-meta u)) (is-float mu) (is-nonnegative-meta mu)
               (= mr (term-meta r)) (is-float mr) (stage-lt mr mu) (is-finite-meta mr) (is-may-be-negative-meta mr))
              ((let r2 (Binary $Multiply r r))
               (let nonneg (Binary $GreaterEqual r $zero))
               (let rhs (Choose nonneg r2 $missing))
               (CheckSqCmp n op u rhs r2)) :ruleset explore)
        (rule ((= n (Binary op (Unary $Sqrt u) r)) (is-gt-cmp op)
               (= mu (term-meta u)) (is-float mu) (is-nonnegative-meta mu)
               (= mr (term-meta r)) (is-float mr) (stage-lt mr mu) (is-finite-meta mr) (is-may-be-negative-meta mr))
              ((let r2 (Binary $Multiply r r))
               (let nonneg (Binary $GreaterEqual r $zero))
               (let rhs (Choose nonneg r2 $neg_one))
               (CheckSqCmp n op u rhs r2)) :ruleset explore)
        (rule ((= n (Binary op r (Unary $Sqrt u))) (is-gt-cmp op)
               (= mu (term-meta u)) (is-float mu) (is-nonnegative-meta mu)
               (= mr (term-meta r)) (is-float mr) (stage-lt mr mu) (is-finite-meta mr) (is-may-be-negative-meta mr))
              ((let r2 (Binary $Multiply r r))
               (let nonneg (Binary $GreaterEqual r $zero))
               (let lhs (Choose nonneg r2 $missing))
               (CheckSqCmp n op lhs u r2)) :ruleset explore)
        (rule ((= n (Binary op r (Unary $Sqrt u))) (is-lt-cmp op)
               (= mu (term-meta u)) (is-float mu) (is-nonnegative-meta mu)
               (= mr (term-meta r)) (is-float mr) (stage-lt mr mu) (is-finite-meta mr) (is-may-be-negative-meta mr))
              ((let r2 (Binary $Multiply r r))
               (let nonneg (Binary $GreaterEqual r $zero))
               (let lhs (Choose nonneg r2 $neg_one))
               (CheckSqCmp n op lhs u r2)) :ruleset explore)

        // Lift `if cond { body } else { zero/black }` out of Sum/Max fold bodies into the fold
        // filter so tile-based spatial culling (`I::Disk`), guards, and compaction apply.
        (rule ((= n (Fold $Sum s j (Choose c a $black) $none d)))
              ((let r (Fold $Sum s j a c d)) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Sum s j (Choose c $black b) $none d)))
              ((let nc (Unary $Not c))
               (let r (Fold $Sum s j b nc d)) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Sum s j (Choose c a $zero) $none d)))
              ((let r (Fold $Sum s j a c d)) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Sum s j (Choose c $zero b) $none d)))
              ((let nc (Unary $Not c))
               (let r (Fold $Sum s j b nc d)) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Max s j (Choose c a $black) $none $none)) (= ma (term-meta a)) (is-color ma))
              ((let r (Fold $Max s j a c $none)) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Max s j (Choose c $black b) $none $none)) (= mb (term-meta b)) (is-color mb))
              ((let nc (Unary $Not c))
               (let r (Fold $Max s j b nc $none)) (Candidate n r 0)) :ruleset explore)

        // Pure boolean ring-to-squared-disk rewrites for `abs(sqrt(u) - c) <= w`
        // (all `c, w >= 0`) and `abs(sqrt(u) - c) < w` (when `w <= c`).
        // Eliminates `sqrt`, `abs`, and `subtract` everywhere (Shockwave, Ball,
        // LlmRingParticles) and exposes `u < (c + w)^2` to trailing-filter `I::Disk`.
        (rule ((= n (Binary $LessEqual (Unary $Abs (Binary $Subtract (Unary $Sqrt u) c)) w))
               (= mu (term-meta u)) (is-nonnegative-meta mu)
               (= mc (term-meta c)) (is-low-stage mc) (is-finite-meta mc) (is-nonnegative-meta mc)
               (= mw (term-meta w)) (is-low-stage mw) (is-finite-meta mw) (is-nonnegative-meta mw))
              ((let hi (Binary $Add c w))
               (let hi2 (Binary $Multiply hi hi))
               (let diff (Binary $Subtract c w))
               (let lo (Binary $Max $zero diff))
               (let lo2 (Binary $Multiply lo lo))
               (let outer (Binary $LessEqual u hi2))
               (let inner (Binary $GreaterEqual u lo2))
               (let r (Choose outer inner $no))
               (CheckDiskBound n hi2 r)) :ruleset explore)
        (rule ((= n (Binary $Less (Unary $Abs (Binary $Subtract (Unary $Sqrt u) c)) w))
               (= mu (term-meta u)) (is-nonnegative-meta mu)
               (= mc (term-meta c)) (is-low-stage mc) (is-finite-meta mc) (is-nonnegative-meta mc)
               (= mw (term-meta w)) (is-low-stage mw) (is-finite-meta mw) (is-nonnegative-meta mw)
               (is-entirely-le-meta mw mc))
              ((let hi (Binary $Add c w))
               (let hi2 (Binary $Multiply hi hi))
               (let lo (Binary $Subtract c w))
               (let lo2 (Binary $Multiply lo lo))
               (let outer (Binary $Less u hi2))
               (let inner (Binary $Greater u lo2))
               (let r (Choose outer inner $no))
               (CheckDiskBound n hi2 r)) :ruleset explore)

        // Swapped-coordinate symmetry in symmetric `abs(a) <= r && abs(b) <= r` guards
        // (e.g., Snowflakes' `Three` orientation swap before the box test).
        (rule ((= n (Choose (Binary $LessEqual (Unary $Abs (Choose s b a)) r)
                            (Choose (Binary $LessEqual (Unary $Abs (Choose s a b)) r) rest $no)
                            $no))
               (= ma (term-meta a)) (is-float ma) (= mb (term-meta b)) (is-float mb)
               (= mr (term-meta r)) (is-float mr) (= ms (term-meta s)) (is-low-stage ms))
              ((let aa (Unary $Abs a))
               (let ab (Unary $Abs b))
               (let ca (Binary $LessEqual aa r))
               (let cb (Binary $LessEqual ab r))
               (let inner (Choose cb rest $no))
               (let res (Choose ca inner $no))
               (Candidate n res 0)) :ruleset explore)

        // Box-to-disk outer spatial bound on reductions (`Sum`, `Min`, `Max`, `First`, `Last`):
        // `abs(x - cx) <= rx && abs(y - cy) <= ry && rest` implies
        // `(x - cx)^2 + (y - cy)^2 <= rx^2 + ry^2`, unlocking `I::Disk` tile culling.
        (rule ((= n (Fold op s j body f d)) (is-disk-reducer op)
               (= f (Choose (Binary $LessEqual (Unary $Abs dx) rx)
                            (Choose (Binary $LessEqual (Unary $Abs dy) ry) rest $no)
                            $no))
               (= dx (Binary $Subtract x cx)) (= dy (Binary $Subtract y cy))
               (= mx (term-meta x)) (is-stage4 mx) (= my (term-meta y)) (is-stage4 my)
               (= mcx (term-meta cx)) (is-low-stage mcx) (= mcy (term-meta cy)) (is-low-stage mcy)
               (= mrx (term-meta rx)) (is-low-stage mrx) (is-finite-meta mrx) (is-nonnegative-meta mrx)
               (= mry (term-meta ry)) (is-low-stage mry) (is-finite-meta mry) (is-nonnegative-meta mry))
              ((let dx2 (Binary $Multiply dx dx))
               (let dy2 (Binary $Multiply dy dy))
               (let d2 (Binary $Add dx2 dy2))
               (let rx2 (Binary $Multiply rx rx))
               (let ry2 (Binary $Multiply ry ry))
               (let r2 (Binary $Add rx2 ry2))
               (let disk (Binary $LessEqual d2 r2))
               (let outer (Choose disk f $no))
               (let r (Fold op s j body outer d))
               (CheckDiskBound n r2 r)) :ruleset explore)
        (rule ((= n (Fold op s j body (Choose g f $no) d)) (is-disk-reducer op)
               (= mg (term-meta g)) (is-low-stage mg)
               (= f (Choose (Binary $LessEqual (Unary $Abs dx) rx)
                            (Choose (Binary $LessEqual (Unary $Abs dy) ry) rest $no)
                            $no))
               (= dx (Binary $Subtract x cx)) (= dy (Binary $Subtract y cy))
               (= mx (term-meta x)) (is-stage4 mx) (= my (term-meta y)) (is-stage4 my)
               (= mcx (term-meta cx)) (is-low-stage mcx) (= mcy (term-meta cy)) (is-low-stage mcy)
               (= mrx (term-meta rx)) (is-low-stage mrx) (is-finite-meta mrx) (is-nonnegative-meta mrx)
               (= mry (term-meta ry)) (is-low-stage mry) (is-finite-meta mry) (is-nonnegative-meta mry))
              ((let dx2 (Binary $Multiply dx dx))
               (let dy2 (Binary $Multiply dy dy))
               (let d2 (Binary $Add dx2 dy2))
               (let rx2 (Binary $Multiply rx rx))
               (let ry2 (Binary $Multiply ry ry))
               (let r2 (Binary $Add rx2 ry2))
               (let disk (Binary $LessEqual d2 r2))
               (let inner (Choose disk f $no))
               (let outer (Choose g inner $no))
               (let r (Fold op s j body outer d))
               (CheckDiskBound n r2 r)) :ruleset explore)

        // Factor loop-invariant multipliers and divisors out of Sum folds.
        (rule ((= n (Binary $Multiply a (Binary $Divide b c))) (!= b $one)
               (= ma (term-meta a)) (is-color ma)
               (= mb (term-meta b)) (is-float mb)
               (= mc (term-meta c)) (is-float mc))
              ((let prod (Binary $Multiply a b))
               (let r (Binary $Divide prod c))
               (Candidate n r 3)) :ruleset explore)
        (rule ((= n (Fold $Sum s j (Binary $Divide b d) f seed))
               (NonEmptyFold n)
               (= mb (term-meta b)) (is-real mb)
               (= md (term-meta d)) (is-float md) (slot-not-free-in d s))
              ((let inner (Fold $Sum s j b f seed))
               (let r (Binary $Divide inner d))
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Fold $Sum s j body f $zero)) (FiniteFactor body a b)
               (= ma (term-meta a)) (is-float ma) (is-finite-meta ma) (slot-not-free-in a s)
               (= mb (term-meta b)) (is-float mb))
              ((let inner (Fold $Sum s j b f $zero))
               (CheckScale n a inner)) :ruleset explore)
        (rule ((= n (Fold $Sum s j body f $black)) (FiniteFactor body a b)
               (= ma (term-meta a)) (is-color ma) (is-finite-meta ma) (slot-not-free-in a s)
               (= mb (term-meta b)) (is-float mb))
              ((let inner (Fold $Sum s j b f $zero))
               (CheckScale n a inner)) :ruleset explore)
        (rule ((= n (Fold $Sum s j body f $black)) (FiniteFactor body a b)
               (= ma (term-meta a)) (is-float ma) (is-finite-meta ma) (slot-not-free-in a s)
               (= mb (term-meta b)) (is-color mb))
              ((let inner (Fold $Sum s j b f $black))
               (CheckScale n a inner)) :ruleset explore)

        // --- Whole-show incremental exposure pooling & top-K demand ---
        (relation ClipExposure (Term i64 i64))
        (aggregate BodyExposure ((b Term)) i64 :from (ClipExposure b _clip w) :sum w)
        (aggregate HotBody () (b Term) :from (BodyExposure b total) :top-k 8 :by total :min-score 1)

        // Whole-show parameter-pattern exposure pooling across unified bodies.
        (relation PatternUse (Term i64 i64 i64 i64))
        (aggregate PatternExposure ((b Term) (pat i64) (width i64)) i64
            :from (PatternUse b pat width _clip ticks) :sum ticks)
        (aggregate HotPattern ((b Term)) ((pat i64) (width i64))
            :from (PatternExposure b pat width exposure)
            :top-k 8 :by (exposure width) :min-score 1)

        // --- In-e-graph stage-1 conditional specialization (`:best`-gated) ---
        // Discovers stage-1 float controllers along color-typed stage-4 paths from
        // each `BodyRoot` using `:best` premises so it can fire at any point in
        // saturation without multi-enode fanout.
        (ruleset spec_cands)
        (ruleset spec_subst)
        (ruleset loops)
        (ruleset black_scans)
        (ruleset affine)
        (ruleset cull)

        (relation ActiveRoot (Term))
        (relation BodyRoot (Term))
        (relation ColorReach (Term Term))
        (relation GuardCand (Term Term Term))
        (relation SpecResult (Term Term Term Term))

        // Walk only the stage-4 color `:best` spine from each `BodyRoot` to
        // discover stage-1 float guard candidates.
        (rule ((BodyRoot r)) ((ColorReach r r)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Binary :best op a b)) (is-color-propagate-bin op)
               (= ma (term-meta a)) (is-color ma) (is-stage4 ma))
              ((ColorReach r a)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Binary :best op a b)) (is-color-propagate-bin op)
               (= mb (term-meta b)) (is-color mb) (is-stage4 mb))
              ((ColorReach r b)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Ternary :best $Mix a b _))
               (= ma (term-meta a)) (is-color ma) (is-stage4 ma))
              ((ColorReach r a)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Ternary :best $Mix a b _))
               (= mb (term-meta b)) (is-color mb) (is-stage4 mb))
              ((ColorReach r b)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Choose :best _ a b))
               (= ma (term-meta a)) (is-color ma) (is-stage4 ma))
              ((ColorReach r a)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Choose :best _ a b))
               (= mb (term-meta b)) (is-color mb) (is-stage4 mb))
              ((ColorReach r b)) :ruleset spec_cands)

        (rule ((ColorReach r t) (= t (Ternary :best $Mix a b w))
               (= mw (term-meta w)) (is-stage1-guard-var w mw))
              ((GuardCand r w $zero) (GuardCand r w $one)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Binary :best $Multiply a b))
               (= ma (term-meta a)) (is-stage4 ma)
               (= mb (term-meta b)) (is-stage1-guard-var b mb))
              ((GuardCand r b $zero) (GuardCand r b $one)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Binary :best $Multiply a b))
               (= mb (term-meta b)) (is-stage4 mb)
               (= ma (term-meta a)) (is-stage1-guard-var a ma))
              ((GuardCand r a $zero) (GuardCand r a $one)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Ternary :best $Hsv h _ _))
               (= h (Binary :best op a b)) (is-add-sub op)
               (= mb (term-meta b)) (is-stage1-guard-var b mb))
              ((GuardCand r b $zero)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Ternary :best $Hsv h _ _))
               (= h (Binary :best op a b)) (is-add-sub op)
               (= ma (term-meta a)) (is-stage1-guard-var a ma))
              ((GuardCand r a $zero)) :ruleset spec_cands)
        (rule ((ColorReach r t) (= t (Ternary :best $Hsv _ _ v))
               (= mv (term-meta v)) (is-stage1-guard-var v mv))
              ((GuardCand r v $zero)) :ruleset spec_cands)

        // Unwrap linear stage-1 wrappers (`amount = scream * k`, `1 + 0.38 * scream`).
        (rule ((GuardCand r g $zero) (= g (Binary :best $Multiply a b))
               (= ma (term-meta a)) (is-stage1-guard-var a ma)
               (= mb (term-meta b)) (is-low-stage mb))
              ((GuardCand r a $zero)) :ruleset spec_cands)
        (rule ((GuardCand r g $zero) (= g (Binary :best $Multiply a b))
               (= mb (term-meta b)) (is-stage1-guard-var b mb)
               (= ma (term-meta a)) (is-low-stage ma))
              ((GuardCand r b $zero)) :ruleset spec_cands)
        (rule ((GuardCand r g $zero) (= g (Binary :best op a b)) (is-add-sub op)
               (= ma (term-meta a)) (is-stage1-guard-var a ma)
               (= mb (term-meta b)) (is-stage0-meta mb))
              ((GuardCand r a $zero)) :ruleset spec_cands)
        (rule ((GuardCand r g $zero) (= g (Binary :best op a b)) (is-add-sub op)
               (= mb (term-meta b)) (is-stage1-guard-var b mb)
               (= ma (term-meta a)) (is-stage0-meta ma))
              ((GuardCand r b $zero)) :ruleset spec_cands)

        // Materialize specialized fast paths directly inside `oatlog` via
        // `(subst-best-term r g val)`.
        (rule ((GuardCand r g val))
              ((let fast (subst-best-term r g val))
               (SpecResult g val r fast))
              :ruleset spec_subst)

        // First-class custom Rust rulesets for whole-graph passes that operate
        // directly on `Theory` (`loops`, `black_scans`, `affine`, `cull`).
        (custom-rule "crate::loops::run_loops_rule" :ruleset loops)
        (custom-rule "crate::loops::run_black_scans_rule" :ruleset black_scans :triggers (ScanSig))
        (custom-rule "crate::affine::run_affine_rule" :ruleset affine)
        (custom-rule "crate::cull::run_cull_rule" :ruleset cull)

        (schedule release_spec
            (clear BodyRoot ColorReach GuardCand SpecResult))

        (schedule release_explore
            (clear ActiveRoot under Estimate Compute count-of contributions
                   Extremum Zero Factor Exponential FiniteFactor
                   Candidate CheckAffine CheckZero CheckScale CheckProduct StageShift
                   CheckExpSplit CheckSqCmp CheckDiskBound NonEmptyFold
                   Raise RaiseNeg RequiredPower raised Threshold At AtValue PixelSelect Product))
    )
);

/// Incremental head cost for `(best-enode Term :analysis term-meta :cost "term_best_cost")`.
#[inline]
fn term_best_cost(
    _val: Applied<Term>,
    node: TermEnode,
    meta: Option<TermMeta>,
    _ctx: &SearchInterner,
) -> u64 {
    let stage = meta.map_or(0, |m| m.min_stage);
    let w = crate::stage_weight(stage.min(4)) as u64;
    match node {
        TermEnode::GuardedFold(..) | TermEnode::PackedFold(..) => u64::MAX,
        TermEnode::Absent() | TermEnode::Index(..) | TermEnode::Tap(..) | TermEnode::TapSig(..) => {
            1
        }
        TermEnode::Fold(..) => 4096u64.saturating_add(w),
        TermEnode::Unary(op, _) | TermEnode::Binary(op, _, _) | TermEnode::Ternary(op, _, _, _) => {
            w.saturating_mul(crate::op_weight(op) as u64).max(1)
        }
        _ => w.max(1),
    }
}

/// A canonical-shape enode paired with its stored output `val_map`, which maps
/// the e-class's public slots (`0..k-1`) into `node`'s canonical shape slots.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ShapeEnode {
    pub val_map: SlotMapId,
    pub node: TermEnode,
}

/// Build a slotted `TermList` from a slice of `Applied<Term>`.
pub fn make_term_list(theory: &mut Theory, items: &[Applied<Term>]) -> Applied<TermList> {
    let mut acc = theory.make_term_nil();
    for &item in items.iter().rev() {
        acc = theory.make_term_cons(item, acc);
    }
    acc
}

/// Collect canonical `(val_map, TermListEnode)` entries indexed by `TermList.0`.
pub fn collect_term_list_shapes(theory: &Theory) -> Vec<Option<(SlotMapId, TermListEnode)>> {
    let mut shapes = vec![None; theory.uf.term_list_.len()];
    theory.for_each_term_list_enode(|val, node| {
        let idx = val.id.0 as usize;
        if let Some(slot) = shapes.get_mut(idx)
            && slot.is_none()
        {
            *slot = Some((val.map, node));
        }
    });
    shapes
}

/// Build a sorted slot mapping from `node`'s canonical shape slots to an outer
/// slot namespace, given `val_map` (e-class public slots -> node slots) and
/// `outer_map` (e-class public slots -> outer slots).
fn build_shape_to_outer_pairs(
    slots: &SlotMapArena,
    val_map: SlotMapId,
    outer_map: SlotMapId,
    extra: Option<(Slot, Slot)>,
) -> Vec<(Slot, Slot)> {
    let ve = slots.get(val_map);
    let mut pairs = Vec::with_capacity(ve.len() + usize::from(extra.is_some()));
    for &(pub_s, node_s) in ve {
        if let Some(out_s) = slots.apply(outer_map, pub_s) {
            pairs.push((node_s, out_s));
        }
    }
    if let Some((k, v)) = extra {
        pairs.push((k, v));
    }
    pairs.sort_unstable_by_key(|&(k, _)| k);
    pairs
}

/// Expand a slotted `TermList` into its elements in `list`'s outer slot namespace
/// (mutating `slots` only when `list` has open slots).
pub fn expand_term_list(
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    slots: &mut SlotMapArena,
    mut list: Applied<TermList>,
) -> Vec<Applied<Term>> {
    let mut out = Vec::new();
    while let Some((val_map, node)) = list_shapes.get(list.id.0 as usize).copied().flatten() {
        match node {
            TermListEnode::TermNil() => break,
            TermListEnode::TermCons(head, tail) => {
                if list.map == SlotMapId::EMPTY && val_map == SlotMapId::EMPTY {
                    out.push(head);
                    list = tail;
                } else {
                    let pairs = build_shape_to_outer_pairs(slots, val_map, list.map, None);
                    let map = slots.intern_sorted(&pairs);
                    out.push(Applied::new(head.id, slots.compose(head.map, map)));
                    list = Applied::new(tail.id, slots.compose(tail.map, map));
                }
            }
        }
    }
    out
}

/// Iterate every `Applied<Term>` child of a `TermList` in read-only mode
/// (e-class IDs + raw `TermList` node children without mutating `SlotMapArena`).
pub fn for_each_term_list_elem(
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    mut list: Applied<TermList>,
    mut f: impl FnMut(Applied<Term>),
) {
    while let Some((_, node)) = list_shapes.get(list.id.0 as usize).copied().flatten() {
        match node {
            TermListEnode::TermNil() => break,
            TermListEnode::TermCons(head, tail) => {
                f(head);
                list = tail;
            }
        }
    }
}

/// Expand a `TermList` in read-only mode using a caller-owned slot environment
/// `&[(Slot, Slot)]` (mapping `list`'s public slots to outer slots).
pub fn expand_term_list_readonly(
    slots: &SlotMapArena,
    list_shapes: &[Option<(SlotMapId, TermListEnode)>],
    mut list: Applied<TermList>,
    parent_env: &[(Slot, Slot)],
) -> Vec<(Term, Vec<(Slot, Slot)>)> {
    let mut out = Vec::new();
    let mut cur_env = compose_env(slots, list.map, parent_env);
    while let Some((val_map, node)) = list_shapes.get(list.id.0 as usize).copied().flatten() {
        match node {
            TermListEnode::TermNil() => break,
            TermListEnode::TermCons(head, tail) => {
                let node_env = compose_shape_env(slots, val_map, &cur_env);
                out.push((head.id, compose_env(slots, head.map, &node_env)));
                cur_env = compose_env(slots, tail.map, &node_env);
                list = tail;
            }
        }
    }
    out
}

/// Look up `s` in a sorted `&[(Slot, Slot)]` environment.
#[inline]
pub fn lookup_env(env: &[(Slot, Slot)], s: Slot) -> Option<Slot> {
    if env.len() <= 8 {
        env.iter().find(|&&(k, _)| k == s).map(|&(_, v)| v)
    } else {
        env.binary_search_by_key(&s, |&(k, _)| k)
            .ok()
            .map(|i| env[i].1)
    }
}

/// Compose `child_map` (sorted pairs from `slots`) with `parent_env` (sorted).
pub fn compose_env(
    slots: &SlotMapArena,
    child_map: SlotMapId,
    parent_env: &[(Slot, Slot)],
) -> Vec<(Slot, Slot)> {
    if child_map == SlotMapId::EMPTY || parent_env.is_empty() {
        return Vec::new();
    }
    let entries = slots.get(child_map);
    let mut out = Vec::with_capacity(entries.len());
    for &(k, mid) in entries {
        if let Some(v) = lookup_env(parent_env, mid) {
            out.push((k, v));
        }
    }
    out
}

/// Build the sorted mapping from `node`'s canonical shape slots to outer slots,
/// given `val_map` (e-class public slots -> node slots) and `cur_env` (e-class
/// public slots -> outer slots).
pub fn compose_shape_env(
    slots: &SlotMapArena,
    val_map: SlotMapId,
    cur_env: &[(Slot, Slot)],
) -> Vec<(Slot, Slot)> {
    if val_map == SlotMapId::EMPTY || cur_env.is_empty() {
        return Vec::new();
    }
    let ve = slots.get(val_map);
    let mut out = Vec::with_capacity(ve.len());
    for &(pub_s, node_s) in ve {
        if let Some(out_s) = lookup_env(cur_env, pub_s) {
            out.push((node_s, out_s));
        }
    }
    out.sort_unstable_by_key(|&(k, _)| k);
    out
}

/// True if `node` references any non-bound free slot that is NOT present in the
/// image of `val_map` (which can happen after redundant-slot shrinkage unions an
/// open enode into a narrower e-class). Such enodes are invalid for extraction.
pub fn enode_has_dangling_slot(slots: &SlotMapArena, val_map: SlotMapId, node: TermEnode) -> bool {
    let allowed = slots.get(val_map);
    let ok_slot = |s: Slot, bound: Option<Slot>| -> bool {
        bound == Some(s) || allowed.iter().any(|&(_, v)| v == s)
    };
    let ok_map = |m: SlotMapId, bound: Option<Slot>| -> bool {
        if m == SlotMapId::EMPTY {
            return true;
        }
        slots.get(m).iter().all(|&(_, v)| ok_slot(v, bound))
    };
    match node {
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => false,
        TermEnode::Unary(_, a) | TermEnode::Read(_, _, _, a) | TermEnode::ReadSig(_, _, a) => {
            !ok_map(a.map, None)
        }
        TermEnode::Binary(_, a, b)
        | TermEnode::Scan(_, _, _, a, b)
        | TermEnode::ScanSig(_, _, a, b) => !ok_map(a.map, None) || !ok_map(b.map, None),
        TermEnode::Ternary(_, a, b, c) | TermEnode::Choose(a, b, c) => {
            !ok_map(a.map, None) || !ok_map(b.map, None) || !ok_map(c.map, None)
        }
        TermEnode::Quaternary(_, a, b, c, d)
        | TermEnode::Tap(_, _, _, a, b, c, d)
        | TermEnode::TapSig(_, _, a, b, c, d) => {
            !ok_map(a.map, None)
                || !ok_map(b.map, None)
                || !ok_map(c.map, None)
                || !ok_map(d.map, None)
        }
        TermEnode::Switch(x, xs) | TermEnode::Pick(x, xs) => {
            !ok_map(x.map, None) || !ok_map(xs.map, None)
        }
        TermEnode::Items(xs) => !ok_map(xs.map, None),
        TermEnode::Index(s, lo, hi, _, _) => {
            !ok_slot(s, None) || !ok_map(lo.map, None) || !ok_map(hi.map, None)
        }
        TermEnode::Fold(_, s, j, b, f, d)
        | TermEnode::GuardedFold(_, s, j, b, f, d, _)
        | TermEnode::PackedFold(_, s, j, b, f, d, _) => {
            !ok_map(j.map, Some(s))
                || !ok_map(b.map, Some(s))
                || !ok_map(f.map, Some(s))
                || !ok_map(d.map, Some(s))
        }
    }
}

/// Lift a canonical `ShapeEnode` into an outer slot namespace given `outer_map`
/// (mapping the e-class's public slots to outer slots). Allocates a fresh slot
/// for any `Fold`/`GuardedFold`/`PackedFold` binder.
pub fn lift_shape_enode(
    slots: &mut SlotMapArena,
    outer_map: SlotMapId,
    shape: ShapeEnode,
) -> TermEnode {
    let ShapeEnode { val_map, node } = shape;
    let is_fold = matches!(
        node,
        TermEnode::Fold(..) | TermEnode::GuardedFold(..) | TermEnode::PackedFold(..)
    );
    if !is_fold && outer_map == SlotMapId::EMPTY && val_map == SlotMapId::EMPTY {
        return node;
    }
    if !is_fold && outer_map == val_map && slots.is_identity(val_map) {
        return node;
    }

    let lift_t = |slots: &mut SlotMapArena, map: SlotMapId, t: Applied<Term>| -> Applied<Term> {
        if t.map == SlotMapId::EMPTY {
            t
        } else {
            Applied::new(t.id, slots.compose(t.map, map))
        }
    };
    let lift_tl =
        |slots: &mut SlotMapArena, map: SlotMapId, l: Applied<TermList>| -> Applied<TermList> {
            if l.map == SlotMapId::EMPTY {
                l
            } else {
                Applied::new(l.id, slots.compose(l.map, map))
            }
        };

    match node {
        TermEnode::Fold(op, s, j, b, f, d) => {
            let fresh = slots.fresh_slot();
            let pairs = build_shape_to_outer_pairs(slots, val_map, outer_map, Some((s, fresh)));
            let map = slots.intern_sorted(&pairs);
            TermEnode::Fold(
                op,
                fresh,
                lift_t(slots, map, j),
                lift_t(slots, map, b),
                lift_t(slots, map, f),
                lift_t(slots, map, d),
            )
        }
        TermEnode::GuardedFold(op, s, j, b, f, d, rank) => {
            let fresh = slots.fresh_slot();
            let pairs = build_shape_to_outer_pairs(slots, val_map, outer_map, Some((s, fresh)));
            let map = slots.intern_sorted(&pairs);
            TermEnode::GuardedFold(
                op,
                fresh,
                lift_t(slots, map, j),
                lift_t(slots, map, b),
                lift_t(slots, map, f),
                lift_t(slots, map, d),
                rank,
            )
        }
        TermEnode::PackedFold(op, s, j, b, f, d, neg) => {
            let fresh = slots.fresh_slot();
            let pairs = build_shape_to_outer_pairs(slots, val_map, outer_map, Some((s, fresh)));
            let map = slots.intern_sorted(&pairs);
            TermEnode::PackedFold(
                op,
                fresh,
                lift_t(slots, map, j),
                lift_t(slots, map, b),
                lift_t(slots, map, f),
                lift_t(slots, map, d),
                neg,
            )
        }
        other => {
            let pairs = build_shape_to_outer_pairs(slots, val_map, outer_map, None);
            let map = slots.intern_sorted(&pairs);
            match other {
                TermEnode::Absent()
                | TermEnode::Const(_)
                | TermEnode::Param(..)
                | TermEnode::Integral(..)
                | TermEnode::Context(_)
                | TermEnode::Neighbor(_) => other,
                TermEnode::Unary(op, a) => TermEnode::Unary(op, lift_t(slots, map, a)),
                TermEnode::Binary(op, a, b) => {
                    TermEnode::Binary(op, lift_t(slots, map, a), lift_t(slots, map, b))
                }
                TermEnode::Ternary(op, a, b, c) => TermEnode::Ternary(
                    op,
                    lift_t(slots, map, a),
                    lift_t(slots, map, b),
                    lift_t(slots, map, c),
                ),
                TermEnode::Quaternary(op, a, b, c, d) => TermEnode::Quaternary(
                    op,
                    lift_t(slots, map, a),
                    lift_t(slots, map, b),
                    lift_t(slots, map, c),
                    lift_t(slots, map, d),
                ),
                TermEnode::Choose(c, a, b) => TermEnode::Choose(
                    lift_t(slots, map, c),
                    lift_t(slots, map, a),
                    lift_t(slots, map, b),
                ),
                TermEnode::Switch(x, xs) => {
                    TermEnode::Switch(lift_t(slots, map, x), lift_tl(slots, map, xs))
                }
                TermEnode::Items(xs) => TermEnode::Items(lift_tl(slots, map, xs)),
                TermEnode::Pick(x, xs) => {
                    TermEnode::Pick(lift_t(slots, map, x), lift_tl(slots, map, xs))
                }
                TermEnode::Index(s, lo, hi, shared, limit) => TermEnode::Index(
                    slots.apply(map, s).unwrap_or(s),
                    lift_t(slots, map, lo),
                    lift_t(slots, map, hi),
                    shared,
                    limit,
                ),
                TermEnode::Read(e, p, m, idx) => TermEnode::Read(e, p, m, lift_t(slots, map, idx)),
                TermEnode::Scan(e, p, d, a, b) => {
                    TermEnode::Scan(e, p, d, lift_t(slots, map, a), lift_t(slots, map, b))
                }
                TermEnode::Tap(e, p, m, idx, w, sh, val) => TermEnode::Tap(
                    e,
                    p,
                    m,
                    lift_t(slots, map, idx),
                    lift_t(slots, map, w),
                    lift_t(slots, map, sh),
                    lift_t(slots, map, val),
                ),
                TermEnode::ReadSig(s, m, idx) => TermEnode::ReadSig(s, m, lift_t(slots, map, idx)),
                TermEnode::ScanSig(s, d, a, b) => {
                    TermEnode::ScanSig(s, d, lift_t(slots, map, a), lift_t(slots, map, b))
                }
                TermEnode::TapSig(s, m, idx, w, sh, val) => TermEnode::TapSig(
                    s,
                    m,
                    lift_t(slots, map, idx),
                    lift_t(slots, map, w),
                    lift_t(slots, map, sh),
                    lift_t(slots, map, val),
                ),
                TermEnode::Fold(..) | TermEnode::GuardedFold(..) | TermEnode::PackedFold(..) => {
                    unreachable!()
                }
            }
        }
    }
}

/// True if two child applications `a` (inside a parent with `parent_val_map_1`
/// applied via `parent_outer_1`) and `b` (inside a parent with `parent_val_map_2`
/// applied via `parent_outer_2`) refer to the same canonical term with the same
/// lifted slot mapping.
pub fn same_lifted_term(
    slots: &SlotMapArena,
    parent_val_1: SlotMapId,
    parent_outer_1: SlotMapId,
    a: Applied<Term>,
    parent_val_2: SlotMapId,
    parent_outer_2: SlotMapId,
    b: Applied<Term>,
) -> bool {
    if a.id != b.id {
        return false;
    }
    if a.map == SlotMapId::EMPTY && b.map == SlotMapId::EMPTY {
        return true;
    }
    let e1 = slots.get(a.map);
    let e2 = slots.get(b.map);
    if e1.len() != e2.len() {
        return false;
    }
    let map_slot = |val_m: SlotMapId, out_m: SlotMapId, node_s: Slot| -> Option<Slot> {
        let pub_s = slots
            .get(val_m)
            .iter()
            .find(|&&(_, v)| v == node_s)
            .map(|&(k, _)| k)?;
        slots.apply(out_m, pub_s)
    };
    e1.iter().zip(e2.iter()).all(|(&(k1, n1), &(k2, n2))| {
        k1 == k2
            && map_slot(parent_val_1, parent_outer_1, n1)
                == map_slot(parent_val_2, parent_outer_2, n2)
    })
}
