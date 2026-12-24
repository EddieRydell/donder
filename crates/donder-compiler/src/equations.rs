//! Shared encoding for typed witnesses in scoped and whole-show equations.
use egglog::Value;
use egglog::prelude::*;
use egglog::sort::Z;

/// A native base sort used by the optimizer. Debug reconstruction only
/// labels the value. Candidate selection reads typed table entries directly.
#[derive(Debug)]
pub(crate) struct Native<T>(&'static str, std::marker::PhantomData<T>);

impl<T: egglog::BaseValue> Native<T> {
    pub(crate) const fn new(name: &'static str) -> Self {
        Self(name, std::marker::PhantomData)
    }
    pub(crate) fn register(self, eg: &mut EGraph) {
        add_base_sort(eg, self, egglog::span!())
            .unwrap_or_else(|e| unreachable!("compiler sort: {e}"));
    }
}
impl<T: egglog::BaseValue> BaseSort for Native<T> {
    type Base = T;
    fn name(&self) -> &str {
        self.0
    }
    fn reconstruct_termdag(
        &self,
        values: &egglog::sort::BaseValues,
        value: Value,
        dag: &mut egglog::TermDag,
    ) -> egglog::TermId {
        dag.app(format!("{:?}", values.unwrap::<T>(value)), vec![])
    }
}

// Egglog 3.0 clones share the notification list and literal tables.
// Never share a compiled database between workers. Clearing relations
// cannot evict interned numbers, so retire even the empty parent after
// a bounded number of uses. No program or result is cached here.
pub(crate) struct Schema<T> {
    empty: std::cell::Cell<Option<(T, usize)>>,
    build: fn() -> T,
    uses: usize,
}

impl<T: Clone> Schema<T> {
    pub(crate) const fn new(uses: usize, build: fn() -> T) -> Self {
        Self {
            empty: std::cell::Cell::new(None),
            build,
            uses,
        }
    }
    pub(crate) fn instance(&self) -> T {
        let (empty, left) = self
            .empty
            .take()
            .unwrap_or_else(|| ((self.build)(), self.uses));
        if left == 1 {
            return empty;
        }
        let fresh = empty.clone();
        self.empty.set(Some((empty, left - 1)));
        fresh
    }
}

thread_local! {
    static SHOW: Schema<EGraph> = const { Schema::new(512, || {
        let mut eg = cost_engine();
        schema(&mut eg, include_str!("optimize/show.egg"));
        prime(&mut eg, &["show", "price"]);
        eg
    }) };
    static COSTS: Schema<EGraph> = const { Schema::new(4096, cost_engine) };
}

pub(crate) fn show_engine() -> EGraph {
    SHOW.with(Schema::instance)
}

/// A bid compares the full additive price before the witness number.
/// Children contribute only their price, never their tie breaker.
#[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
struct Bid(Z, i64);
impl egglog::BaseValue for Bid {}

pub(crate) fn cost_engine() -> EGraph {
    let mut engine = EGraph::new(1);
    Native::<Bid>::new("Bid").register(&mut engine);
    egglog::add_primitive!(
        &mut engine,
        "bid" = |cost: Z, witness: i64| -> Bid { Bid(cost, witness) }
    );
    egglog::add_primitive!(&mut engine, "amount" = |value: Bid| -> Z { value.0 });
    egglog::add_primitive!(&mut engine, "min" = |a: Bid, b: Bid| -> Bid { a.min(b) });
    schema(&mut engine, include_str!("optimize/term.egg"));
    schema(&mut engine, include_str!("optimize/extract.egg"));
    prime(&mut engine, &["price"]);
    engine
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

pub(crate) fn price(
    state: &mut FullState<'_, '_>,
    witness: Option<usize>,
    class: Value,
    operands: impl DoubleEndedIterator<Item = Value>,
    weight: u128,
) -> Result<(), egglog::Error> {
    // Internal sums have no selectable witness of their own.
    let witness = witness.map_or(-1, |i| i as i64);
    let mut operands = operands.rev();
    let Some(mut a) = operands.next() else {
        let bid = state.base_to_value(Bid(Z::new(weight.into()), witness));
        return state.set("best", (class,), bid);
    };
    let Some(mut b) = operands.next() else {
        state.add("PricedOne", (witness, class, a, Z::new(weight.into())))?;
        return Ok(());
    };
    for child in operands {
        a = state.add("SumCost", (a, b))?;
        b = child;
    }
    state.add("Priced", (witness, class, a, b, Z::new(weight.into())))?;
    Ok(())
}

pub(crate) fn select(engine: &mut EGraph, mut visit: impl FnMut(Value, usize, Option<u128>)) {
    while checked(engine.step_rules("price")).updated {}
    checked(engine.function_entries("best", |row| {
        let Bid(amount, index) = engine.value_to_base(row.output);
        if let Ok(id) = usize::try_from(index) {
            visit(row.inputs[0], id, u128::try_from(&*amount).ok());
        }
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
    let mut eg = COSTS.with(Schema::instance);
    let class = checked(eg.update(|mut db| {
        let class = db.add("Label", (0_i64,))?;
        for (id, weight) in std::iter::once(first).chain(choices) {
            price(&mut db, Some(id), class, std::iter::empty(), weight)?;
        }
        Ok(class)
    }));
    eg.read(|db| {
        let Some(value) = checked(db.lookup("best", (class,))) else {
            unreachable!("unpriced closed term")
        };
        let Bid(_, id) = db.value_to_base(value);
        Some(usize::try_from(id).unwrap_or_else(|_| unreachable!("invalid witness")))
    })
}

// These calls use built-in schemas and typed tables whose columns are fixed
// by this module and its callers. Failures indicate a compiler bug.
pub(crate) fn checked<T>(result: Result<T, egglog::Error>) -> T {
    result.unwrap_or_else(|error| unreachable!("invalid compiler equation: {error}"))
}
