//! A closed Execute term. The annotations fix placement, sharing, masks,
//! kernels and iteration domains before any resource judgment runs.
use super::{LowerError, facts::Facts};
use crate::vm::Selection;
use crate::vm::cost::function::Cost;
use donder_language::ir::Node;
use donder_language::{Shared, vm::Program};
use std::sync::OnceLock;

pub(crate) struct Choice {
    pub(crate) graph: Shared<Selection>,
    pub(crate) root: Node,
    pub(crate) facts: Facts,
    pub(crate) demand: OnceLock<Result<Cost, LowerError>>,
    simple_score: OnceLock<u128>,
    pub(crate) encoded: OnceLock<Shared<Program>>,
}

impl Choice {
    pub(crate) fn new(graph: Shared<Selection>, root: Node, facts: Facts) -> Self {
        Self {
            graph,
            root,
            facts,
            demand: OnceLock::new(),
            encoded: OnceLock::new(),
            simple_score: OnceLock::new(),
        }
    }
    /// Coarse additive cost of the scheduled semantic DAG. Each reachable node
    /// is counted once; no timeline, geometry or exact work inference.
    pub(crate) fn simple_score(&self) -> u128 {
        *self.simple_score.get_or_init(|| {
            donder_language::ir::reachable(&self.graph, self.root)
                .into_iter()
                .map(|n| u128::from(self.graph.annotation(n).weight))
                .sum()
        })
    }
    pub(crate) fn execution(&self) -> crate::vm::Execution {
        self.facts.execution
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.root == other.root
            && self.execution() == other.execution()
            && self.graph.same_structure(&other.graph)
    }

    /// Offer the cheapest admissible sibling when it improves the score.
    /// Equal scores retain the existing scheduled witness.
    pub(crate) fn sibling(choices: &[Shared<Choice>]) -> Option<usize> {
        let first = choices.first()?;
        // Different literal placements of the same body have identical
        // scores. Keep them in the generic schedule, with a single bid
        // for that expression when ordering substitutions.
        let candidates = choices
            .iter()
            .enumerate()
            .filter(|(i, term)| {
                *i == 0
                    || ((first.root != term.root || !Shared::ptr_eq(&first.graph, &term.graph))
                        && term.infer().is_ok())
            })
            .map(|(i, term)| (i, term.simple_score()));
        crate::equations::minimum(candidates).filter(|&i| i != 0)
    }
}
