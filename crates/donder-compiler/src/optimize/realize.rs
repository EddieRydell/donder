//! Enumerate semantic witnesses in a binder. Each closed graph has one VM schedule.
use super::saturate;
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::Graph;
use donder_language::ir::{Node, structural_operands};

pub(crate) fn alternatives(graph: Graph, root: Node, mut visit: impl FnMut(Graph, Node)) {
    let (graph, classes) = saturate::equations(graph, root);
    let input = (!classes.is_empty()).then(|| graph.snapshot());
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
