//! Shared encoding for typed witnesses in scoped and whole-show equations.
use egglog::prelude::*;
use egglog::sort::Z;
use egglog::{RawValues, Value};

// In egglog 3.0, Database clones share a NotificationList. A rebuild
// drains it. Create each worker's engines independently so a concurrent
// rebuild can never drain another worker's pending table updates.
thread_local! {
    static TERMS: EGraph = {
        let mut engine = EGraph::default();
        schema(&mut engine, include_str!("optimize/term.egg"));
        engine
    };
    static SHOW: EGraph = {
        let mut eg = TERMS.with(Clone::clone);
        schema(&mut eg, include_str!("optimize/show.egg"));
        prime(&mut eg, &["show"]);
        eg
    };
    static COSTS: EGraph = {
        let mut engine = TERMS.with(Clone::clone);
        schema(&mut engine, include_str!("optimize/extract.egg"));
        prime(&mut engine, &["price", "select-best"]);
        engine
    };
}

pub(crate) fn show_engine() -> EGraph {
    SHOW.with(Clone::clone)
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

/// Children of a congruence key live in a single vector. Rebuilding
/// updates every edge when any child's class is merged.
pub(crate) fn opaque(
    state: &mut FullState<'_, '_>,
    head: usize,
    data: Vec<Value>,
) -> Result<Value, egglog::Error> {
    let children = state.container_to_value(egglog::sort::VecContainer {
        do_rebuild: true,
        data,
    });
    state.add("Opaque", (head as i64, children))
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
    let mut operands = operands.rev();
    let zero = state.add("NoCost", RawValues(Vec::new()))?;
    let mut a = operands.next().unwrap_or(zero);
    let mut b = operands.next().unwrap_or(zero);
    for child in operands {
        a = state.add("SumCost", (a, b))?;
        b = child;
    }
    state.add(
        "Priced",
        (witness as i64, class, a, b, Z::new(weight.into())),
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

/// A closed implementation is a witness with no unpriced operands.
/// Use the same additive order and stable tie break as scoped extraction.
pub(crate) fn minimum(choices: impl Iterator<Item = (usize, u128)>) -> Option<usize> {
    let mut choices = choices.peekable();
    let first = choices.next()?;
    if choices.peek().is_none() {
        return Some(first.0);
    }
    let mut eg = cost_engine();
    checked(eg.update(|mut db| {
        let class = db.add("Label", (0_i64,))?;
        for (id, weight) in std::iter::once(first).chain(choices) {
            price(&mut db, id, class, std::iter::empty(), weight)?;
        }
        Ok(())
    }));
    let mut winner = None;
    select(&mut eg, |_, id| winner = Some(id));
    assert!(winner.is_some(), "unpriced closed term");
    winner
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
