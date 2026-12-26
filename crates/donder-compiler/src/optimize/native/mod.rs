//! Native value sorts, interval bounds, and transient batched equality
//! saturation (`search.egg`). All lexical analysis, normalization, binding,
//! and post-search passes live directly on [`crate::ir::Arena`].
mod bounds;
pub(crate) mod data;
pub(crate) mod search;
mod symbol;

pub(crate) use bounds::{Band, Interval};
pub(crate) use data::{Datum, Ty};
pub(crate) use symbol::{Name, code, load};

use crate::equations::checked;
use egglog::{EGraph, Value, prelude::*, sort::VecContainer};

pub(crate) type Term = Value;

const SHOW_BASE_SCHEMA: &str = r#"
(ruleset describe)
(function formals (Env) Formals :no-merge)
(rule ((= e (Local _ ps))) ((set (formals e) ps)) :ruleset describe)
(rule ((= e (Interface ps))) ((set (formals e) ps)) :ruleset describe)
"#;

/// Minimal base EGraph for whole-show congruence (`show.egg`): carries only the
/// `Term`/`Env` sorts and `formals` projection, with zero lexical AST rules.
pub(crate) fn build_show_base() -> EGraph {
    let mut eg = EGraph::new(1);
    data::install(&mut eg);
    bounds::install(&mut eg);
    symbol::load(&mut eg, donder_language::ir::TERMS);
    symbol::load(&mut eg, SHOW_BASE_SCHEMA);
    eg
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

#[cfg(test)]
pub(crate) fn form(eg: &EGraph, t: Term) -> Name {
    Name::at(read(eg, "form", t))
}

#[cfg(test)]
pub(crate) fn tag(eg: &EGraph, t: Term) -> Name {
    Name::at(read(eg, "tag", t))
}

#[cfg(test)]
pub(crate) fn operands(eg: &EGraph, t: Term) -> Vec<Term> {
    terms(eg, "args", t)
}

#[cfg(test)]
pub(crate) fn terms(eg: &EGraph, name: &str, t: Term) -> Vec<Term> {
    let v = get(eg, name, t);
    eg.value_to_container::<VecContainer>(v)
        .unwrap_or_else(|| unreachable!("not an operand list"))
        .data
        .clone()
}

#[cfg(test)]
pub(crate) fn saturate(eg: &mut EGraph, rules: &str) {
    crate::equations::saturate(eg, rules);
}

#[cfg(test)]
const TEST_LEXICAL_SCHEMA: &str = r#"
(let $black (Const (black)))
(let $one (Const (float 1)))
(function formals (Env) Formals :no-merge)
(rule ((= e (Local _ ps))) ((set (formals e) ps)) :ruleset describe)
(rule ((= e (Interface ps))) ((set (formals e) ps)) :ruleset describe)
(sort Pass)
(constructor Normal (bool) Pass)
(function mapped (Pass Term) Term :no-merge)
(relation Search (Term))
(function selected (Term) Term :no-merge)
"#;

#[cfg(test)]
pub(crate) fn fresh() -> EGraph {
    thread_local! {
        static TEMPLATE: std::cell::OnceCell<EGraph> = const { std::cell::OnceCell::new() };
    }
    TEMPLATE.with(|cell| {
        cell.get_or_init(|| {
            let mut eg = EGraph::new(1);
            data::install(&mut eg);
            bounds::install(&mut eg);
            symbol::load(&mut eg, donder_language::ir::TERMS);
            symbol::load(&mut eg, include_str!("projections.egg"));
            symbol::load(&mut eg, TEST_LEXICAL_SCHEMA);
            eg
        })
        .clone()
    })
}

#[cfg(test)]
pub(crate) fn run_compile(eg: &mut EGraph) {
    crate::equations::saturate(eg, "describe");
    search::run_pending(eg);
}

#[cfg(test)]
pub(crate) fn normalize(eg: &mut EGraph, t: Term, optimize: bool) -> Term {
    crate::equations::saturate(eg, "describe");
    let mut arena = crate::ir::Arena::new();
    let mut envs = crate::ir::bridge::EnvBridge::default();
    let mut import_memo = std::collections::HashMap::new();
    let id = crate::ir::bridge::import_term(eg, t, &mut arena, &mut envs, &mut import_memo);
    let norm = crate::ir::normalize::normalize(&mut arena, id, optimize);
    let out = checked(eg.update(|mut db| {
        let p = db.add("Normal", (optimize,))?;
        let mut export_memo = std::collections::HashMap::new();
        let out =
            crate::ir::bridge::export_term(&arena, norm, &mut envs, &mut db, &mut export_memo)?;
        db.set("mapped", (p, t), out)?;
        Ok(out)
    }));
    crate::equations::saturate(eg, "describe");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_selects_multiplication_for_a_square() {
        let mut eg = fresh();
        assert_eq!(eg.num_threads(), 1);
        let (power, product) = eg
            .update(|mut db| {
                let x = db.add("Context", (code(Name::PixelX),))?;
                let two = db.base_to_value(Datum::new(donder_language::values::Value::Float(2.)));
                let n = db.add("Const", (two,))?;
                Ok((
                    db.add("Binary", (code(Name::Power), x, n))?,
                    db.add("Binary", (code(Name::Multiply), x, x))?,
                ))
            })
            .unwrap();
        let root = normalize(&mut eg, power, true);
        assert_eq!(root, power);
        eg.update(|mut db| db.add("Search", (root,))).unwrap();
        run_compile(&mut eg);
        assert_eq!(get(&eg, "selected", root), product);
        assert_eq!(operands(&eg, power).len(), 2);
        assert_eq!(operands(&eg, product).len(), 2);
    }

    #[test]
    fn an_affine_identity_survives_a_discontinuous_consumer() {
        let mut eg = fresh();
        load(
            &mut eg,
            "(let $x (Unary $IntToFloat (Context $PixelIndex)))
             (let $sum (Binary $Add (Binary $Multiply $x (Const (float 2)))
                                    (Binary $Multiply $x (Const (float 3)))))
             (let $scaled (Binary $Multiply $x (Const (float 5))))
             (let $ratio (Binary $Divide $one $sum))
             (let $seeded (Unary $Rand $sum))
             (Search $ratio)
             (Search $seeded)",
        );
        run_compile(&mut eg);
        load(
            &mut eg,
            "(check (= (selected $ratio) (Binary $Divide $one $scaled)))
             (check (= (selected $seeded) (Unary $Rand $scaled)))",
        );
    }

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
        assert_eq!(
            [left, right].map(|t| normalize(&mut db, t, false)),
            [left, right]
        );
        assert_eq!([left, right].map(|t| normalize(&mut db, t, true)), [x, x]);
        let p = db.update(|mut g| g.add("Normal", (true,))).unwrap();
        for t in [left, right] {
            assert_eq!(db.read(|g| g.lookup("mapped", (p, t))).unwrap(), Some(x));
        }
        assert_eq!(db.get_size("Binary"), 2);
    }
}
