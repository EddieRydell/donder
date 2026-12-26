//! Values at the boundary with the checked language. None of these
//! base sorts can point to expressions, binders or an e-class.
use super::symbol::{Alphabet, Name, code};
use crate::equations::Native;
use donder_language::values::Value as Lit;
use donder_language::{
    ir::{Binary, Constant, Context, Quaternary, Reducer, Ternary, Unary},
    scalar,
    values::{Type, Value},
};
use egglog::{EGraph, add_primitive, prelude::*, sort::F};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Ty(pub Type);
impl egglog::BaseValue for Ty {}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Datum(pub Constant);
impl egglog::BaseValue for Datum {}

impl Datum {
    pub(crate) fn new(value: Value) -> Self {
        Self(Constant {
            ty: scalar::value_type(&value),
            value,
        })
    }
    pub(crate) fn typed(value: Value, ty: Type) -> Self {
        Self(Constant {
            ty,
            value: scalar::numeric(value),
        })
    }
    pub(super) fn arm(&self) -> Option<i64> {
        let (Type::Enum(names), Lit::Enum(n)) = (&self.0.ty, &self.0.value) else {
            return None;
        };
        names.iter().position(|x| x == n).map(|i| i as i64)
    }
    pub(crate) fn val(&self) -> &Value {
        &self.0.value
    }
}

pub(super) fn install(eg: &mut EGraph) {
    Native::<Ty>::new("Ty").register(eg);
    Native::<Datum>::new("Datum").register(eg);
    install_primitives(eg);
}

pub(super) fn install_primitives(eg: &mut EGraph) {
    // Expose the external point and stop tables. Classification, bounds
    // and query replacement belong to the native resource rules.
    add_primitive!(eg, "curve-size" = |a: Datum| -?> i64 {
        match a.val() { Lit::Curve(c) => Some(c.points.len() as i64), _ => None }
    });
    add_primitive!(eg, "stop-count" = |a: Datum| -?> i64 {
        match a.val() { Lit::Gradient(g) => Some(g.stops.len() as i64), _ => None }
    });
    add_primitive!(eg, "position-at" = |a: Datum, i:i64| -?> Datum {
        match a.val() {
            Lit::Curve(c) => c.points.get(i as usize).map(|p| Datum::new(Lit::Float(p.position))),
            Lit::Gradient(g) => g.stops.get(i as usize).map(|s| Datum::new(Lit::Float(s.position))),
            _ => None
        }
    });
    add_primitive!(eg, "sample-at" = |a: Datum, i:i64| -?> Datum {
        match a.val() {
            Lit::Curve(c) => c.points.get(i as usize).map(|p| Datum::new(Lit::Float(p.value))),
            Lit::Gradient(g) => g.stops.get(i as usize).map(|s| Datum::new(Lit::Color(s.color))),
            _ => None
        }
    });

    add_primitive!(eg, "int-ty" = || -> Ty { Ty(Type::Int) });
    add_primitive!(eg, "float-ty" = || -> Ty { Ty(Type::Float) });
    add_primitive!(eg, "bool-ty" = || -> Ty { Ty(Type::Bool) });
    add_primitive!(eg, "color-ty" = || -> Ty { Ty(Type::Color) });
    add_primitive!(eg, "void-ty" = || -> Ty { Ty(Type::Void) });
    add_primitive!(eg, "array-ty" = |t: Ty| -> Ty { Ty(Type::array(t.0)) });
    add_primitive!(eg, "literal-type" = |v: Datum| -> Ty { Ty(v.0.ty) });
    add_primitive!(
        eg,
        "type-name" = |t: Ty| -> i64 {
            code(match t.0 {
                Type::Int => Name::Int,
                Type::Float => Name::Float,
                Type::Color => Name::Color,
                Type::Bool => Name::Bool,
                Type::Enum(_) => Name::Enum,
                _ => Name::Other,
            })
        }
    );

    add_primitive!(
        eg,
        "integer" = |n: i64| -> Datum { Datum::new(Lit::Int(n as i32)) }
    );
    add_primitive!(
        eg,
        "float" = |n: i64| -> Datum { Datum::new(Lit::Float(n as f32)) }
    );
    add_primitive!(
        eg,
        "truth" = |b: bool| -> Datum { Datum::new(Lit::Bool(b)) }
    );
    add_primitive!(eg, "half" = || -> Datum { Datum::new(Lit::Float(0.5)) });
    add_primitive!(
        eg,
        "missing" = || -> Datum { Datum::new(Lit::Float(f32::NAN)) }
    );
    add_primitive!(
        eg,
        "black" = || -> Datum { Datum::new(Lit::Color(donder_language::values::Color::BLACK)) }
    );
    add_primitive!(
        eg,
        "pi" = || -> Datum { Datum::new(Lit::Float(std::f32::consts::PI)) }
    );
    add_primitive!(
        eg,
        "exp-cutoff" =
            || -> Datum { Datum::new(Lit::Float(1.0 - donder_language::sampling::EXP_ZERO)) }
    );
    add_primitive!(eg,"enum-index"=|x:Datum| -?> i64 { x.arm() });
    add_primitive!(eg,"item-index"=|x:Datum,n:i64| -?> i64 {
        scalar::as_int(x.val()).map(|i|donder_language::sampling::clamp_array_index(i,n as usize) as i64)
    });
    add_primitive!(
        eg,
        "default-value" = |a: Ty| -> Datum { Datum::typed(a.0.default_value(), a.0) }
    );
    add_primitive!(eg,"eval-unary"=|op:i64,a:Datum,t:Ty| -?> Datum {
        scalar::unary(Name::at(op).into(),a.val()).map(|x|Datum::typed(x,t.0))
    });
    add_primitive!(eg,"eval-binary"=|op:i64,a:Datum,b:Datum,t:Ty| -?> Datum {
        scalar::binary(Name::at(op).into(),a.val(),b.val(),&t.0).map(|x|Datum::typed(x,t.0))
    });
    add_primitive!(eg,"eval-ternary"=|op:i64,a:Datum,b:Datum,c:Datum,t:Ty| -?> Datum {
        scalar::ternary(Name::at(op).into(),a.val(),b.val(),c.val()).map(|x|Datum::typed(x,t.0))
    });
    add_primitive!(eg,"float-value"=|a:Datum| -?> F {
        scalar::as_float(a.val()).filter(|x| !x.is_nan()).map(|x| F::new(f64::from(x).into()))
    });
    add_primitive!(
        eg,
        "to-single" = |x: F| -> F { F::new(f64::from(x.0.0 as f32).into()) }
    );
    add_primitive!(eg, "ceil-int"=|x:Datum| -?> i64 {
        match x.val(){
            Lit::Int(i)=>Some(i64::from(*i)),
            Lit::Float(n) if n.is_finite()=>Some(i64::from(n.ceil() as i32)),
            _=>None,
        }
    });
    add_primitive!(eg, "integer-value"=|x:Datum| -?> i64 { scalar::as_int(x.val()).map(i64::from) });
    add_primitive!(eg, "boolean-value"=|x:Datum| -?> bool { scalar::as_bool(x.val()) });
    add_primitive!(eg, "void-value" = || -> Datum { Datum::new(Lit::Void) });
    add_primitive!(eg, "eval-image"=|a:Datum,b:Datum,c:Datum,d:Datum| -?> Datum {
        sample(a.val(),b.val(),c.val(),d.val())
    });
    add_primitive!(
        eg,
        "empty-items" = |ty: Ty| -> Datum { Datum::typed(Lit::Array(Vec::new().into()), ty.0) }
    );
    add_primitive!(eg, "push-item"=|a:Datum,b:Datum| -?> Datum { append(a,b) });
    add_primitive!(eg, "last-item"=|a:Datum| -?> Datum { last(a) });
    add_primitive!(
        eg,
        "element-type" = |t: Ty| -> Ty { Ty(t.0.element_type()) }
    );
}

