//! Shared encoding for typed witnesses in whole-show congruence and transient search.
use egglog::Value;
use egglog::prelude::*;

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

/// Show tables have the lifetime of one builder, including all event,
/// placement and execution addresses.
pub(crate) fn install_show(eg: &mut EGraph) -> Vec<String> {
    let lexical = eg
        .get_function_names()
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
    schema(eg, donder_language::ir::SHOW);
    schema(eg, include_str!("optimize/show.egg"));
    #[cfg(test)]
    schema(eg, include_str!("optimize/signals.egg"));
    eg.get_function_names()
        .into_iter()
        .filter(|name| !lexical.contains(name))
        .collect()
}

pub(crate) fn fresh_show() -> (EGraph, Vec<String>) {
    thread_local! {
        static TEMPLATE: std::cell::OnceCell<(EGraph, Vec<String>)> =
            const { std::cell::OnceCell::new() };
    }
    TEMPLATE.with(|cell| {
        cell.get_or_init(|| {
            let mut eg = crate::optimize::native::build_show_base();
            let tables = install_show(&mut eg);
            (eg, tables)
        })
        .clone()
    })
}

pub(crate) fn step(eg: &mut EGraph, ruleset: &str) -> bool {
    checked(eg.step_rules(ruleset)).updated
}

pub(crate) fn saturate(eg: &mut EGraph, ruleset: &str) -> bool {
    let mut changed = false;
    while step(eg, ruleset) {
        changed = true;
    }
    changed
}

pub(crate) use crate::optimize::native::load as schema;

// These calls use built-in schemas and typed tables whose columns are fixed
// by this module and its callers. Failures indicate a compiler bug.
pub(crate) fn checked<T>(result: Result<T, egglog::Error>) -> T {
    result.unwrap_or_else(|error| unreachable!("invalid compiler equation: {error}"))
}
