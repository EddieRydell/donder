//! AOT-compiled `oatlog` equality-saturation engine for per-body search.
//!
//! Uses statically compiled join tries, `Copy` extern sorts (`Band`, `TyId`,
//! `DatumId`), named rulesets with semi-naive timestamp watermarks, and
//! native `:subsume`.
use crate::{Band, Name, code, stage};
use donder_language::{
    ir::{Binary, Constant, Context, Domain, Quaternary, Reducer, Ternary, Unary},
    scalar::{self, ScalarOutput},
    values::{Color, Type, Value as Lit},
};
use oatlog::runtime::{OrdF64, RelationElement};
use std::{cell::RefCell, collections::HashMap, iter::once};

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TyId(pub u32);

impl RelationElement for TyId {
    const MIN_ID: Self = Self(0);
    const MAX_ID: Self = Self(u32::MAX);
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DatumId(pub u32);

impl RelationElement for DatumId {
    const MIN_ID: Self = Self(0);
    const MAX_ID: Self = Self(u32::MAX);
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

struct SearchInterner {
    tys: Vec<Type>,
    ty_map: HashMap<Type, TyId>,
    datums: Vec<Constant>,
    datum_map: HashMap<Constant, DatumId>,
}

impl SearchInterner {
    fn new() -> Self {
        let mut this = Self {
            tys: Vec::with_capacity(16),
            ty_map: HashMap::with_capacity(16),
            datums: Vec::with_capacity(64),
            datum_map: HashMap::with_capacity(64),
        };
        this.seed_fixed();
        this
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
            let id = self.intern_ty(ty);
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
            let id = self.intern_datum(c);
            debug_assert_eq!(id, expected);
        }
    }

    fn reset(&mut self) {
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
    }

