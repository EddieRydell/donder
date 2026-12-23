//! Rebuild the selected semantic witness in a binder before VM scheduling.
use super::saturate;
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::Graph;
use donder_language::ir::{Node, structural_operands};

pub(crate) fn alternatives(graph: Graph, root: Node, mut visit: impl FnMut(Graph, Node)) {
    let (graph, chosen) = saturate::equations(graph, root);
    if chosen.iter().all(Option::is_none) {
        visit(graph, root);
        return;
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
        visit(candidate, result);
        return;
    }
    visit(graph, root);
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
