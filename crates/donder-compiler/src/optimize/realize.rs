//! Select a derivation and freeze its typed ground terms for VM scheduling.
use super::directed::{Fact, Kind, Plan};
use crate::optimize::Scope;
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::{
    semantics::Graph,
    vm::{Choice, candidates},
};
use donder_language::Shared;
use donder_language::ir::{Node, Op, structural_operands};

#[cfg(any(test, feature = "tooling"))]
pub(crate) fn implementations(graph: Scope, root: Node) -> Vec<Shared<Choice>> {
    super::solve(vec![(graph, root)])
        .pop()
        .unwrap_or_else(|| unreachable!("one body"))
        .schedule(None)
}

pub(crate) struct Extraction {
    pub(super) graph: Scope,
    pub(super) root: Node,
    pub(super) chosen: Vec<Option<Node>>,
}

impl Extraction {
    /// Compact the specialized formals while following the chosen operands.
    /// There is no separate pass to recreate the input with new slot numbers.
    pub(crate) fn schedule(self, keep: Option<&[usize]>) -> Vec<Shared<Choice>> {
        let (graph, root) = selected(self.graph, self.root, self.chosen, keep);
        candidates::schedule(alternatives(graph, root))
    }
}

fn alternatives(graph: Scope, root: Node) -> impl Iterator<Item = (Graph, Node)> {
    let culled = super::cull::cull(&graph, root)
        .ok()
        .flatten()
        .filter(|(other, n)| root != *n || !graph.same_structure(other));
    let packed = super::compact::compact(&graph, root).ok().flatten();
    culled
        .into_iter()
        .chain([(graph, root)])
        .chain(packed)
        .map(|(mut graph, root)| {
            // The Pair instruction needs both unit coefficients available on
            // the closed graph. Only referenced literals take VM storage.
            let factors = graph.nodes().find_map(|n| {
                let fact = Fact::PairFactors {
                    looped: !graph.loops_of(n).is_empty(),
                    pixel: graph.domain(n).per_pixel(),
                    op: Kind::of(&graph, n),
                };
                let plan = fact.plan();
                (!matches!(*plan, Plan::Keep)).then_some(plan)
            });
            if let Some(factors) = factors {
                factors.pair(&mut graph, &[]);
            }
            (graph.close(), root)
        })
}

fn selected(
    graph: Scope,
    root: Node,
    chosen: Vec<Option<Node>>,
    keep: Option<&[usize]>,
) -> (Scope, Node) {
    if keep.is_none() && chosen.iter().all(Option::is_none) {
        return (graph, root);
    }
    let mut scope = Selected {
        chosen,
        seen: vec![0; graph.nodes().len()],
        changed: keep.is_some(),
        keep,
    };
    assert!(scope.visit(&graph, root), "no acyclic cheap witness");
    if scope.changed {
        let params = match keep {
            Some(indices) => indices.iter().map(|&i| graph.params()[i].clone()).collect(),
            None => graph.params().to_vec(),
        };
        let mut candidate = crate::optimize::normalize::graph(params, graph.inputs());
        let result = Rebuild::new(&graph)
            .node(&mut candidate, root, &mut scope)
            .unwrap_or_else(|_| unreachable!("chosen witness cannot be rebuilt"));
        return (candidate, result);
    }
    (graph, root)
}

struct Selected<'a> {
    keep: Option<&'a [usize]>,
    chosen: Vec<Option<Node>>,
    seen: Vec<u8>,
    changed: bool,
}

impl Selected<'_> {
    fn slot(&self, index: u32) -> u32 {
        let Some(keep) = self.keep else { return index };
        keep.binary_search(&(index as usize))
            .unwrap_or_else(|_| unreachable!("missing live parameter")) as u32
    }
    fn visit(&mut self, graph: &Graph, n: Node) -> bool {
        let node = self.chosen[n.index()].unwrap_or(n);
        self.changed |= node != n;
        let i = node.index();
        match self.seen[i] {
            2 => return true,
            1 => return false,
            _ => (),
        }
        self.seen[i] = 1;
        for child in structural_operands(graph, node) {
            if !self.visit(graph, child) {
                return false;
            }
        }
        self.seen[i] = 2;
        true
    }
}

impl Substitute for Selected<'_> {
    fn param(&mut self, target: &mut Scope, index: u32) -> Node {
        target.add(Op::Param(self.slot(index)))
    }
    fn param_integral(&mut self, target: &mut Scope, index: u32) -> Node {
        target.add(Op::ParamIntegral(self.slot(index)))
    }
    fn redirect(&mut self, n: Node) -> Option<Node> {
        self.chosen[n.index()]
    }
}