    fn intern_ty(&mut self, ty: Type) -> TyId {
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

    fn intern_datum(&mut self, c: Constant) -> DatumId {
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
}

thread_local! {
    static INTERNER: RefCell<SearchInterner> = RefCell::new(SearchInterner::new());
}

pub struct InternerScope;

impl InternerScope {
    pub fn enter() -> Self {
        INTERNER.with(|cell| cell.borrow_mut().reset());
        Self
    }
}

impl Drop for InternerScope {
    fn drop(&mut self) {
        INTERNER.with(|cell| cell.borrow_mut().reset());
    }
}

pub fn intern_ty(ty: &Type) -> TyId {
    match ty {
        Type::Int => TY_INT,
        Type::Float => TY_FLOAT,
        Type::Bool => TY_BOOL,
        Type::Color => TY_COLOR,
        Type::Void => TY_VOID,
        _ => INTERNER.with(|cell| cell.borrow_mut().intern_ty(ty.clone())),
    }
}

pub fn intern_datum(c: &Constant) -> DatumId {
    INTERNER.with(|cell| cell.borrow_mut().intern_datum(c.clone()))
}

pub fn datum_value(id: DatumId) -> Constant {
    INTERNER.with(|cell| cell.borrow().get_datum(id).clone())
}

fn unary_output(op: Unary) -> ScalarOutput {
    op.output()
}
fn binary_output(op: Binary) -> ScalarOutput {
    op.output()
}
fn ternary_output(op: Ternary) -> ScalarOutput {
    op.output()
}
fn quaternary_output(op: Quaternary) -> ScalarOutput {
    op.output()
}

fn resolve_output_ty(out: ScalarOutput, first_arg: TyId) -> TyId {
    match out {
        ScalarOutput::First => first_arg,
        ScalarOutput::Element => INTERNER.with(|cell| {
            let elem = cell.borrow().get_ty(first_arg).element_type();
            cell.borrow_mut().intern_ty(elem)
        }),
        ScalarOutput::Fixed(ty) => intern_ty(&ty),
    }
}

oatlog::compile_egraph_strict!(
    (
        (extern-sort Band "crate::Band")
        (extern-sort TyId "TyId")
        (extern-sort DatumId "DatumId")

        (datatype Env
            (BodyEnv i64)
        )

        (datatype Term
            (Absent)
            (Const DatumId)
            (Param Env i64)
            (Integral Env i64)
            (Context i64)
            (Unary i64 Term)
            (Binary i64 Term Term)
            (Ternary i64 Term Term Term)
            (Quaternary i64 Term Term Term Term)
            (Choose Term Term Term)
            (Opaque i64)
            (Index i64 i64 Term Term bool i64)
            (Fold i64 Term Term Term Term)
            (Read Env i64 i64 Term)
            (Neighbor Env)
            (Scan Env i64 i64 Term Term)
            (Tap Env i64 i64 Term Term Term Term)
        )
    )
    {
        // --- Fixed type and datum constants ---
        #[prim_func(name = "int-ty")]
        fn prim_int_ty() -> impl Iterator<Item = (TyId,)> { once((TY_INT,)) }
        #[prim_func(name = "float-ty")]
        fn prim_float_ty() -> impl Iterator<Item = (TyId,)> { once((TY_FLOAT,)) }
        #[prim_func(name = "bool-ty")]
        fn prim_bool_ty() -> impl Iterator<Item = (TyId,)> { once((TY_BOOL,)) }
        #[prim_func(name = "color-ty")]
        fn prim_color_ty() -> impl Iterator<Item = (TyId,)> { once((TY_COLOR,)) }
        #[prim_func(name = "void-ty")]
        fn prim_void_ty() -> impl Iterator<Item = (TyId,)> { once((TY_VOID,)) }

        #[prim_func(name = "datum-iz")]
        fn prim_datum_iz() -> impl Iterator<Item = (DatumId,)> { once((DATUM_IZ,)) }
        #[prim_func(name = "datum-io")]
        fn prim_datum_io() -> impl Iterator<Item = (DatumId,)> { once((DATUM_IO,)) }
        #[prim_func(name = "datum-zero")]
        fn prim_datum_zero() -> impl Iterator<Item = (DatumId,)> { once((DATUM_ZERO,)) }
        #[prim_func(name = "datum-one")]
        fn prim_datum_one() -> impl Iterator<Item = (DatumId,)> { once((DATUM_ONE,)) }
        #[prim_func(name = "datum-black")]
        fn prim_datum_black() -> impl Iterator<Item = (DatumId,)> { once((DATUM_BLACK,)) }
        #[prim_func(name = "datum-missing")]
        fn prim_datum_missing() -> impl Iterator<Item = (DatumId,)> { once((DATUM_MISSING,)) }
        #[prim_func(name = "datum-yes")]
        fn prim_datum_yes() -> impl Iterator<Item = (DatumId,)> { once((DATUM_YES,)) }
        #[prim_func(name = "datum-no")]
        fn prim_datum_no() -> impl Iterator<Item = (DatumId,)> { once((DATUM_NO,)) }
        #[prim_func(name = "datum-neg-one")]
        fn prim_datum_neg_one() -> impl Iterator<Item = (DatumId,)> { once((DATUM_NEG_ONE,)) }

        // --- Opcode constants used in structural rewrites ---
        #[prim_func(name = "op-red")]
        fn prim_op_red() -> impl Iterator<Item = (i64,)> { once((code(Name::Red),)) }
        #[prim_func(name = "op-green")]
        fn prim_op_green() -> impl Iterator<Item = (i64,)> { once((code(Name::Green),)) }
        #[prim_func(name = "op-blue")]
        fn prim_op_blue() -> impl Iterator<Item = (i64,)> { once((code(Name::Blue),)) }
        #[prim_func(name = "op-hue")]
        fn prim_op_hue() -> impl Iterator<Item = (i64,)> { once((code(Name::Hue),)) }
        #[prim_func(name = "op-saturation")]
        fn prim_op_saturation() -> impl Iterator<Item = (i64,)> { once((code(Name::Saturation),)) }
        #[prim_func(name = "op-intensity")]
        fn prim_op_intensity() -> impl Iterator<Item = (i64,)> { once((code(Name::Intensity),)) }
        #[prim_func(name = "op-not")]
        fn prim_op_not() -> impl Iterator<Item = (i64,)> { once((code(Name::Not),)) }
        #[prim_func(name = "op-negate")]
        fn prim_op_negate() -> impl Iterator<Item = (i64,)> { once((code(Name::Negate),)) }
        #[prim_func(name = "op-abs")]
        fn prim_op_abs() -> impl Iterator<Item = (i64,)> { once((code(Name::Abs),)) }
        #[prim_func(name = "op-sqrt")]
        fn prim_op_sqrt() -> impl Iterator<Item = (i64,)> { once((code(Name::Sqrt),)) }
        #[prim_func(name = "op-floor")]
        fn prim_op_floor() -> impl Iterator<Item = (i64,)> { once((code(Name::Floor),)) }
        #[prim_func(name = "op-exp")]
        fn prim_op_exp() -> impl Iterator<Item = (i64,)> { once((code(Name::Exp),)) }
        #[prim_func(name = "op-add")]
        fn prim_op_add() -> impl Iterator<Item = (i64,)> { once((code(Name::Add),)) }
        #[prim_func(name = "op-subtract")]
        fn prim_op_subtract() -> impl Iterator<Item = (i64,)> { once((code(Name::Subtract),)) }
        #[prim_func(name = "op-multiply")]
        fn prim_op_multiply() -> impl Iterator<Item = (i64,)> { once((code(Name::Multiply),)) }
        #[prim_func(name = "op-divide")]
        fn prim_op_divide() -> impl Iterator<Item = (i64,)> { once((code(Name::Divide),)) }
        #[prim_func(name = "op-min")]
        fn prim_op_min() -> impl Iterator<Item = (i64,)> { once((code(Name::Min),)) }
        #[prim_func(name = "op-max")]
        fn prim_op_max() -> impl Iterator<Item = (i64,)> { once((code(Name::Max),)) }
        #[prim_func(name = "op-power")]
        fn prim_op_power() -> impl Iterator<Item = (i64,)> { once((code(Name::Power),)) }
        #[prim_func(name = "op-less")]
        fn prim_op_less() -> impl Iterator<Item = (i64,)> { once((code(Name::Less),)) }
        #[prim_func(name = "op-less-equal")]
        fn prim_op_less_equal() -> impl Iterator<Item = (i64,)> { once((code(Name::LessEqual),)) }
        #[prim_func(name = "op-greater")]
        fn prim_op_greater() -> impl Iterator<Item = (i64,)> { once((code(Name::Greater),)) }
        #[prim_func(name = "op-greater-equal")]
        fn prim_op_greater_equal() -> impl Iterator<Item = (i64,)> { once((code(Name::GreaterEqual),)) }
        #[prim_func(name = "op-gradient-sample")]
        fn prim_op_gradient_sample() -> impl Iterator<Item = (i64,)> { once((code(Name::GradientSample),)) }
        #[prim_func(name = "op-rgb")]
        fn prim_op_rgb() -> impl Iterator<Item = (i64,)> { once((code(Name::Rgb),)) }
        #[prim_func(name = "op-hsv")]
        fn prim_op_hsv() -> impl Iterator<Item = (i64,)> { once((code(Name::Hsv),)) }
        #[prim_func(name = "op-mix")]
        fn prim_op_mix() -> impl Iterator<Item = (i64,)> { once((code(Name::Mix),)) }
        #[prim_func(name = "op-clamp")]
        fn prim_op_clamp() -> impl Iterator<Item = (i64,)> { once((code(Name::Clamp),)) }
        #[prim_func(name = "op-sum")]
        fn prim_op_sum() -> impl Iterator<Item = (i64,)> { once((code(Name::Sum),)) }
        #[prim_func(name = "op-table")]
        fn prim_op_table() -> impl Iterator<Item = (i64,)> { once((code(Name::Table),)) }
        #[prim_func(name = "op-running-sum")]
        fn prim_op_running_sum() -> impl Iterator<Item = (i64,)> { once((code(Name::RunningSum),)) }

        // --- Type, stage, and predicate helpers ---
        #[prim_func(name = "literal-type")]
        fn prim_literal_type(d: DatumId) -> impl Iterator<Item = (TyId,)> {
            let ty = INTERNER.with(|cell| {
                let ty = cell.borrow().get_datum(d).ty.clone();
                cell.borrow_mut().intern_ty(ty)
            });
            once((ty,))
        }

        #[prim_func(name = "float-value")]
        fn prim_float_value(d: DatumId) -> impl Iterator<Item = (OrdF64,)> {
            INTERNER
                .with(|cell| {
                    scalar::as_float(&cell.borrow().get_datum(d).value)
                        .filter(|x| !x.is_nan())
                        .map(|x| (OrdF64(f64::from(x)),))
                })
                .into_iter()
        }

        #[prim_func(name = "stage-of")]
        fn prim_stage_of(bits: i64) -> impl Iterator<Item = (i64,)> {
            once((i64::from(stage(Domain::from_bits(bits as u8))),))
        }

        #[prim_func(name = "context-ty")]
        fn prim_context_ty(op: i64) -> impl Iterator<Item = (TyId,)> {
            once((intern_ty(&Context::from(Name::at(op)).ty()),))
        }

        #[prim_func(name = "context-stage")]
        fn prim_context_stage(op: i64) -> impl Iterator<Item = (i64,)> {
            once((i64::from(stage(Context::from(Name::at(op)).domain())),))
        }

        #[prim_func(name = "unary-ty")]
        fn prim_unary_ty(op: i64, arg: TyId) -> impl Iterator<Item = (TyId,)> {
            once((resolve_output_ty(unary_output(Unary::from(Name::at(op))), arg),))
        }

        #[prim_func(name = "binary-ty")]
        fn prim_binary_ty(op: i64, arg: TyId) -> impl Iterator<Item = (TyId,)> {
            once((resolve_output_ty(binary_output(Binary::from(Name::at(op))), arg),))
        }

        #[prim_func(name = "ternary-ty")]
        fn prim_ternary_ty(op: i64, arg: TyId) -> impl Iterator<Item = (TyId,)> {
            once((resolve_output_ty(ternary_output(Ternary::from(Name::at(op))), arg),))
        }

        #[prim_func(name = "quaternary-ty")]
        fn prim_quaternary_ty(op: i64, arg: TyId) -> impl Iterator<Item = (TyId,)> {
            once((resolve_output_ty(quaternary_output(Quaternary::from(Name::at(op))), arg),))
        }

        #[prim_func(name = "unary-stage")]
        fn prim_unary_stage(op: i64, s: i64) -> impl Iterator<Item = (i64,)> {
            let out = match Unary::from(Name::at(op)) {
                Unary::GroupMin | Unary::GroupMax => 3,
                Unary::Live => s.max(1),
                _ => s,
            };
            once((out,))
        }

        #[prim_func(name = "fold-ty")]
        fn prim_fold_ty(op: i64, body: TyId) -> impl Iterator<Item = (TyId,)> {
            let out = match Reducer::from(Name::at(op)) {
                Reducer::Table | Reducer::RunningSum => INTERNER.with(|cell| {
                    let t = cell.borrow().get_ty(body).clone();
                    cell.borrow_mut().intern_ty(Type::array(t))
                }),
                _ => body,
            };
            once((out,))
        }

        #[prim_func(name = "is-pointwise-unary")]
        fn prim_is_pointwise_unary(op: i64) -> impl Iterator<Item = ()> {
            let ok = !matches!(
                Unary::from(Name::at(op)),
                Unary::GroupMin | Unary::GroupMax | Unary::Live
            );
            ok.then_some(()).into_iter()
        }

        #[prim_func(name = "is-order-cmp")]
        fn prim_is_order_cmp(op: i64) -> impl Iterator<Item = ()> {
            let ok = matches!(
                Name::at(op),
                Name::Less | Name::LessEqual | Name::Greater | Name::GreaterEqual
            );
            ok.then_some(()).into_iter()
        }

        #[prim_func(name = "is-lt-cmp")]
        fn prim_is_lt_cmp(op: i64) -> impl Iterator<Item = ()> {
            let ok = matches!(Name::at(op), Name::Less | Name::LessEqual);
            ok.then_some(()).into_iter()
        }

        #[prim_func(name = "is-gt-cmp")]
        fn prim_is_gt_cmp(op: i64) -> impl Iterator<Item = ()> {
            let ok = matches!(Name::at(op), Name::Greater | Name::GreaterEqual);
            ok.then_some(()).into_iter()
        }

        #[prim_func(name = "is-min-max")]
        fn prim_is_min_max(op: i64) -> impl Iterator<Item = ()> {
            let ok = matches!(Name::at(op), Name::Min | Name::Max);
            ok.then_some(()).into_iter()
        }

        #[prim_func(name = "is-edge-arith")]
        fn prim_is_edge_arith(op: i64) -> impl Iterator<Item = ()> {
            let ok = matches!(Name::at(op), Name::Add | Name::Subtract | Name::Multiply);
            ok.then_some(()).into_iter()
        }

        #[prim_func(name = "is-liftable")]
        fn prim_is_liftable(op: i64) -> impl Iterator<Item = ()> {
            let ok = matches!(
                Name::at(op),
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
            );
            ok.then_some(()).into_iter()
        }

        #[prim_func(name = "is-scalar-fold")]
        fn prim_is_scalar_fold(op: i64) -> impl Iterator<Item = ()> {
            let ok = !matches!(Name::at(op), Name::Table | Name::RunningSum);
            ok.then_some(()).into_iter()
        }

        // --- Constant folding ---
        #[prim_func(name = "eval-unary")]
        fn prim_eval_unary(op: i64, a: DatumId, t: TyId) -> impl Iterator<Item = (DatumId,)> {
            INTERNER
                .with(|cell| {
                    let res = {
                        let b = cell.borrow();
                        let val = &b.get_datum(a).value;
                        let ty = b.get_ty(t);
                        scalar::unary(Unary::from(Name::at(op)), val).map(|x| Constant {
                            ty: ty.clone(),
                            value: scalar::numeric(x),
                        })
                    };
                    res.map(|c| (cell.borrow_mut().intern_datum(c),))
                })
                .into_iter()
        }

        #[prim_func(name = "eval-binary")]
        fn prim_eval_binary(
            op: i64,
            a: DatumId,
            b_id: DatumId,
            t: TyId,
        ) -> impl Iterator<Item = (DatumId,)> {
            INTERNER
                .with(|cell| {
                    let res = {
                        let bor = cell.borrow();
                        let va = &bor.get_datum(a).value;
                        let vb = &bor.get_datum(b_id).value;
                        let ty = bor.get_ty(t);
                        scalar::binary(Binary::from(Name::at(op)), va, vb, ty).map(|x| Constant {
                            ty: ty.clone(),
                            value: scalar::numeric(x),
                        })
                    };
                    res.map(|c| (cell.borrow_mut().intern_datum(c),))
                })
                .into_iter()
        }

        #[prim_func(name = "eval-ternary")]
        fn prim_eval_ternary(
            op: i64,
            a: DatumId,
            b_id: DatumId,
            c_id: DatumId,
            t: TyId,
        ) -> impl Iterator<Item = (DatumId,)> {
            INTERNER
                .with(|cell| {
                    let res = {
                        let bor = cell.borrow();
                        let va = &bor.get_datum(a).value;
                        let vb = &bor.get_datum(b_id).value;
                        let vc = &bor.get_datum(c_id).value;
                        let ty = bor.get_ty(t);
                        scalar::ternary(Ternary::from(Name::at(op)), va, vb, vc).map(|x| Constant {
                            ty: ty.clone(),
                            value: scalar::numeric(x),
                        })
                    };
                    res.map(|c| (cell.borrow_mut().intern_datum(c),))
                })
                .into_iter()
        }

        // --- Exponent helpers ---
        #[prim_func(name = "int-exponent")]
        fn prim_int_exponent(e: OrdF64) -> impl Iterator<Item = (i64,)> {
            let k = e.0 as i64;
            ((2..=64).contains(&k) && e.0 == k as f64)
                .then_some((k,))
                .into_iter()
        }

        #[prim_func(name = "neg-int-exponent")]
        fn prim_neg_int_exponent(e: OrdF64) -> impl Iterator<Item = (i64,)> {
            let k = (-e.0) as i64;
            ((2..=8).contains(&k) && -e.0 == k as f64)
                .then_some((k,))
                .into_iter()
        }

        #[prim_func(name = "power-ratio")]
        fn prim_power_ratio(p: OrdF64, q: OrdF64) -> impl Iterator<Item = (i64,)> {
            let ratio = f64::from((p.0 / q.0) as f32);
            let k = ratio as i64;
            ((2..=64).contains(&k) && ratio == k as f64)
                .then_some((k,))
                .into_iter()
        }

        // --- Band interval transfer primitives ---
        #[prim_func(name = "meet-bounds")]
        fn prim_meet_bounds(a: Band, b: Band) -> impl Iterator<Item = (Band,)> {
            once((a.intersect(b),))
        }

        #[prim_func(name = "join-bounds")]
        fn prim_join_bounds(a: Band, b: Band) -> impl Iterator<Item = (Band,)> {
            once((a.union(b),))
        }

        #[prim_func(name = "unknown-band")]
        fn prim_unknown_band() -> impl Iterator<Item = (Band,)> {
            once((Band::ANY,))
        }

        #[prim_func(name = "value-bounds")]
        fn prim_value_bounds(d: DatumId) -> impl Iterator<Item = (Band,)> {
            let b = INTERNER.with(|cell| Band::datum(&cell.borrow().get_datum(d).value));
            once((b,))
        }

        #[prim_func(name = "context-bounds")]
        fn prim_context_bounds(op: i64) -> impl Iterator<Item = (Band,)> {
            let b = match Context::from(Name::at(op)) {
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
            };
            once((b,))
        }

        #[prim_func(name = "unary-range")]
        fn prim_unary_range(op: i64, x: Band, ty_t: TyId) -> impl Iterator<Item = (Band,)> {
            let b = match Unary::from(Name::at(op)) {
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
            };
            once((b,))
        }

        #[prim_func(name = "binary-range")]
        fn prim_binary_range(
            op: i64,
            x: Band,
            y: Band,
            ty_a: TyId,
            ty_t: TyId,
        ) -> impl Iterator<Item = (Band,)> {
            let b = match Binary::from(Name::at(op)) {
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
            };
            once((b,))
        }

        #[prim_func(name = "ternary-range")]
        fn prim_ternary_range(
            op: i64,
            x: Band,
            y: Band,
            z: Band,
        ) -> impl Iterator<Item = (Band,)> {
            let b = match Ternary::from(Name::at(op)) {
                Ternary::Rgb => Band::color(x, y, z),
                Ternary::Hsv => Band::hsv(x, y, z),
                Ternary::Mix => x.plus(y.minus(x).times(z)),
                Ternary::Clamp => x.max_band(y).min_band(z),
                _ => Band::ANY,
            };
            once((b,))
        }

        #[prim_func(name = "square-range")]
        fn prim_square_range(x: Band) -> impl Iterator<Item = (Band,)> {
            let a = x.abs();
            once((a.times(a),))
        }

        #[prim_func(name = "fract-range")]
        fn prim_fract_range(x: Band) -> impl Iterator<Item = (Band,)> {
            once((Band::scalar(0.0, 1.0, !x.is_finite()),))
        }

        #[prim_func(name = "present-only")]
        fn prim_present_only(x: Band) -> impl Iterator<Item = (Band,)> {
            once((x.present_only(),))
        }

        #[prim_func(name = "optional-band")]
        fn prim_optional_band(x: Band) -> impl Iterator<Item = (Band,)> {
            once((x.optional(),))
        }

        #[prim_func(name = "half-open")]
        fn prim_half_open(lo: Band, hi: Band) -> impl Iterator<Item = (Band,)> {
            once((Band::half_open(lo, hi),))
        }

        #[prim_func(name = "cardinality")]
        fn prim_cardinality(lo: Band, hi: Band) -> impl Iterator<Item = (Band,)> {
            once((Band::cardinality(lo, hi),))
        }

        #[prim_func(name = "zero-to")]
        fn prim_zero_to(n: Band) -> impl Iterator<Item = (Band,)> {
            once((n.zero_to(),))
        }

        #[prim_func(name = "sum-int-range")]
        fn prim_sum_int_range(x: Band, n: Band) -> impl Iterator<Item = (Band,)> {
            once((x.times(n).wrap(),))
        }

        #[prim_func(name = "table-range")]
        fn prim_table_range(x: Band, n: Band) -> impl Iterator<Item = (Band,)> {
            once((Band::list_range(n, x.union(Band::scalar(0.0, 0.0, false))),))
        }

        #[prim_func(name = "running-sum-unknown")]
        fn prim_running_sum_unknown(n: Band) -> impl Iterator<Item = (Band,)> {
            once((Band::list_range(n.plus(Band::scalar(1.0, 1.0, false)), Band::ANY),))
        }

        #[prim_func(name = "running-sum-int")]
        fn prim_running_sum_int(x: Band, n: Band) -> impl Iterator<Item = (Band,)> {
            let entries = x.times(n.zero_to()).wrap();
            once((Band::list_range(n.plus(Band::scalar(1.0, 1.0, false)), entries),))
        }

        #[prim_func(name = "is-finite")]
        fn prim_is_finite(x: Band) -> impl Iterator<Item = ()> {
            x.is_finite().then_some(()).into_iter()
        }

        #[prim_func(name = "is-nonnegative")]
        fn prim_is_nonnegative(x: Band) -> impl Iterator<Item = ()> {
            x.nonnegative().then_some(()).into_iter()
        }

        #[prim_func(name = "is-may-be-negative")]
        fn prim_is_may_be_negative(x: Band) -> impl Iterator<Item = ()> {
            (!x.nonnegative()).then_some(()).into_iter()
        }

        #[prim_func(name = "is-away-from-zero")]
        fn prim_is_away_from_zero(x: Band) -> impl Iterator<Item = ()> {
            x.away_from_zero().then_some(()).into_iter()
        }

        #[prim_func(name = "is-zero-range")]
        fn prim_is_zero_range(x: Band) -> impl Iterator<Item = ()> {
            x.zero_range().then_some(()).into_iter()
        }

        #[prim_func(name = "is-at-least-one")]
        fn prim_is_at_least_one(n: Band) -> impl Iterator<Item = ()> {
            Band::scalar(1.0, 1.0, false)
                .entirely_le(n)
                .then_some(())
                .into_iter()
        }

        #[prim_func(name = "is-entirely-le")]
        fn prim_is_entirely_le(a: Band, b: Band) -> impl Iterator<Item = ()> {
            a.entirely_le(b).then_some(()).into_iter()
        }

        #[prim_func(name = "is-disk-reducer")]
        fn prim_is_disk_reducer(op: i64) -> impl Iterator<Item = ()> {
            matches!(
                Name::at(op),
                Name::Sum | Name::Min | Name::Max | Name::First | Name::Last
            )
            .then_some(())
            .into_iter()
        }

        #[prim_func(name = "is-covers")]
        fn prim_is_covers(b: Band, lo: OrdF64, hi: OrdF64) -> impl Iterator<Item = ()> {
            b.covers(lo.0, hi.0).then_some(()).into_iter()
        }

        #[prim_func(name = "is-neg-one")]
        fn prim_is_neg_one(x: OrdF64) -> impl Iterator<Item = ()> {
            (x.0 == -1.0).then_some(()).into_iter()
        }

        #[prim_func(name = "is-zero-f64")]
        fn prim_is_zero_f64(x: OrdF64) -> impl Iterator<Item = ()> {
            (x.0 == 0.0).then_some(()).into_iter()
        }

        #[prim_func(name = "is-one-f64")]
        fn prim_is_one_f64(x: OrdF64) -> impl Iterator<Item = ()> {
            (x.0 == 1.0).then_some(()).into_iter()
        }

        #[prim_func(name = "is-half-f64")]
        fn prim_is_half_f64(x: OrdF64) -> impl Iterator<Item = ()> {
            (x.0 == 0.5).then_some(()).into_iter()
        }

        #[prim_func(name = "is-int-ty")]
        fn prim_is_int_ty(t: TyId) -> impl Iterator<Item = ()> {
            (t == TY_INT).then_some(()).into_iter()
        }

        #[prim_func(name = "is-not-int-ty")]
        fn prim_is_not_int_ty(t: TyId) -> impl Iterator<Item = ()> {
            (t != TY_INT).then_some(()).into_iter()
        }

        #[prim_func(name = "is-float-ty")]
        fn prim_is_float_ty(t: TyId) -> impl Iterator<Item = ()> {
            (t == TY_FLOAT).then_some(()).into_iter()
        }

        #[prim_func(name = "is-color-ty")]
        fn prim_is_color_ty(t: TyId) -> impl Iterator<Item = ()> {
            (t == TY_COLOR).then_some(()).into_iter()
        }

        #[prim_func(name = "is-bool-ty")]
        fn prim_is_bool_ty(t: TyId) -> impl Iterator<Item = ()> {
            (t == TY_BOOL).then_some(()).into_iter()
        }
    }
    (
        // Canonical constant terms.
        (let $none (Absent))
        (let $iz (Const (datum-iz)))
        (let $io (Const (datum-io)))
        (let $zero (Const (datum-zero)))
        (let $one (Const (datum-one)))
        (let $black (Const (datum-black)))
        (let $missing (Const (datum-missing)))
        (let $yes (Const (datum-yes)))
        (let $no (Const (datum-no)))
        (let $neg_one (Const (datum-neg-one)))

        // Cached opcode globals.
        (let $Red (op-red))
        (let $Green (op-green))
        (let $Blue (op-blue))
        (let $Hue (op-hue))
        (let $Saturation (op-saturation))
        (let $Intensity (op-intensity))
        (let $Not (op-not))
        (let $Negate (op-negate))
        (let $Abs (op-abs))
        (let $Sqrt (op-sqrt))
        (let $Floor (op-floor))
        (let $Exp (op-exp))
        (let $Add (op-add))
        (let $Subtract (op-subtract))
        (let $Multiply (op-multiply))
        (let $Divide (op-divide))
        (let $Min (op-min))
        (let $Max (op-max))
        (let $Power (op-power))
        (let $Less (op-less))
        (let $LessEqual (op-less-equal))
        (let $Greater (op-greater))
        (let $GreaterEqual (op-greater-equal))
        (let $GradientSample (op-gradient-sample))
        (let $Rgb (op-rgb))
        (let $Hsv (op-hsv))
        (let $Mix (op-mix))
        (let $Clamp (op-clamp))
        (let $Sum (op-sum))
        (let $Table (op-table))
        (let $RunningSum (op-running-sum))

        (relation New (Term))

        // Per-body formal parameter metadata.
        (function param-type (Env i64) TyId :no-merge)
        (function param-domain (Env i64) i64 :no-merge)
        (function param-bounds (Env i64) Band :no-merge)

        // E-class analyses directly on Term.
        (ruleset types)
        (function ty (Term) TyId :no-merge)
        (function min-stage (Term) i64 :merge (min old new))

        (rule ((New t) (= t (Absent))) ((set (ty t) (void-ty)) (set (min-stage t) 0)) :ruleset types)
        (rule ((New t) (= t (Const v))) ((set (ty t) (literal-type v)) (set (min-stage t) 0)) :ruleset types)
        (rule ((New t) (= t (Param e i)) (= a (param-type e i)) (= d (param-domain e i)))
              ((set (ty t) a) (set (min-stage t) (stage-of d))) :ruleset types)
        (rule ((New t) (= t (Integral e i))) ((set (ty t) (float-ty)) (set (min-stage t) 1)) :ruleset types)
        (rule ((New t) (= t (Context k))) ((set (ty t) (context-ty k)) (set (min-stage t) (context-stage k))) :ruleset types)
        (rule ((New t) (= t (Neighbor e))) ((set (ty t) (color-ty)) (set (min-stage t) 4)) :ruleset types)
        (rule ((New t) (= t (Read e i mode a))) ((set (ty t) (color-ty)) (set (min-stage t) 4)) :ruleset types)
        (rule ((New t) (= t (Scan e i dir a b))) ((set (ty t) (color-ty)) (set (min-stage t) 4)) :ruleset types)
        (rule ((New t) (= t (Tap e i mode j a b c))) ((set (ty t) (color-ty)) (set (min-stage t) 4)) :ruleset types)

        (rule ((New t) (= t (Unary k a)) (= x (ty a)) (= s (min-stage a)))
              ((set (ty t) (unary-ty k x)) (set (min-stage t) (unary-stage k s))) :ruleset types)
        (rule ((New t) (= t (Binary k a b)) (= x (ty a)) (= sa (min-stage a)) (= sb (min-stage b)))
              ((set (ty t) (binary-ty k x)) (set (min-stage t) (max sa sb))) :ruleset types)
        (rule ((New t) (= t (Ternary k a b c)) (= x (ty a)) (= sa (min-stage a)) (= sb (min-stage b)) (= sc (min-stage c)))
              ((set (ty t) (ternary-ty k x)) (set (min-stage t) (max sa (max sb sc)))) :ruleset types)
        (rule ((New t) (= t (Quaternary k a b c d)) (= x (ty a)) (= sa (min-stage a)) (= sb (min-stage b)) (= sc (min-stage c)) (= sd (min-stage d)))
              ((set (ty t) (quaternary-ty k x)) (set (min-stage t) (max (max sa sb) (max sc sd)))) :ruleset types)
        (rule ((New t) (= t (Choose c a b)) (= x (ty a)) (= sc (min-stage c)) (= sa (min-stage a)) (= sb (min-stage b)))
              ((set (ty t) x) (set (min-stage t) (max sc (max sa sb)))) :ruleset types)

        (rule ((New j) (= j (Index e id lo hi true limit)))
              ((set (ty j) (int-ty)) (set (min-stage j) 0)) :ruleset types)
        (rule ((New j) (= j (Index e id lo hi false limit)) (= l (min-stage lo)) (= h (min-stage hi)))
              ((set (ty j) (int-ty)) (set (min-stage j) (max l h))) :ruleset types)
        (rule ((New t) (= t (Fold k j body f seed)) (= j (Index e id lo hi share limit))
               (= x (ty body)) (= a (min-stage lo)) (= b (min-stage hi)) (= c (min-stage body))
               (= d (min-stage f)) (= h (min-stage seed)))
              ((set (ty t) (fold-ty k x))
               (set (min-stage t) (max (max a b) (max c (max d h))))) :ruleset types)

        (relation FloatTerm (Term))
        (relation ColorTerm (Term))
        (relation RealTerm (Term))
        (relation Numeric (Term))
        (relation Scalar (Term))
        (relation FloatLiteral (Term f64))
        (rule ((New t) (= n (ty t)) (is-float-ty n)) ((FloatTerm t) (RealTerm t) (Numeric t) (Scalar t)) :ruleset types)
        (rule ((New t) (= n (ty t)) (is-color-ty n)) ((ColorTerm t) (RealTerm t) (Numeric t) (Scalar t)) :ruleset types)
        (rule ((New t) (= n (ty t)) (is-int-ty n)) ((Numeric t) (Scalar t)) :ruleset types)
        (rule ((New t) (= n (ty t)) (is-bool-ty n)) ((Scalar t)) :ruleset types)
        (rule ((New t) (= t (Const v)) (= x (float-value v))) ((FloatLiteral t x)) :ruleset types)

        // Interval analysis directly on e-classes (hypothesis `h == $none` means empty facts;
        // `h != $none` means `{ h -> present_only(bounds(h)) }`).
        (ruleset ranges)
        (function bounds (Term) Band :merge (meet-bounds old new))
        (function under (Term Term) Band :merge (meet-bounds old new))
        (relation Estimate (Term Term))
        (relation Compute (Term Term))

        (rule ((New t) (= _ (ty t))) ((Compute $none t)) :ruleset ranges)
        (rule ((= b (under $none t))) ((set (bounds t) b)) :ruleset ranges)
        (rule ((Estimate h t) (!= h $none) (= h t) (= r (bounds h)))
              ((set (under h t) (present-only r))) :ruleset ranges)
        (rule ((Estimate h t) (!= h t)) ((Compute h t)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Unary _ a))) ((Estimate h a)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Binary _ a b))) ((Estimate h a) (Estimate h b)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Ternary _ a b c)))
              ((Estimate h a) (Estimate h b) (Estimate h c)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Choose a b c)))
              ((Estimate h a) (Estimate h b) (Estimate h c)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Index _ _ a b _ _)))
              ((Estimate h a) (Estimate h b)) :ruleset ranges)
        (rule ((Estimate h t) (!= h t) (= t (Fold _ j a b c)))
              ((Estimate h j) (Estimate h a) (Estimate h b) (Estimate h c)) :ruleset ranges)

        (rule ((Compute h t) (= t (Const v))) ((set (under h t) (value-bounds v))) :ruleset ranges)
        (rule ((Compute h t) (= t (Param e i)) (= b (param-bounds e i))) ((set (under h t) b)) :ruleset ranges)
        (rule ((Compute h t) (= t (Context k))) ((set (under h t) (context-bounds k))) :ruleset ranges)
        (rule ((Compute h t) (= t (Absent))) ((set (under h t) (unknown-band))) :ruleset ranges)
        (rule ((Compute h t) (= t (Integral e i))) ((set (under h t) (unknown-band))) :ruleset ranges)
        (rule ((Compute h t) (= t (Read e p k x))) ((set (under h t) (unknown-band))) :ruleset ranges)
        (rule ((Compute h t) (= t (Scan e p k a b))) ((set (under h t) (unknown-band))) :ruleset ranges)
        (rule ((Compute h t) (= t (Tap e p k j a b c))) ((set (under h t) (unknown-band))) :ruleset ranges)
        (rule ((Compute h t) (= t (Neighbor e))) ((set (under h t) (unknown-band))) :ruleset ranges)
        (rule ((Compute h t) (= t (Quaternary op a b c d))) ((set (under h t) (unknown-band))) :ruleset ranges)
        (rule ((Compute h t) (= t (Opaque _)) (= b (bounds t))) ((set (under h t) b)) :ruleset ranges)

        (rule ((Compute h t) (= t (Unary op a)) (= x (under h a)) (= k (ty t)))
              ((set (under h t) (unary-range op x k))) :ruleset ranges)
        (rule ((Compute h t) (= t (Binary op a b)) (= x (under h a)) (= y (under h b)) (= ka (ty a)) (= kt (ty t)))
              ((set (under h t) (binary-range op x y ka kt))) :ruleset ranges)
        (rule ((Compute h t) (= t (Binary $Multiply a a)) (= x (under h a)) (= ka (ty a)) (is-not-int-ty ka))
              ((set (under h t) (square-range x))) :ruleset ranges)
        (rule ((Compute h t) (= t (Binary $Subtract a (Unary $Floor a))) (= x (under h a)))
              ((set (under h t) (fract-range x))) :ruleset ranges)
        (rule ((Compute h t) (= t (Ternary op a b c)) (= x (under h a)) (= y (under h b)) (= z (under h c)))
              ((set (under h t) (ternary-range op x y z))) :ruleset ranges)
        (rule ((Compute h t) (= t (Choose _ a b)) (= x (under h a)) (= y (under h b)))
              ((set (under h t) (join-bounds x y))) :ruleset ranges)

        (function count-of (Term Term) Band :merge (meet-bounds old new))
        (function contributions (Term Term) Band :merge (meet-bounds old new))
        (rule ((Compute h j) (= j (Index e i lo hi share limit)) (= a (under h lo)) (= b (under h hi)))
              ((set (under h j) (half-open a b)) (set (count-of h j) (cardinality a b))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op j x $none d)) (= n (count-of h j)))
              ((set (contributions h t) n)) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op j x f d)) (!= f $none) (= n (count-of h j)))
              ((set (contributions h t) (zero-to n))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op j x f d)) (is-scalar-fold op))
              ((set (under h t) (unknown-band))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold $Sum j a f d)) (= ka (ty a)) (is-int-ty ka) (= x (under h a))
               (is-finite x) (= n (contributions h t)))
              ((set (under h t) (sum-int-range x n))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op j a f d)) (is-min-max op) (= ka (ty a)) (is-float-ty ka) (= x (under h a)))
              ((set (under h t) (optional-band x))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold op j a f d)) (is-min-max op) (= ka (ty a)) (is-float-ty ka)
               (= x (under h a)) (= n (contributions h t)) (is-at-least-one n))
              ((set (under h t) x)) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold $Table j a f d)) (= x (under h a)) (= n (count-of h j)))
              ((set (under h t) (table-range x n))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold $RunningSum j a f d)) (= n (count-of h j)))
              ((set (under h t) (running-sum-unknown n))) :ruleset ranges)
        (rule ((Compute h t) (= t (Fold $RunningSum j a f d)) (= x (under h a)) (= n (count-of h j))
               (= ka (ty a)) (is-int-ty ka) (is-finite x))
              ((set (under h t) (running-sum-int x n))) :ruleset ranges)

        // Native :subsume simplifications for terms constructed during search.
        (ruleset simplify)
        (rule ((= t (Unary op (Const a))) (= k (ty t)) (= x (eval-unary op a k)))
              ((let r (Const x)) (New r) (union t r) (subsume (Unary op (Const a)))) :ruleset simplify)
        (rule ((= t (Binary op (Const a) (Const b))) (= k (ty t)) (= x (eval-binary op a b k)))
              ((let r (Const x)) (New r) (union t r) (subsume (Binary op (Const a) (Const b)))) :ruleset simplify)
        (rule ((= t (Ternary op (Const a) (Const b) (Const c))) (= k (ty t)) (= x (eval-ternary op a b c k)))
              ((let r (Const x)) (New r) (union t r) (subsume (Ternary op (Const a) (Const b) (Const c)))) :ruleset simplify)

        (rule ((= t (Unary $Red (Ternary $Rgb r g b))))
              ((union t r) (subsume (Unary $Red (Ternary $Rgb r g b)))) :ruleset simplify)
        (rule ((= t (Unary $Green (Ternary $Rgb r g b))))
              ((union t g) (subsume (Unary $Green (Ternary $Rgb r g b)))) :ruleset simplify)
        (rule ((= t (Unary $Blue (Ternary $Rgb r g b))))
              ((union t b) (subsume (Unary $Blue (Ternary $Rgb r g b)))) :ruleset simplify)
        (rule ((= t (Unary $Not (Unary $Not a))))
              ((union t a) (subsume (Unary $Not (Unary $Not a)))) :ruleset simplify)
        (rule ((= t (Unary $Negate (Unary $Negate a))))
              ((union t a) (subsume (Unary $Negate (Unary $Negate a)))) :ruleset simplify)
        (rule ((= t (Binary $Add a $iz)))
              ((union t a) (subsume (Binary $Add a $iz))) :ruleset simplify)
        (rule ((= t (Binary $Add $iz a)))
              ((union t a) (subsume (Binary $Add $iz a))) :ruleset simplify)
        (rule ((= t (Binary $Add a $zero)))
              ((union t a) (subsume (Binary $Add a $zero))) :ruleset simplify)
        (rule ((= t (Binary $Add $zero a)))
              ((union t a) (subsume (Binary $Add $zero a))) :ruleset simplify)
        (rule ((= t (Binary $Add a $black)))
              ((union t a) (subsume (Binary $Add a $black))) :ruleset simplify)
        (rule ((= t (Binary $Add $black a)))
              ((union t a) (subsume (Binary $Add $black a))) :ruleset simplify)
        (rule ((= t (Binary $Subtract a $iz)))
              ((union t a) (subsume (Binary $Subtract a $iz))) :ruleset simplify)
        (rule ((= t (Binary $Subtract a $zero)))
              ((union t a) (subsume (Binary $Subtract a $zero))) :ruleset simplify)
        (rule ((= t (Binary $Multiply a $io)))
              ((union t a) (subsume (Binary $Multiply a $io))) :ruleset simplify)
        (rule ((= t (Binary $Multiply $io a)))
              ((union t a) (subsume (Binary $Multiply $io a))) :ruleset simplify)
        (rule ((= t (Binary $Multiply a $one)))
              ((union t a) (subsume (Binary $Multiply a $one))) :ruleset simplify)
        (rule ((= t (Binary $Multiply $one a)))
              ((union t a) (subsume (Binary $Multiply $one a))) :ruleset simplify)
        (rule ((= t (Binary $Divide a $io)))
              ((union t a) (subsume (Binary $Divide a $io))) :ruleset simplify)
        (rule ((= t (Binary $Divide a $one)))
              ((union t a) (subsume (Binary $Divide a $one))) :ruleset simplify)
        (rule ((= t (Binary $Min a a)))
              ((union t a) (subsume (Binary $Min a a))) :ruleset simplify)
        (rule ((= t (Binary $Max a a)))
              ((union t a) (subsume (Binary $Max a a))) :ruleset simplify)
        (rule ((= t (Binary $Multiply $black x)) (= bx (bounds x)) (is-finite bx))
              ((union t $black) (subsume (Binary $Multiply $black x))) :ruleset simplify)
        (rule ((= t (Binary $Multiply a $zero)) (= ba (bounds a)) (is-finite ba) (= ka (ty a)) (is-color-ty ka))
              ((union t $black) (subsume (Binary $Multiply a $zero))) :ruleset simplify)
        (rule ((= t (Binary $Multiply a $zero)) (= ba (bounds a)) (is-finite ba) (= ka (ty a)) (is-float-ty ka))
              ((union t $zero) (subsume (Binary $Multiply a $zero))) :ruleset simplify)
        (rule ((= t (Binary $Multiply $zero a)) (= ba (bounds a)) (is-finite ba) (= ka (ty a)) (is-float-ty ka))
              ((union t $zero) (subsume (Binary $Multiply $zero a))) :ruleset simplify)
        (rule ((= t (Binary $Power a $zero)) (= ba (bounds a)) (is-finite ba))
              ((union t $one) (subsume (Binary $Power a $zero))) :ruleset simplify)
        (rule ((= t (Binary $Power a $one)))
              ((union t a) (subsume (Binary $Power a $one))) :ruleset simplify)
        (rule ((= t (Ternary $Hsv h s $zero)) (= bs (bounds s)) (is-finite bs))
              ((union t $black) (subsume (Ternary $Hsv h s $zero))) :ruleset simplify)
        (rule ((= t (Ternary $Hsv h s v)) (FloatLiteral s sv) (is-zero-f64 sv)
               (= bv (bounds v)) (is-finite bv))
              ((let r (Ternary $Rgb v v v)) (New r) (union t r) (subsume (Ternary $Hsv h s v))) :ruleset simplify)
        (rule ((= t (Unary $Sqrt (Binary $Multiply x x))) (FloatTerm x)
               (= bt (bounds t)) (is-finite bt))
              ((let r (Unary $Abs x)) (New r) (union t r) (subsume (Unary $Sqrt (Binary $Multiply x x)))) :ruleset simplify)
        (rule ((= t (Ternary $Mix a a k)) (= ba (bounds a)) (is-finite ba) (= bk (bounds k)) (is-finite bk))
              ((union t a) (subsume (Ternary $Mix a a k))) :ruleset simplify)
        (rule ((= t (Ternary $Mix a b k)) (FloatLiteral k kv) (is-zero-f64 kv)
               (= bb (bounds b)) (is-finite bb))
              ((union t a) (subsume (Ternary $Mix a b k))) :ruleset simplify)
        (rule ((= t (Ternary $Mix a b k)) (FloatLiteral k kv) (is-one-f64 kv)
               (= ba (bounds a)) (is-finite ba))
              ((union t b) (subsume (Ternary $Mix a b k))) :ruleset simplify)
        (rule ((= t (Choose $yes a b)))
              ((union t a) (subsume (Choose $yes a b))) :ruleset simplify)
        (rule ((= t (Choose $no a b)))
              ((union t b) (subsume (Choose $no a b))) :ruleset simplify)
        (rule ((= t (Choose c a a)))
              ((union t a) (subsume (Choose c a a))) :ruleset simplify)
        (rule ((= t (Choose c $yes $no)))
              ((union t c) (subsume (Choose c $yes $no))) :ruleset simplify)
        (rule ((= t (Choose c $no $yes)))
              ((let r (Unary $Not c)) (New r) (union t r) (subsume (Choose c $no $yes))) :ruleset simplify)
        (rule ((= t (Choose (Unary $Not c) a b)))
              ((let r (Choose c b a)) (New r) (union t r) (subsume (Choose (Unary $Not c) a b))) :ruleset simplify)

        // Equality saturation rules directly on Term.
        (ruleset analyze)
        (ruleset shapes)
        (ruleset explore)
        (ruleset derive)
        (ruleset validate)

        (rule ((= n (Ternary $Clamp c l h)) (= c (Ternary $Clamp x l h)) (!= n c) (!= c x))
              ((union n c) (subsume (Ternary $Clamp c l h))) :ruleset explore)
        (relation Extremum (Term i64 Term Term))
        (rule ((= n (Binary op x y)) (is-min-max op))
              ((Extremum n op x y) (Extremum n op y x)) :ruleset analyze)
        (rule ((Extremum n op x m) (Extremum m op x _))
              ((union n m)) :ruleset explore)

        (relation Zero (Term))
        (relation Factor (Term Term f64))
        (relation Exponential (Term Term Term f64))
        (relation FiniteFactor (Term Term Term))

        (rule ((FloatTerm t) (= bt (bounds t)) (is-zero-range bt))
              ((Zero t)) :ruleset analyze)

        (rule ((= n (Unary $Exp x))) ((Factor x x 1.0)) :ruleset analyze)
        (rule ((= n (Unary $Exp (Binary $Divide x y))))
              ((Factor x x 1.0) (Factor y y 1.0)) :ruleset analyze)
        (rule ((= p (Binary $Multiply x y)) (FloatLiteral y k))
              ((Factor p x k)) :ruleset analyze)
        (rule ((= p (Binary $Multiply y x)) (FloatLiteral y k))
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
        (relation CheckSqCmp (Term i64 Term Term Term))
        (relation CheckDiskBound (Term Term Term))
        (relation FoldInvariant (Term Term))
        (relation NonEmptyFold (Term))

        (rule ((CheckAffine orig dist pref) (!= orig dist))
              ((Candidate orig dist pref)) :ruleset validate)

        // Validate sqrt-comparison squaring only when `r * r` stays finite.
        (rule ((CheckSqCmp n op a b sq) (= bs (bounds sq)) (is-finite bs))
              ((let r (Binary op a b)) (New r) (Candidate n r 0)) :ruleset validate)

        // Validate ring-to-disk outer bound only when `(c + w)^2` stays finite.
        (rule ((CheckDiskBound n hi2 r) (= bh (bounds hi2)) (is-finite bh))
              ((Candidate n r 1)) :ruleset validate)

        // Validate exponential splitting only when both split factors stay finite.
        (rule ((CheckExpSplit n ea eb) (= ba (bounds ea)) (is-finite ba)
               (= bb (bounds eb)) (is-finite bb))
              ((let r (Binary $Multiply ea eb)) (New r) (Candidate n r 2)) :ruleset validate)

        // x +/- z equals x if z is always zero whenever x is present.
        (rule ((CheckZero n x z)) ((Estimate x z)) :ruleset ranges)
        (rule ((CheckZero n x z) (= b (under x z)) (is-finite b))
              ((Candidate n x 7)) :ruleset validate)

        // A color operand always comes first in a well-typed product.
        (rule ((CheckScale n x k) (= bk (bounds k)) (is-finite bk) (ColorTerm x))
              ((let r (Binary $Multiply x k)) (New r) (Candidate n r 8)) :ruleset validate)
        (rule ((CheckScale n x k) (= bk (bounds k)) (is-finite bk) (FloatTerm x) (FloatTerm k))
              ((let r (Binary $Multiply x k)) (New r) (Candidate n r 8)) :ruleset validate)
        (rule ((CheckScale n x k) (= bk (bounds k)) (is-finite bk) (FloatTerm x) (ColorTerm k))
              ((let r (Binary $Multiply k x)) (New r) (Candidate n r 8)) :ruleset validate)
        (rule ((CheckProduct n x k) (= bk (bounds k)) (is-finite bk))
              ((let r (Binary $Multiply x k)) (New r) (Candidate n r 9)) :ruleset validate)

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
              ((let r (Binary $Multiply h h)) (New r) (set (raised x k) r)) :ruleset derive)
        (rule ((RequiredPower x k) (> k 1) (= 1 (% k 2)) (= h (raised x (/ k 2))))
              ((let sq (Binary $Multiply h h)) (New sq) (let r (Binary $Multiply sq x)) (New r) (set (raised x k) r)) :ruleset derive)
        (rule ((Raise n x k pref) (= y (raised x k)))
              ((Candidate n y pref)) :ruleset validate)
        (rule ((RaiseNeg n x k pref) (= y (raised x k)))
              ((let r (Binary $Divide $one y)) (New r) (Candidate n r pref)) :ruleset validate)

        (rule ((= n (Binary $Power x y)) (FloatTerm x) (FloatLiteral y exponent) (= k (int-exponent exponent)))
              ((Raise n x k 0)) :ruleset explore)
        (rule ((= n (Binary $Power x y)) (FloatTerm x) (FloatLiteral y exponent)
               (= k (neg-int-exponent exponent)) (= bx (bounds x)) (is-finite bx))
              ((RaiseNeg n x k 0)) :ruleset explore)
        (rule ((= n (Binary $Power x y)) (FloatTerm x) (FloatLiteral y exponent)
               (is-half-f64 exponent) (= bx (bounds x)) (is-finite bx) (is-nonnegative bx))
              ((let r (Unary $Sqrt x)) (New r) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Binary $Power x y)) (FloatTerm x) (FloatLiteral y exponent)
               (is-neg-one exponent) (= bx (bounds x)) (is-finite bx))
              ((let r (Binary $Divide $one x)) (New r) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Binary $Multiply (Unary $Sqrt x) (Unary $Sqrt x)))
               (FloatTerm x) (= bx (bounds x)) (is-nonnegative bx))
              ((Candidate n x 0)) :ruleset explore)
        // Distribute unary negation out of float products so `(-sqrt(u)) * sqrt(u)`
        // simplifies to `-u` and constant factors fold cleanly.
        (rule ((= n (Binary $Multiply (Unary $Negate a) b)) (FloatTerm a) (FloatTerm b))
              ((let p (Binary $Multiply a b)) (New p)
               (let r (Unary $Negate p)) (New r)
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Binary $Multiply a (Unary $Negate b))) (FloatTerm a) (FloatTerm b))
              ((let p (Binary $Multiply a b)) (New p)
               (let r (Unary $Negate p)) (New r)
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Unary $Exp (Binary $Add a b))) (FloatTerm a) (FloatTerm b)
               (< (min-stage b) (min-stage a)) (= ba (bounds a)) (is-finite ba)
               (= bb (bounds b)) (is-finite bb))
              ((let ea (Unary $Exp a)) (New ea) (let eb (Unary $Exp b)) (New eb)
               (CheckExpSplit n ea eb)) :ruleset explore)
        (rule ((= n (Unary $Exp (Binary $Add b a))) (FloatTerm a) (FloatTerm b)
               (< (min-stage b) (min-stage a)) (= ba (bounds a)) (is-finite ba)
               (= bb (bounds b)) (is-finite bb))
              ((let ea (Unary $Exp a)) (New ea) (let eb (Unary $Exp b)) (New eb)
               (CheckExpSplit n ea eb)) :ruleset explore)
        (rule ((Exponential n x y p) (Exponential base x y q) (= k (power-ratio p q)))
              ((Raise n base k -1)) :ruleset explore)
        (rule ((= n (Ternary $Mix a b t)) (FloatLiteral a v) (is-zero-f64 v))
              ((let r (Binary $Multiply b t)) (New r) (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Ternary $Mix a b t)) (FloatLiteral t tv) (is-half-f64 tv)
               (RealTerm a) (= ba (bounds a)) (is-finite ba) (= bb (bounds b)) (is-finite bb))
              ((let s (Binary $Add a b)) (New s) (CheckScale n s t)) :ruleset explore)

        // Evaluate a tail expression under a strict comparison at the clamp boundary.
        (relation Threshold (Term bool Term Term Term Term))
        (rule ((= c (Binary $Less x k)) (= n (Choose c a b)) (FloatTerm n))
              ((Threshold n true x k a b)) :ruleset shapes)
        (rule ((= c (Binary $Greater x k)) (= n (Choose c a b)) (FloatTerm n))
              ((Threshold n false x k a b)) :ruleset shapes)
        (relation At (bool Term Term Term i64))
        (relation AtValue (bool Term Term Term i64 Term))
        (rule ((Threshold n side x k a y)) ((At side x k y 4)) :ruleset derive)
        (rule ((At side x k y d) (= y (Const _)))
              ((AtValue side x k y d y)) :ruleset derive)
        (rule ((At true x k y d) (> d 0) (= y (Ternary $Clamp x k h))
               (= bk (bounds k)) (is-finite bk) (= bh (bounds h)) (is-finite bh) (is-entirely-le bk bh))
              ((AtValue true x k y d k)) :ruleset derive)
        (rule ((At false x k y d) (> d 0) (= y (Ternary $Clamp x l k))
               (= bl (bounds l)) (is-finite bl) (= bk (bounds k)) (is-finite bk) (is-entirely-le bl bk))
              ((AtValue false x k y d k)) :ruleset derive)
        (rule ((At s x k y d) (> d 0) (= y (Binary op a b)) (is-edge-arith op))
              ((At s x k a (- d 1)) (At s x k b (- d 1))) :ruleset derive)
        (rule ((At s x k y d) (> d 0) (= y (Binary op a b)) (is-edge-arith op)
               (= h (- d 1)) (AtValue s x k a h u) (AtValue s x k b h v))
              ((let r (Binary op u v)) (New r) (AtValue s x k y d r)) :ruleset derive)
        (rule ((Threshold n s x k a y) (AtValue s x k y 4 a))
              ((Candidate n y 2)) :ruleset validate)

        // Lift pure pointwise work out of a pixel-dependent select.
        (relation PixelSelect (Term Term Term Term))
        (rule ((= n (Choose c a b)) (= 4 (min-stage c)))
              ((PixelSelect n c a b)) :ruleset analyze)
        (rule ((PixelSelect n c a b) (!= a b) (= a (Unary op x)) (= b (Unary op y))
               (Scalar x) (= (ty x) (ty y)) (is-pointwise-unary op))
              ((let inner (Choose c x y)) (New inner) (let r (Unary op inner)) (New r) (Candidate n r 3)) :ruleset explore)
        (rule ((PixelSelect n c a b) (!= a b) (= a (Binary op x y)) (= b (Binary op x v))
               (is-liftable op) (= (ty y) (ty v)))
              ((let inner (Choose c y v)) (New inner) (let r (Binary op x inner)) (New r) (Candidate n r 3)) :ruleset explore)
        (rule ((PixelSelect n c a b) (!= a b) (= a (Binary op x y)) (= b (Binary op u y))
               (is-liftable op) (= (ty x) (ty u)) (Numeric x))
              ((let inner (Choose c x u)) (New inner) (let r (Binary op inner y)) (New r) (Candidate n r 3)) :ruleset explore)
        (rule ((PixelSelect n c a b) (= b (Binary $Multiply a k)) (ColorTerm a) (FloatTerm k))
              ((let inner (Choose c $one k)) (New inner) (let r (Binary $Multiply a inner)) (New r) (Candidate n r 4)) :ruleset explore)
        (rule ((PixelSelect n c a b) (= a (Binary $Multiply b k)) (ColorTerm b) (FloatTerm k))
              ((let inner (Choose c k $one)) (New inner) (let r (Binary $Multiply b inner)) (New r) (Candidate n r 4)) :ruleset explore)

        (rule ((= n (Binary $GradientSample p (Ternary $Clamp x l h)))
               (= p (Param e i)) (FloatLiteral l lo) (FloatLiteral h hi)
               (= pb (param-bounds e i)) (is-covers pb lo hi))
              ((let r (Binary $GradientSample p x)) (New r) (Candidate n r 5)) :ruleset explore)

        (rule ((= n (Binary $Add x b)) (Factor b t v) (is-neg-one v) (RealTerm n))
              ((let r (Binary $Subtract x t)) (New r) (Candidate n r 6)) :ruleset explore)
        (rule ((= n (Binary $Add b x)) (Factor b t v) (is-neg-one v) (RealTerm n))
              ((let r (Binary $Subtract x t)) (New r) (Candidate n r 6)) :ruleset explore)
        (rule ((= n (Binary $Subtract x b)) (Factor b t v) (is-neg-one v) (RealTerm n))
              ((let r (Binary $Add x t)) (New r) (Candidate n r 6)) :ruleset explore)

        // Factor a shared multiplier.
        (rule ((= p (Binary $Multiply a b)) (= bp (bounds p)) (is-finite bp))
              ((FiniteFactor p a b) (FiniteFactor p b a)) :ruleset analyze)
        (rule ((= n (Binary $Add a b)) (RealTerm n) (FiniteFactor a common t) (FiniteFactor b common u)
               (RealTerm t) (= (ty t) (ty u)))
              ((let r (Binary $Add t u)) (New r) (CheckScale n common r)) :ruleset explore)
        (rule ((= n (Binary $Subtract a b)) (RealTerm n) (FiniteFactor a common t) (FiniteFactor b common u)
               (RealTerm t) (= (ty t) (ty u)))
              ((let r (Binary $Subtract t u)) (New r) (CheckScale n common r)) :ruleset explore)

        (rule ((= n (Binary $Add a b)) (FloatTerm n) (Zero b))
              ((CheckZero n a b)) :ruleset explore)
        (rule ((= n (Binary $Subtract a b)) (FloatTerm n) (Zero b))
              ((CheckZero n a b)) :ruleset explore)

        (relation Product (Term Term Term Term))
        (rule ((= n (Binary $Multiply inner k)) (FiniteFactor inner x t))
              ((Product n k x t)) :ruleset shapes)
        (rule ((= n (Binary $Multiply k inner)) (FiniteFactor inner x t) (FloatTerm k) (FloatTerm inner))
              ((Product n k x t)) :ruleset shapes)
        (rule ((Product n k x t) (ColorTerm x) (FloatTerm t))
              ((let r (Binary $Multiply k t)) (New r) (CheckProduct n x r)) :ruleset explore)
        (rule ((Product n k x t) (= 4 (min-stage x)) (FloatTerm x) (< (min-stage t) 4) (FloatTerm t))
              ((let r (Binary $Multiply t k)) (New r) (CheckProduct n x r)) :ruleset explore)

        // Reciprocal hoisting: hoist lower-stage float divisors whose present
        // values are bounded away from zero (so `1 / d` cannot overflow to NaN
        // for any present `d`; missing `d` stays missing on both sides).
        (rule ((= n (Binary $Divide x d)) (RealTerm x) (FloatTerm d) (!= d $one)
               (< (min-stage d) (min-stage x)) (= bd (bounds d)) (is-away-from-zero bd))
              ((let inv (Binary $Divide $one d)) (New inv)
               (let r (Binary $Multiply x inv)) (New r)
               (Candidate n r 4)) :ruleset explore)

        // Stage-directed per-pixel additive LICM via sparse StageShift helper:
        //   kind 0: parent = high + low
        //   kind 1: parent = high - low
        //   kind 2: parent = low - high
        (rule ((= p (Binary $Add high low)) (RealTerm p) (= (ty high) (ty low))
               (= 4 (min-stage high)) (< (min-stage low) 4) (= bl (bounds low)) (is-finite bl))
              ((StageShift p high low 0)) :ruleset shapes)
        (rule ((= p (Binary $Add low high)) (RealTerm p) (= (ty high) (ty low))
               (= 4 (min-stage high)) (< (min-stage low) 4) (= bl (bounds low)) (is-finite bl))
              ((StageShift p high low 0)) :ruleset shapes)
        (rule ((= p (Binary $Subtract high low)) (RealTerm p) (= (ty high) (ty low))
               (= 4 (min-stage high)) (< (min-stage low) 4) (= bl (bounds low)) (is-finite bl))
              ((StageShift p high low 1)) :ruleset shapes)
        (rule ((= p (Binary $Subtract low high)) (RealTerm p) (= (ty high) (ty low))
               (= 4 (min-stage high)) (< (min-stage low) 4) (= bl (bounds low)) (is-finite bl))
              ((StageShift p high low 2)) :ruleset shapes)

        (rule ((= n (Binary $Add p low2)) (StageShift p high low1 0) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Add low1 low2)) (New inner)
               (let r (Binary $Add high inner)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Add low2 p)) (StageShift p high low1 0) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Add low1 low2)) (New inner)
               (let r (Binary $Add high inner)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract p low2)) (StageShift p high low1 0) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Subtract low1 low2)) (New inner)
               (let r (Binary $Add high inner)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract low2 p)) (StageShift p high low1 0) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Subtract low2 low1)) (New inner)
               (let r (Binary $Subtract inner high)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Add p low2)) (StageShift p high low1 1) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Subtract low2 low1)) (New inner)
               (let r (Binary $Add high inner)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Add low2 p)) (StageShift p high low1 1) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Subtract low2 low1)) (New inner)
               (let r (Binary $Add high inner)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract p low2)) (StageShift p high low1 1) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Add low1 low2)) (New inner)
               (let r (Binary $Subtract high inner)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract low2 p)) (StageShift p high low1 1) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Add low2 low1)) (New inner)
               (let r (Binary $Subtract inner high)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Add p low2)) (StageShift p high low1 2) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Add low1 low2)) (New inner)
               (let r (Binary $Subtract inner high)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Add low2 p)) (StageShift p high low1 2) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Add low1 low2)) (New inner)
               (let r (Binary $Subtract inner high)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract p low2)) (StageShift p high low1 2) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Subtract low1 low2)) (New inner)
               (let r (Binary $Subtract inner high)) (New r)
               (Candidate n r 4)) :ruleset explore)
        (rule ((= n (Binary $Subtract low2 p)) (StageShift p high low1 2) (= (ty high) (ty low2))
               (< (min-stage low2) 4) (= b2 (bounds low2)) (is-finite b2))
              ((let inner (Binary $Subtract low2 low1)) (New inner)
               (let r (Binary $Add high inner)) (New r)
               (Candidate n r 4)) :ruleset explore)

        // Color & HSV hoisting / factoring / RGB-space desaturation.
        (rule ((= n (Ternary $Hsv (Unary $Hue c) (Unary $Saturation c) (Unary $Intensity c)))
               (= bc (bounds c)) (is-finite bc) (is-nonnegative bc))
              ((Candidate n c 0)) :ruleset explore)
        (rule ((= n (Ternary $Hsv (Unary $Hue c) (Unary $Saturation c) (Binary $Multiply (Unary $Intensity c) k)))
               (FloatTerm k) (= bc (bounds c)) (is-finite bc) (is-nonnegative bc))
              ((let r (Binary $Multiply c k)) (New r)
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Ternary $Hsv (Unary $Hue c) (Unary $Saturation c) (Binary $Multiply k (Unary $Intensity c))))
               (FloatTerm k) (= bc (bounds c)) (is-finite bc) (is-nonnegative bc))
              ((let r (Binary $Multiply c k)) (New r)
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Ternary $Hsv (Unary $Hue c) (Binary $Multiply (Unary $Saturation c) k) v))
               (= v (Unary $Intensity c)) (FloatTerm k)
               (= bc (bounds c)) (is-finite bc) (is-nonnegative bc)
               (= bk (bounds k)) (is-finite bk))
              ((let gray (Ternary $Rgb v v v)) (New gray)
               (let r (Ternary $Mix gray c k)) (New r)
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Ternary $Hsv (Unary $Hue c) (Binary $Multiply k (Unary $Saturation c)) v))
               (= v (Unary $Intensity c)) (FloatTerm k)
               (= bc (bounds c)) (is-finite bc) (is-nonnegative bc)
               (= bk (bounds k)) (is-finite bk))
              ((let gray (Ternary $Rgb v v v)) (New gray)
               (let r (Ternary $Mix gray c k)) (New r)
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Ternary $Hsv (Unary $Hue c) (Ternary $Mix (Unary $Saturation c) z t) v))
               (= v (Unary $Intensity c)) (FloatLiteral z zv) (is-zero-f64 zv)
               (= bc (bounds c)) (is-finite bc) (is-nonnegative bc)
               (= bt (bounds t)) (is-finite bt))
              ((let gray (Ternary $Rgb v v v)) (New gray)
               (let r (Ternary $Mix c gray t)) (New r)
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Ternary $Hsv h s v)) (!= v $one)
               (< (min-stage h) (min-stage v)) (< (min-stage s) (min-stage v))
               (= bh (bounds h)) (is-finite bh) (= bs (bounds s)) (is-finite bs)
               (= bv (bounds v)) (is-finite bv))
              ((let unit (Ternary $Hsv h s $one)) (New unit)
               (let r (Binary $Multiply unit v)) (New r)
               (Candidate n r 3)) :ruleset explore)
        (rule ((= n (Ternary $Hsv h s v)) (FiniteFactor v v1 v2)
               (< (min-stage v2) (min-stage v1))
               (= bh (bounds h)) (is-finite bh) (= bs (bounds s)) (is-finite bs)
               (= b1 (bounds v1)) (is-finite b1) (= b2 (bounds v2)) (is-finite b2))
              ((let inner (Ternary $Hsv h s v1)) (New inner)
               (let r (Binary $Multiply inner v2)) (New r)
               (Candidate n r 5)) :ruleset explore)
        (rule ((= n (Ternary $Rgb r1 g1 b1))
               (FiniteFactor r1 a k) (FiniteFactor g1 b k) (FiniteFactor b1 c k)
               (FloatTerm k) (= ba (bounds a)) (is-finite ba)
               (= bb (bounds b)) (is-finite bb) (= bc (bounds c)) (is-finite bc))
              ((let base (Ternary $Rgb a b c)) (New base)
               (let r (Binary $Multiply base k)) (New r)
               (Candidate n r 5)) :ruleset explore)

        // Eliminate sqrt in order comparisons against finite bounds:
        // `sqrt(u) <op> r` <=> `u <op> r * r` when `u >= 0`, `r >= 0`, and `r * r` is finite.
        // For a possibly-negative lower-stage `r`, guard the sign at `r`'s stage (`r >= 0 ? r * r : -1.0 | missing`).
        // Unlocks `I::Disk` tile culling for `length(p - c) <= r` and avoids per-pixel `Sqrt`.
        (rule ((= n (Binary op (Unary $Sqrt u) r)) (is-order-cmp op)
               (FloatTerm u) (FloatTerm r)
               (= bu (bounds u)) (is-nonnegative bu)
               (= br (bounds r)) (is-finite br) (is-nonnegative br))
              ((let r2 (Binary $Multiply r r)) (New r2)
               (CheckSqCmp n op u r2 r2)) :ruleset explore)
        (rule ((= n (Binary op r (Unary $Sqrt u))) (is-order-cmp op)
               (FloatTerm u) (FloatTerm r)
               (= bu (bounds u)) (is-nonnegative bu)
               (= br (bounds r)) (is-finite br) (is-nonnegative br))
              ((let r2 (Binary $Multiply r r)) (New r2)
               (CheckSqCmp n op r2 u r2)) :ruleset explore)
        (rule ((= n (Binary op (Unary $Sqrt u) r)) (is-lt-cmp op)
               (FloatTerm u) (FloatTerm r) (< (min-stage r) (min-stage u))
               (= bu (bounds u)) (is-nonnegative bu)
               (= br (bounds r)) (is-finite br) (is-may-be-negative br))
              ((let r2 (Binary $Multiply r r)) (New r2)
               (let nonneg (Binary $GreaterEqual r $zero)) (New nonneg)
               (let rhs (Choose nonneg r2 $missing)) (New rhs)
               (CheckSqCmp n op u rhs r2)) :ruleset explore)
        (rule ((= n (Binary op (Unary $Sqrt u) r)) (is-gt-cmp op)
               (FloatTerm u) (FloatTerm r) (< (min-stage r) (min-stage u))
               (= bu (bounds u)) (is-nonnegative bu)
               (= br (bounds r)) (is-finite br) (is-may-be-negative br))
              ((let r2 (Binary $Multiply r r)) (New r2)
               (let nonneg (Binary $GreaterEqual r $zero)) (New nonneg)
               (let rhs (Choose nonneg r2 $neg_one)) (New rhs)
               (CheckSqCmp n op u rhs r2)) :ruleset explore)
        (rule ((= n (Binary op r (Unary $Sqrt u))) (is-gt-cmp op)
               (FloatTerm u) (FloatTerm r) (< (min-stage r) (min-stage u))
               (= bu (bounds u)) (is-nonnegative bu)
               (= br (bounds r)) (is-finite br) (is-may-be-negative br))
              ((let r2 (Binary $Multiply r r)) (New r2)
               (let nonneg (Binary $GreaterEqual r $zero)) (New nonneg)
               (let lhs (Choose nonneg r2 $missing)) (New lhs)
               (CheckSqCmp n op lhs u r2)) :ruleset explore)
        (rule ((= n (Binary op r (Unary $Sqrt u))) (is-lt-cmp op)
               (FloatTerm u) (FloatTerm r) (< (min-stage r) (min-stage u))
               (= bu (bounds u)) (is-nonnegative bu)
               (= br (bounds r)) (is-finite br) (is-may-be-negative br))
              ((let r2 (Binary $Multiply r r)) (New r2)
               (let nonneg (Binary $GreaterEqual r $zero)) (New nonneg)
               (let lhs (Choose nonneg r2 $neg_one)) (New lhs)
               (CheckSqCmp n op lhs u r2)) :ruleset explore)

        // Lift `if cond { body } else { zero/black }` out of Sum/Max fold bodies into the fold
        // filter so tile-based spatial culling (`I::Disk`), guards, and compaction apply.
        (rule ((= n (Fold $Sum j (Choose c a $black) $none d)))
              ((let r (Fold $Sum j a c d)) (New r) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Sum j (Choose c $black b) $none d)))
              ((let nc (Unary $Not c)) (New nc)
               (let r (Fold $Sum j b nc d)) (New r) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Sum j (Choose c a $zero) $none d)))
              ((let r (Fold $Sum j a c d)) (New r) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Sum j (Choose c $zero b) $none d)))
              ((let nc (Unary $Not c)) (New nc)
               (let r (Fold $Sum j b nc d)) (New r) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Max j (Choose c a $black) $none $none)) (ColorTerm a))
              ((let r (Fold $Max j a c $none)) (New r) (Candidate n r 0)) :ruleset explore)
        (rule ((= n (Fold $Max j (Choose c $black b) $none $none)) (ColorTerm b))
              ((let nc (Unary $Not c)) (New nc)
               (let r (Fold $Max j b nc $none)) (New r) (Candidate n r 0)) :ruleset explore)

        // Pure boolean ring-to-squared-disk rewrites for `abs(sqrt(u) - c) <= w`
        // (all `c, w >= 0`) and `abs(sqrt(u) - c) < w` (when `w <= c`).
        // Eliminates `sqrt`, `abs`, and `subtract` everywhere (Shockwave, Ball,
        // LlmRingParticles) and exposes `u < (c + w)^2` to trailing-filter `I::Disk`.
        (rule ((= n (Binary $LessEqual (Unary $Abs (Binary $Subtract (Unary $Sqrt u) c)) w))
               (< (min-stage c) 4) (< (min-stage w) 4)
               (= bu (bounds u)) (is-nonnegative bu)
               (= bc (bounds c)) (is-finite bc) (is-nonnegative bc)
               (= bw (bounds w)) (is-finite bw) (is-nonnegative bw))
              ((let hi (Binary $Add c w)) (New hi)
               (let hi2 (Binary $Multiply hi hi)) (New hi2)
               (let diff (Binary $Subtract c w)) (New diff)
               (let lo (Binary $Max $zero diff)) (New lo)
               (let lo2 (Binary $Multiply lo lo)) (New lo2)
               (let outer (Binary $LessEqual u hi2)) (New outer)
               (let inner (Binary $GreaterEqual u lo2)) (New inner)
               (let r (Choose outer inner $no)) (New r)
               (CheckDiskBound n hi2 r)) :ruleset explore)
        (rule ((= n (Binary $Less (Unary $Abs (Binary $Subtract (Unary $Sqrt u) c)) w))
               (< (min-stage c) 4) (< (min-stage w) 4)
               (= bu (bounds u)) (is-nonnegative bu)
               (= bc (bounds c)) (is-finite bc) (is-nonnegative bc)
               (= bw (bounds w)) (is-finite bw) (is-nonnegative bw)
               (is-entirely-le bw bc))
              ((let hi (Binary $Add c w)) (New hi)
               (let hi2 (Binary $Multiply hi hi)) (New hi2)
               (let lo (Binary $Subtract c w)) (New lo)
               (let lo2 (Binary $Multiply lo lo)) (New lo2)
               (let outer (Binary $Less u hi2)) (New outer)
               (let inner (Binary $Greater u lo2)) (New inner)
               (let r (Choose outer inner $no)) (New r)
               (CheckDiskBound n hi2 r)) :ruleset explore)

        // Swapped-coordinate symmetry in symmetric `abs(a) <= r && abs(b) <= r` guards
        // (e.g., Snowflakes' `Three` orientation swap before the box test).
        (rule ((= n (Choose (Binary $LessEqual (Unary $Abs (Choose s b a)) r)
                            (Choose (Binary $LessEqual (Unary $Abs (Choose s a b)) r) rest $no)
                            $no))
               (FloatTerm a) (FloatTerm b) (FloatTerm r) (< (min-stage s) 4))
              ((let aa (Unary $Abs a)) (New aa)
               (let ab (Unary $Abs b)) (New ab)
               (let ca (Binary $LessEqual aa r)) (New ca)
               (let cb (Binary $LessEqual ab r)) (New cb)
               (let inner (Choose cb rest $no)) (New inner)
               (let res (Choose ca inner $no)) (New res)
               (Candidate n res 0)) :ruleset explore)

        // Box-to-disk outer spatial bound on reductions (`Sum`, `Min`, `Max`, `First`, `Last`):
        // `abs(x - cx) <= rx && abs(y - cy) <= ry && rest` implies
        // `(x - cx)^2 + (y - cy)^2 <= rx^2 + ry^2`, unlocking `I::Disk` tile culling.
        (rule ((= n (Fold op j body f d)) (is-disk-reducer op)
               (= f (Choose (Binary $LessEqual (Unary $Abs dx) rx)
                            (Choose (Binary $LessEqual (Unary $Abs dy) ry) rest $no)
                            $no))
               (= dx (Binary $Subtract x cx)) (= dy (Binary $Subtract y cy))
               (= 4 (min-stage x)) (= 4 (min-stage y))
               (< (min-stage cx) 4) (< (min-stage cy) 4)
               (< (min-stage rx) 4) (< (min-stage ry) 4)
               (= brx (bounds rx)) (is-finite brx) (is-nonnegative brx)
               (= bry (bounds ry)) (is-finite bry) (is-nonnegative bry))
              ((let dx2 (Binary $Multiply dx dx)) (New dx2)
               (let dy2 (Binary $Multiply dy dy)) (New dy2)
               (let d2 (Binary $Add dx2 dy2)) (New d2)
               (let rx2 (Binary $Multiply rx rx)) (New rx2)
               (let ry2 (Binary $Multiply ry ry)) (New ry2)
               (let r2 (Binary $Add rx2 ry2)) (New r2)
               (let disk (Binary $LessEqual d2 r2)) (New disk)
               (let outer (Choose disk f $no)) (New outer)
               (let r (Fold op j body outer d)) (New r)
               (CheckDiskBound n r2 r)) :ruleset explore)
        (rule ((= n (Fold op j body (Choose g f $no) d)) (is-disk-reducer op)
               (< (min-stage g) 4)
               (= f (Choose (Binary $LessEqual (Unary $Abs dx) rx)
                            (Choose (Binary $LessEqual (Unary $Abs dy) ry) rest $no)
                            $no))
               (= dx (Binary $Subtract x cx)) (= dy (Binary $Subtract y cy))
               (= 4 (min-stage x)) (= 4 (min-stage y))
               (< (min-stage cx) 4) (< (min-stage cy) 4)
               (< (min-stage rx) 4) (< (min-stage ry) 4)
               (= brx (bounds rx)) (is-finite brx) (is-nonnegative brx)
               (= bry (bounds ry)) (is-finite bry) (is-nonnegative bry))
              ((let dx2 (Binary $Multiply dx dx)) (New dx2)
               (let dy2 (Binary $Multiply dy dy)) (New dy2)
               (let d2 (Binary $Add dx2 dy2)) (New d2)
               (let rx2 (Binary $Multiply rx rx)) (New rx2)
               (let ry2 (Binary $Multiply ry ry)) (New ry2)
               (let r2 (Binary $Add rx2 ry2)) (New r2)
               (let disk (Binary $LessEqual d2 r2)) (New disk)
               (let inner (Choose disk f $no)) (New inner)
               (let outer (Choose g inner $no)) (New outer)
               (let r (Fold op j body outer d)) (New r)
               (CheckDiskBound n r2 r)) :ruleset explore)

        // Factor loop-invariant multipliers and divisors out of Sum folds.
        (rule ((= n (Binary $Multiply a (Binary $Divide b c)))
               (ColorTerm a) (FloatTerm b) (FloatTerm c) (!= b $one))
              ((let prod (Binary $Multiply a b)) (New prod)
               (let r (Binary $Divide prod c)) (New r)
               (Candidate n r 3)) :ruleset explore)
        (rule ((= n (Fold $Sum j (Binary $Divide b d) f s))
               (FoldInvariant d j) (NonEmptyFold n) (ColorTerm b) (FloatTerm d))
              ((let inner (Fold $Sum j b f s)) (New inner)
               (let r (Binary $Divide inner d)) (New r)
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Fold $Sum j (Binary $Divide b d) f s))
               (FoldInvariant d j) (NonEmptyFold n) (FloatTerm b) (FloatTerm d))
              ((let inner (Fold $Sum j b f s)) (New inner)
               (let r (Binary $Divide inner d)) (New r)
               (Candidate n r 1)) :ruleset explore)
        (rule ((= n (Fold $Sum j body f $zero)) (FiniteFactor body a b)
               (FoldInvariant a j) (FloatTerm a) (FloatTerm b)
               (= ba (bounds a)) (is-finite ba))
              ((let inner (Fold $Sum j b f $zero)) (New inner)
               (CheckScale n a inner)) :ruleset explore)
        (rule ((= n (Fold $Sum j body f $black)) (FiniteFactor body a b)
               (FoldInvariant a j) (ColorTerm a) (FloatTerm b)
               (= ba (bounds a)) (is-finite ba))
              ((let inner (Fold $Sum j b f $zero)) (New inner)
               (CheckScale n a inner)) :ruleset explore)
        (rule ((= n (Fold $Sum j body f $black)) (FiniteFactor body a b)
               (FoldInvariant a j) (FloatTerm a) (ColorTerm b)
               (= ba (bounds a)) (is-finite ba))
              ((let inner (Fold $Sum j b f $black)) (New inner)
               (CheckScale n a inner)) :ruleset explore)
    )
);
