//! Rebuild the selected semantic witness in a binder before VM scheduling.
use super::{
    directed::{Fact, Kind, Plan},
    saturate,
};
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::Graph;
use donder_language::ir::{Node, structural_operands};

pub(crate) fn alternatives(graph: Graph, root: Node, mut visit: impl FnMut(Graph, Node)) {
    let mut offer = |mut graph: Graph, root| {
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
        visit(graph, root);
    };
    let (graph, root) = selected(graph, root);
    if let Ok(Some((masked, result))) = super::cull::cull(&graph, root)
        && (root != result || !graph.same_structure(&masked))
    {
        offer(masked, result);
    }
    let packed = super::compact::compact(&graph, root);
    offer(graph, root);
    if let Ok(Some((packed, result))) = packed {
        offer(packed, result);
    }
}

fn selected(graph: Graph, root: Node) -> (Graph, Node) {
    let (graph, chosen) = saturate::equations(graph, root);
    if chosen.iter().all(Option::is_none) {
        return (graph, root);
    }
    let mut scope = Scope {
        chosen,
        seen: vec![0; graph.nodes().len()],
        changed: false,
    };
    assert!(scope.visit(&graph, root), "no acyclic cheap witness");
    if scope.changed {
        let mut candidate =
            crate::optimize::normalize::graph(graph.params().to_vec(), graph.inputs());
        let result = Rebuild::new(&graph)
            .node(&mut candidate, root, &mut scope)
            .unwrap_or_else(|_| unreachable!("chosen witness cannot be rebuilt"));
        return (candidate, result);
    }
    (graph, root)
}

struct Scope {
    chosen: Vec<Option<Node>>,
    seen: Vec<u8>,
    changed: bool,
}

impl Scope {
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

impl Substitute for Scope {
    fn redirect(&mut self, n: Node) -> Option<Node> {
        self.chosen[n.index()]
    }
}
