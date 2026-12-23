//! A closed Execute term. The annotations fix placement, sharing, masks,
//! kernels and iteration domains before any resource judgment runs.
use super::{LowerError, facts::Facts};
use crate::semantics::Graph;
use crate::vm::cost::function::Cost;
use donder_language::ir::Node;
use donder_language::{Shared, vm::Program};
use std::sync::OnceLock;

pub(crate) struct Choice {
    pub(crate) graph: Shared<Graph>,
    pub(crate) root: Node,
    pub(crate) facts: Facts,
    pub(crate) demand: OnceLock<Result<Cost, LowerError>>,
    simple_score: OnceLock<u128>,
    pub(crate) encoded: OnceLock<Shared<Program>>,
}

impl Choice {
    pub(crate) fn new(graph: Shared<Graph>, root: Node, facts: Facts) -> Self {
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
        *self.simple_score.get_or_init(|| donder_language::ir::reachable(&self.graph, self.root)
            .into_iter().map(|n| crate::optimize::node_weight(&self.graph, n)).sum())
    }
    pub(crate) fn execution(&self) -> crate::vm::Execution {
        self.facts.execution
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.root == other.root
            && self.execution() == other.execution()
            && self.graph.same_structure(&other.graph)
    }

    /// Prefer sharing expensive loop primitives when the bounded show
    /// search can only introduce one sibling. Tie order preserves masks.
    pub(crate) fn sibling(choices: &[Shared<Choice>]) -> Option<usize> {
        if crate::optimize::simple_extraction() {
            let base = choices.first()?.simple_score();
            return choices.iter().enumerate().skip(1)
                .filter(|(_, term)| term.simple_score() < base && term.infer().is_ok())
                .min_by_key(|(i, term)| (term.simple_score(), *i))
                .map(|(i, _)| i);
        }
        let count = |term: &Choice| {
            term.facts
                .nodes
                .iter()
                .filter(|&&n| {
                    let g = &term.graph;
                    g.domain(n).per_pixel()
                        && !g.loops_of(n).is_empty()
                        && super::premises::Terms::of(g, n).expensive
                })
                .count()
        };
        let shared = |term: &Choice| term.execution().keyed || term.execution().spatial;
        let baseline = count(choices.first()?);
        if baseline == 0 && !choices.iter().any(|c| shared(c)) {
            return None;
        }
        choices
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, term)| {
                let e = term.execution();
                // A disk already indexes the strip. Prefer the direct test
                // to a second, independently derived rectangle prefilter.
                let guards = term
                    .facts
                    .disks
                    .keys()
                    .filter_map(|&n| term.facts[n].guard.as_ref().map(|g| g.conditions.len()))
                    .sum::<usize>();
                (count(term), !shared(term), !e.tiled, guards, !e.vector, i)
            })
            .min()
            .filter(|&(remaining, plain, ..)| (remaining, plain) < (baseline, true))
            .map(|(.., i)| i)
    }
}
