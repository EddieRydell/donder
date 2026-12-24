//! Shared encoding for typed witnesses in scoped and whole-show equations.
use egglog::prelude::*;
use egglog::sort::Z;
use egglog::{RawValues, Value};

thread_local! {
    static TERMS: EGraph = {
        let mut engine = EGraph::default();
        schema(&mut engine, include_str!("optimize/term.egg"));
        engine
    };
    static COSTS: EGraph = {
        let mut engine = engine();
        schema(&mut engine, include_str!("optimize/extract.egg"));
        prime(&mut engine, &["price", "select-best"]);
        engine
    };
}

pub(crate) fn engine() -> EGraph {
    TERMS.with(Clone::clone)
}

pub(crate) fn cost_engine() -> EGraph {
    COSTS.with(Clone::clone)
}

pub(crate) fn schema(engine: &mut EGraph, source: &str) {
    checked(engine.parse_and_run_program(None, source));
}

/// Compile lazy query plans once, before cloning the empty database.
pub(crate) fn prime(engine: &mut EGraph, rulesets: &[&str]) {
    for ruleset in rulesets {
        assert!(
            !checked(engine.step_rules(ruleset)).updated,
            "a rule wrote to the empty compiler database"
        );
    }
}

pub(crate) fn arguments(
    state: &mut FullState<'_, '_>,
    children: impl DoubleEndedIterator<Item = Value>,
) -> Result<Value, egglog::Error> {
    let mut args = state.add("Nil", RawValues(vec![]))?;
    for child in children.rev() {
        args = state.add("Cons", (child, args))?;
    }
    Ok(args)
}

pub(crate) fn witnesses(engine: &EGraph, mut visit: impl FnMut(usize, Value)) {
    checked(engine.function_entries("witness", |row| {
        visit(
            engine.value_to_base::<i64>(row.inputs[0]) as usize,
            row.output,
        );
    }));
}

pub(crate) fn price(
    state: &mut FullState<'_, '_>,
    witness: usize,
    class: Value,
    operands: impl DoubleEndedIterator<Item = Value>,
    weight: u128,
) -> Result<(), egglog::Error> {
    let args = arguments(state, operands)?;
    state.add(
        "Priced",
        (witness as i64, class, args, Z::new(weight.into())),
    )?;
    Ok(())
}

pub(crate) fn select(engine: &mut EGraph, mut visit: impl FnMut(Value, usize)) {
    while checked(engine.step_rules("price")).updated {}
    checked(engine.step_rules("select-best"));
    checked(engine.function_entries("winner", |row| {
        visit(
            row.inputs[0],
            engine.value_to_base::<i64>(row.output) as usize,
        );
    }));
}

pub(crate) fn cost(engine: &EGraph, class: Value) -> Option<u128> {
    engine.read(|state| {
        let value = checked(state.lookup("best", (class,)))?;
        u128::try_from(&*engine.value_to_base::<Z>(value)).ok()
    })
}

// These calls use built-in schemas and typed tables whose columns are fixed
// by this module and its callers. Failures indicate a compiler bug.
pub(crate) fn checked<T>(result: Result<T, egglog::Error>) -> T {
    result.unwrap_or_else(|error| unreachable!("invalid compiler equation: {error}"))
}
