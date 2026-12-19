//! Enumerate semantic witnesses in a binder. Each closed graph has one VM schedule.
use super::{Choice, saturate};
use crate::optimize::rebuild::{Rebuild, Substitute};
use donder_language::Shared;
use donder_language::ir::{Graph, Node, structural_operands};

#[derive(Default)]
struct Candidates(Vec<Shared<Choice>>);
impl Candidates {
    fn body(&mut self, mut graph: Graph, root: Node) {
        crate::backend::pair_factors(&mut graph);
        if self
            .0
            .iter()
            .any(|t| t.root == root && t.graph.same_structure(&graph))
        {
            return;
        }
        let graph = Shared::new(graph.close());
        let facts = crate::backend::schedule(&graph, root);
        self.0.push(Shared::new(Choice::new(graph, root, facts)));
    }

    fn consider(&mut self, graph: Graph, root: Node) {
        if let Ok(Some((masked, result))) = crate::backend::cull(&graph, root)
            && (root != result || !graph.same_structure(&masked))
        {
            self.body(masked, result);
        }
        let packed = crate::backend::compact(&graph, root);
        self.body(graph, root);
        if let Ok(Some((packed, result))) = packed {
            self.body(packed, result);
        }
    }
}

pub(crate) fn implementations(graph: Graph, root: Node) -> Vec<Shared<Choice>> {
    let (graph, classes) = saturate::equations(graph, root);
    let mut candidates = Candidates::default();
    let input = (!classes.is_empty()).then(|| graph.snapshot());
    candidates.consider(graph, root);
    if let Some(input) = input {
        Scope::new(&input, &classes).visit_choices(&input, root, &mut candidates);
    }
    candidates.0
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

    fn visit_choices(&mut self, graph: &Graph, root: Node, candidates: &mut Candidates) {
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
                    candidates.consider(candidate, result);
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
