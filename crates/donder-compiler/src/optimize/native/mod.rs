//! A lexical body is a root of sort Term in an egglog database. Its
//! signature is the calling convention shared with the checked language.
mod bounds;
mod data;

pub(crate) use bounds::Band;
pub(crate) use bounds::Interval;
mod search;
mod strip;
mod surface;
mod symbol;
pub(crate) use search::solve;
pub(crate) use strip::alternatives;
pub(crate) mod traverse;
use crate::equations::{Schema, checked};
pub(crate) use data::{Datum, Ty};
use donder_language::ir::{Domain, Param};
use donder_language::values::Type;
use egglog::Value;
use egglog::prelude::*;
use egglog::sort::{SetContainer, VecContainer};
pub(crate) use surface::lower;
pub(crate) use symbol::{Name, code};
pub(crate) use traverse::{normalize, normalize_all};
pub(crate) type Term = Value;

pub(crate) fn initialize() -> EGraph {
    let mut eg = crate::equations::cost_engine();
    data::install(&mut eg);
    bounds::install(&mut eg);
    symbol::load(&mut eg, donder_language::ir::TERMS);
    symbol::load(&mut eg, include_str!("projections.egg"));
    symbol::load(&mut eg, include_str!("types.egg"));
    symbol::load(&mut eg, include_str!("bounds.egg"));
    symbol::load(&mut eg, include_str!("traverse.egg"));
    symbol::load(&mut eg, include_str!("legal.egg"));
    symbol::load(&mut eg, include_str!("normalize.egg"));
    symbol::load(&mut eg, include_str!("comparisons.egg"));
    symbol::load(&mut eg, include_str!("reductions.egg"));
    symbol::load(&mut eg, include_str!("classes.egg"));
    symbol::load(&mut eg, include_str!("prices.egg"));
    symbol::load(&mut eg, include_str!("equivalences.egg"));
    symbol::load(&mut eg, include_str!("affine.egg"));
    symbol::load(&mut eg, include_str!("application.egg"));
    symbol::load(&mut eg, include_str!("resources.egg"));
    symbol::load(&mut eg, include_str!("values.egg"));
    symbol::load(&mut eg, include_str!("prepare.egg"));
    symbol::load(&mut eg, include_str!("loops.egg"));
    symbol::load(&mut eg, include_str!("stencil.egg"));
    symbol::load(&mut eg, include_str!("link.egg"));
    symbol::load(&mut eg, include_str!("specialize.egg"));
    symbol::load(&mut eg, include_str!("strip.egg"));
    symbol::load(&mut eg, include_str!("envelope.egg"));
    symbol::load(&mut eg, include_str!("support.egg"));
    symbol::load(&mut eg, include_str!("finite.egg"));
    symbol::load(&mut eg, include_str!("cull.egg"));
    eg
}

thread_local! {
    static FUNCTIONS:Schema<EGraph>=const { Schema::new(64, initialize) };
}

pub(crate) fn fresh() -> EGraph {
    FUNCTIONS.with(Schema::instance)
}

pub(crate) fn saturate(eg: &mut EGraph, rules: &str) {
    while checked(eg.step_rules(rules)).updated {}
}
pub(crate) fn analyze(eg: &mut EGraph) {
    saturate(eg, "describe");
    saturate(eg, "types");
    saturate(eg, "ranges");
}

pub(crate) fn signature(
    db: &mut FullState<'_, '_>,
    env: i64,
    params: &[Param],
) -> Result<(), egglog::Error> {
    for (i, p) in params.iter().enumerate() {
        let ty = db.base_to_value(Ty(p.ty.clone()));
        let band = Band::Scalar(
            p.range
                .map_or(Interval::ANY, |(a, b)| Interval::new(a, b, false)),
        );
        db.set("param-bounds", (env, i as i64), db.base_to_value(band))?;
        db.set("param-type", (env, i as i64), ty)?;
        db.set("param-domain", (env, i as i64), i64::from(p.domain.bits()))?;
    }
    Ok(())
}
pub(crate) fn vector(db: &mut FullState<'_, '_>, args: impl IntoIterator<Item = Term>) -> Value {
    db.container_to_value(VecContainer {
        do_rebuild: true,
        data: args.into_iter().collect(),
    })
}
pub(crate) fn get(eg: &EGraph, name: &str, t: Term) -> Value {
    checked(eg.read(|db| db.lookup(name, (t,))))
        .unwrap_or_else(|| unreachable!("missing {name} on term {t:?}"))
}
pub(crate) fn read<B: egglog::BaseValue>(eg: &EGraph, name: &str, t: Term) -> B {
    eg.value_to_base(get(eg, name, t))
}
pub(crate) fn form(eg: &EGraph, t: Term) -> Name {
    Name::at(read(eg, "form", t))
}
pub(crate) fn tag(eg: &EGraph, t: Term) -> Name {
    Name::at(read(eg, "tag", t))
}
pub(crate) fn operands(eg: &EGraph, t: Term) -> Vec<Term> {
    let v = get(eg, "args", t);
    eg.value_to_container::<VecContainer>(v)
        .unwrap_or_else(|| unreachable!("not an operand list"))
        .data
        .clone()
}
pub(crate) fn indices(eg: &EGraph, t: Term) -> std::collections::BTreeSet<Term> {
    get_set(eg, "free", t)
}
pub(crate) fn get_set(eg: &EGraph, name: &str, t: Term) -> std::collections::BTreeSet<Term> {
    let v = get(eg, name, t);
    eg.value_to_container::<SetContainer>(v)
        .unwrap_or_else(|| unreachable!("not a binder set"))
        .data
        .clone()
}
pub(crate) fn ty(eg: &EGraph, t: Term) -> Type {
    read::<Ty>(eg, "ty", t).0
}
pub(crate) fn domain(eg: &EGraph, t: Term) -> Domain {
    Domain::from_bits(read::<i64>(eg, "domain", t) as u8)
}
pub(crate) fn interval(eg: &EGraph, t: Term) -> Interval {
    read::<Band>(eg, "bounds", t).whole()
}

/// A traversal order only. Operation, type, scope and dependency data
/// are always retrieved from the native constructor tables.
pub(crate) fn reachable(eg: &EGraph, root: Term) -> Vec<Term> {
    let mut stack = vec![(root, false)];
    let mut seen = std::collections::HashSet::new();
    let mut order = Vec::new();
    while let Some((n, done)) = stack.pop() {
        if done {
            order.push(n)
        } else if seen.insert(n) {
            stack.push((n, true));
            stack.extend(operands(eg, n).into_iter().rev().map(|x| (x, false)));
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalization_interns_both_operand_orders() {
        let mut db = fresh();
        let (x, left, right) = db
            .update(|mut g| {
                let x = g.add("Context", (code(Name::PixelIndex),))?;
                let v = g.base_to_value(Datum::new(donder_language::values::Value::Int(0)));
                let zero = g.add("Const", (v,))?;
                Ok((
                    x,
                    g.add("Binary", (code(Name::Add), zero, x))?,
                    g.add("Binary", (code(Name::Add), x, zero))?,
                ))
            })
            .unwrap();
        assert_ne!(x, left);
        assert_ne!(left, right);
        assert_eq!(normalize_all(&mut db, &[left, right], false), [left, right]);
        assert_eq!(normalize_all(&mut db, &[left, right], true), [x, x]);
        let p = db.update(|mut g| g.add("Normal", (true,))).unwrap();
        for t in [left, right] {
            assert_eq!(db.read(|g| g.lookup("mapped", (p, t))).unwrap(), Some(x));
        }
        assert_eq!(db.get_size("Binary"), 2);
    }
}
