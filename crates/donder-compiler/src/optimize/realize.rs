//! Enumerate semantic witnesses in a binder before VM scheduling.
use super::saturate;
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::Graph;
use donder_language::ir::{Node, structural_operands};

pub(crate) fn alternatives(graph: Graph, root: Node, mut visit: impl FnMut(Graph, Node)) {
    let (graph, classes) = saturate::equations(graph, root);
    #[cfg(feature = "tooling")]
    if crate::experiment::config().greedy && !classes.is_empty() {
        let mut scope = Scope::new(&graph, &classes);
        scope.choose_cheap(&graph);
        assert!(scope.visit(root).is_ok(), "no acyclic cheap witness");
        if scope.changed {
            let mut candidate = crate::optimize::normalize::graph(graph.params().to_vec(), graph.inputs());
            let result = Rebuild::new(&graph).node(&mut candidate, root, &mut scope)
                .unwrap_or_else(|_| unreachable!("chosen witness cannot be rebuilt"));
            crate::experiment::record(|s| s.scope_witnesses += 1);
            visit(candidate, result);
            return;
        }
    }
    #[cfg(feature = "tooling")]
    if crate::experiment::config().greedy {
        crate::experiment::record(|s| s.scope_witnesses += 1);
        visit(graph, root);
        return;
    }
    let input = (!classes.is_empty()).then(|| graph.snapshot());
    #[cfg(feature = "tooling")]
    crate::experiment::record(|s| s.scope_witnesses += 1);
    visit(graph, root);
    if let Some(input) = input {
        Scope::new(&input, &classes).visit_choices(&input, root, &mut visit);
    }
}

/// Resolve a class on demand, keeping the binding for all other uses.
/// No local scalar minimum is sound when siblings can share a producer.
struct Scope<'a> {
    classes: &'a [Vec<Node>],
    owner: Vec<Option<usize>>,
    chosen: Vec<Option<Node>>,
    edges: Vec<Vec<Node>>,
    seen: Vec<u8>,
    changed: bool,
}

enum Pending {
    Choose(usize),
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
    #[cfg(feature = "tooling")]
    fn choose_cheap(&mut self, graph: &Graph) {
        use donder_language::ir::{Binary, Op, Unary};
        let groups = self.classes.len();
        let key = |n: Node| self.owner[n.index()].unwrap_or(groups + n.index());
        let mut best = vec![None::<(u128, Node)>; groups + self.edges.len()];
        loop {
            let mut changed = false;
            for n in graph.nodes() {
                let stage = match graph.domain(n).stage() {
                    4 => 128,
                    2 | 3 => 4,
                    _ => 1,
                };
                let weight = match graph.op(n) {
                    Op::Unary(Unary::Sin | Unary::Cos | Unary::Tan | Unary::Exp | Unary::Log | Unary::Sqrt, _)
                    | Op::Binary(Binary::Power | Binary::Atan2, ..) => 16,
                    _ => 1,
                };
                let Some(cost) = self.edges[n.index()].iter().try_fold(
                    stage * weight,
                    |sum: u128, &child| sum.checked_add(best[key(child)]?.0),
                ) else {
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
            Some(i) => self.chosen[i].ok_or(Pending::Choose(i))?,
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

    fn visit_choices(
        &mut self,
        graph: &Graph,
        root: Node,
        candidates: &mut impl FnMut(Graph, Node),
    ) {
        self.seen.fill(0);
        self.changed = false;
        match self.visit(root) {
            Err(Pending::Cycle) => (),
            Err(Pending::Choose(i)) => {
                for &node in &self.classes[i] {
                    self.chosen[i] = Some(node);
                    self.visit_choices(graph, root, candidates);
                }
                self.chosen[i] = None;
            }
            Ok(()) => {
                if !self.changed {
                    return;
                }
                let mut candidate =
                    crate::optimize::normalize::graph(graph.params().to_vec(), graph.inputs());
                if let Ok(result) = Rebuild::new(graph).node(&mut candidate, root, self) {
                    #[cfg(feature = "tooling")]
                    crate::experiment::record(|s| s.scope_witnesses += 1);
                    candidates(candidate, result);
                }
            }
        }
    }
}
impl Substitute for Scope<'_> {
    fn redirect(&mut self, n: Node) -> Option<Node> {
        self.chosen[self.owner[n.index()]?].filter(|&other| other != n)
    }
}
