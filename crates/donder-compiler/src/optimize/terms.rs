//! Each lexical environment has one egglog base table for the Ground sort.
//! Within that table the ordered operation is the entire key. References
//! between scopes must include the environment as well as the local node.
//! The VM and the rules borrow the same immutable operations and facts.
use crate::semantics::{
    Graph,
    interval::{self, Interval},
};
use donder_language::ir::{Binding, Builder, Op, Term};
use egglog::sort::BaseValues;
use std::sync::Arc;

pub(crate) type Scope = Builder<Ground>;

#[derive(Clone, Debug)]
pub(crate) struct Ground(Arc<Term<Interval>>);

impl std::ops::Deref for Ground {
    type Target = Term<Interval>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl PartialEq for Ground {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.op() == other.op()
    }
}
impl Eq for Ground {}
impl std::hash::Hash for Ground {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.op().hash(state);
    }
}
impl egglog::BaseValue for Ground {}

pub(crate) struct Terms(BaseValues);
impl Default for Terms {
    fn default() -> Self {
        let mut values = BaseValues::default();
        values.register_type::<Ground>();
        Self(values)
    }
}
impl Binding for Ground {
    type Store = Terms;
    type Annotation = Interval;
    fn intern(store: &Terms, op: Op) -> Self {
        let term = Ground(Arc::new(Term::new(op)));
        store.0.unwrap(store.0.get(term))
    }
    fn record(graph: &Graph, op: &Op) -> Interval {
        interval::recorded(graph, op)
    }
    fn max_span(start: Interval, end: Interval) -> u32 {
        start.iterations_to(end).max.ceil() as u32
    }
}
