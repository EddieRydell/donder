//! A closed Execute term. The annotations fix placement, sharing, masks,
//! kernels and iteration domains before any resource judgment runs.
use super::{LowerError, facts::Facts};
use crate::work::function::Cost;
use donder_language::ir::{Graph, Node};
use donder_runtime_types::{Program, Shared};
use std::sync::OnceLock;

pub(crate) struct Choice {
    pub(crate) graph: Shared<Graph>,
    pub(crate) root: Node,
    pub(crate) facts: Facts,
    pub(crate) demand: OnceLock<Result<Cost, LowerError>>,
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
        }
    }
    pub(crate) fn execution(&self) -> donder_language::ir::Execution {
        self.facts.execution
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.root == other.root
            && self.execution() == other.execution()
            && self.graph.same_structure(&other.graph)
    }
}