/// Publish the language's static declarations before the first expression.
/// No signature function is called on a semantic term or an e-class.
pub(super) fn signatures(eg: &mut EGraph) {
    use scalar::ScalarOutput;
    crate::equations::checked(eg.update(|mut db| {
        for &op in Context::VALUES {
            db.add(
                "Builtin",
                (
                    code(op),
                    db.base_to_value(Ty(op.ty())),
                    i64::from(op.domain().bits()),
                ),
            )?;
        }
        macro_rules! declare {
            ($ty:ident) => {
                for &op in $ty::VALUES {
                    match op.output() {
                        ScalarOutput::First => db.add("ReturnsFirst", (code(op),))?,
                        ScalarOutput::Element => db.add("ReturnsElement", (code(op),))?,
                        ScalarOutput::Fixed(t) => {
                            db.add("Returns", (code(op), db.base_to_value(Ty(t))))?
                        }
                    };
                }
            };
        }
        declare!(Unary);
        declare!(Binary);
        declare!(Ternary);
        declare!(Quaternary);
        for &op in Reducer::VALUES {
            for ty in [Type::Int, Type::Bool, Type::Float, Type::Color] {
                if let Some(value) = scalar::reduce_identity(op, &ty) {
                    db.set(
                        "identity",
                        (code(op), db.base_to_value(Ty(ty))),
                        db.base_to_value(Datum::new(value)),
                    )?;
                }
            }
        }
        Ok(())
    }));
}

pub(crate) fn sample(a: &Lit, b: &Lit, c: &Lit, d: &Lit) -> Option<Datum> {
    use donder_language::sampling;
    let (i, x, y) = (
        scalar::as_int(b)?,
        scalar::as_float(c)?,
        scalar::as_float(d)?,
    );
    Some(Datum::new(scalar::numeric(match a {
        Lit::Image(p) => Lit::Color(sampling::image_color(&p.view(), i, x, y)),
        Lit::Font(p) => Lit::Float(sampling::glyph_coverage(&p.view(), i, x, y)),
        _ => return None,
    })))
}
fn append(list: Datum, v: Datum) -> Option<Datum> {
    let Lit::Array(xs) = list.0.value else {
        return None;
    };
    let mut ys = xs.to_vec();
    ys.push(v.0.value);
    Some(Datum::typed(Lit::Array(ys.into()), list.0.ty))
}
fn last(list: Datum) -> Option<Datum> {
    let (Lit::Array(xs), Type::Array(t)) = (list.0.value, list.0.ty) else {
        return None;
    };
    Some(Datum::typed(xs.last()?.clone(), t.as_ref().clone()))
}
