//! Extract a semantic witness in a binder before VM scheduling.
use super::saturate;
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::Graph;
use donder_language::ir::{Node, structural_operands};

pub(crate) fn alternatives(graph: Graph, root: Node, mut visit: impl FnMut(Graph, Node)) {
    let (graph, classes) = saturate::equations(graph, root);
    if classes.is_empty() {
        visit(graph, root);
        return;
    }
    let mut scope = Scope::new(&graph, &classes);
    scope.choose_cheap(&graph);
    assert!(scope.visit(root).is_ok(), "no acyclic cheap witness");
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

/// Resolve a class on demand, keeping the binding for all other uses.
/// Tree cost estimates the work of a witness; rebuild shares repeated uses.
struct Scope<'a> {
    classes: &'a [Vec<Node>],
    owner: Vec<Option<usize>>,
    chosen: Vec<Option<Node>>,
    edges: Vec<Vec<Node>>,
    seen: Vec<u8>,
    changed: bool,
}

enum Pending {
    Cycle,
}

impl<'a> Scope<'a> {
    fn new(graph: &Graph, classes: &'a [Vec<Node>]) -> Self {
        let len = graph.nodes().len();
        let mut owner = vec![None; len];
        for (i, class) in classes.iter().enumerate() {
            for &n in class {
                owner[n.index()] = Some(i);
            }
        }
        Self {
            classes,
            owner,
            chosen: vec![None; classes.len()],
            edges: graph
                .nodes()
                .map(|n| structural_operands(graph, n))
                .collect(),
            seen: vec![0; len],
            changed: false,
        }
    }

    /// A positive weighted tree cost, relaxed over equivalent witnesses.
    /// This also prices the singleton nodes, so it never chooses a cyclic
    /// derivation (each chosen parent costs strictly more than its children).
    fn choose_cheap(&mut self, graph: &Graph) {
        let groups = self.classes.len();
        let key = |n: Node| self.owner[n.index()].unwrap_or(groups + n.index());
        let mut best = vec![None::<(u128, Node)>; groups + self.edges.len()];
        loop {
            let mut changed = false;
            for n in graph.nodes() {
                let Some(cost) = self.edges[n.index()]
                    .iter()
                    .try_fold(super::node_weight(graph, n), |sum: u128, &child| {
                        sum.checked_add(best[key(child)]?.0)
                    })
                else {
                    continue;
                };
                let entry = &mut best[key(n)];
                let candidate = (cost, n);
                if entry.is_none_or(|previous| candidate < previous) {
                    *entry = Some(candidate);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (i, choice) in self.chosen.iter_mut().enumerate() {
            *choice = best[i].map(|(_, node)| node);
        }
    }

    fn visit(&mut self, n: Node) -> Result<(), Pending> {
        let node = match self.owner[n.index()] {
            Some(i) => self.chosen[i].ok_or(Pending::Cycle)?,
            None => n,
        };
        self.changed |= node != n;
        let i = node.index();
        match self.seen[i] {
            2 => return Ok(()),
            1 => return Err(Pending::Cycle),
            _ => (),
        }
        self.seen[i] = 1;
        for j in 0..self.edges[i].len() {
            self.visit(self.edges[i][j])?;
        }
        self.seen[i] = 2;
        Ok(())
    }
}
impl Substitute for Scope<'_> {
    fn redirect(&mut self, n: Node) -> Option<Node> {
        self.chosen[self.owner[n.index()]?].filter(|&other| other != n)
    }
}
