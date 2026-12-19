//! A rule at a function binder closes scalar equalities under the scope,
//! then offers executable schedules. This is generation only. Extraction
//! never opens a binder, redirects an edge or derives a schedule.
use super::{Choice, cull, facts::Facts, saturate};
use crate::ir::{Expr, Sorts, execute, scope};
use donder_language::ir::{Execution, Graph, Node, Op, Rebuild, Substitute, structural_operands};
use donder_runtime_types::Shared;
use egg::{EGraph, Id};

pub(super) const STORED: Execution = Execution {
    baseline: false,
    store: true,
    product: true,
    search: false,
    vector: false,
    fuse: false,
};

struct Schedules<'a> {
    eg: &'a mut EGraph<Expr, Sorts>,
    nodes: Vec<Id>,
}

impl Schedules<'_> {
    fn offer(&mut self, graph: Shared<Graph>, root: Node, facts: Facts) {
        let term = Shared::new(Choice::new(graph, root, facts));
        let id = execute(self.eg, term);
        if let Some(&first) = self.nodes.first()
            && !self.eg.union(first, id)
        {
            return;
        }
        self.nodes.push(id);
    }
    fn body(&mut self, graph: Graph, root: Node) {
        let graph = Shared::new(graph.close());
        let mut alternatives = |facts: Facts| {
            let vector = facts.fields.iter().any(|f| f.batch);
            let fuse = facts.terms.iter().any(|t| t.operand.is_some());
            let execution = facts.execution;
            let mut initial = Some(facts);
            for batch in [false, true].into_iter().take(1 + usize::from(vector)) {
                for fused in [true, false].into_iter().skip(usize::from(!fuse)) {
                    let facts = initial
                        .take()
                        .unwrap_or_else(|| Facts::derive(&graph, root, execution));
                    self.offer(graph.clone(), root, facts.group(batch, fused));
                }
            }
        };
        let facts = Facts::derive(&graph, root, STORED);
        let first = |&n: &Node| match graph.op(n) {
            Op::Reduce(id) => graph.loop_(*id).reducer == donder_language::ir::Reducer::First,
            _ => false,
        };
        if facts.nodes.iter().any(first) {
            let indexed = Facts::derive(
                &graph,
                root,
                Execution {
                    search: true,
                    ..STORED
                },
            );
            if !indexed.searches.is_empty() {
                alternatives(indexed)
            }
        }
        let inline = facts.fields.iter().any(|field| {
            !matches!(field.binding, super::facts::Binding::Value)
                && !matches!(graph.op(graph.loop_(field.index).body), Op::Tap { .. })
        });
        let product = !facts.products.is_empty();
        alternatives(facts);
        if product {
            alternatives(Facts::derive(
                &graph,
                root,
                Execution {
                    product: false,
                    ..STORED
                },
            ));
        }
        if inline {
            alternatives(Facts::derive(
                &graph,
                root,
                Execution {
                    store: false,
                    ..STORED
                },
            ));
        }
    }

    fn consider(&mut self, graph: Graph, root: Node) {
        if let Ok(Some((masked, result))) = cull::cull(&graph, root)
            && (root != result || !graph.same_structure(&masked))
        {
            self.body(masked, result);
        }
        self.body(graph, root);
    }
}

pub(crate) fn implementations(graph: Graph, root: Node) -> Vec<Shared<Choice>> {
    let mut eg = EGraph::<Expr, Sorts>::default();
    let f = scope(&mut eg, &graph, root);
    let (_, ids) = super::binder::apply(&mut eg, f, "realize-function", |eg, binder| {
        assert_eq!(binder, f);
        let (graph, classes) = saturate::equations(graph, root);
        let mut schedules = Schedules {
            eg,
            nodes: Vec::new(),
        };
        if classes.is_empty() {
            schedules.consider(graph, root);
        } else {
            schedules.consider(graph.clone(), root);
            Scope::new(&graph, &classes).visit_choices(&graph, root, &mut schedules);
        }
        ((), schedules.nodes)
    });
    let class = eg.find(ids[0]);
    // Each entry is a concrete, fully annotated Execute node. Read
    // membership from egg after congruence closure in stable node order.
    let mut members: Vec<_> = eg
        .analysis
        .functions
        .iter()
        .filter(|(id, _)| eg.find(**id) == class)
        .collect();
    members.sort_unstable_by_key(|(id, _)| **id);
    members.into_iter().map(|(_, term)| term.clone()).collect()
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

    fn visit_choices(&mut self, graph: &Graph, root: Node, schedules: &mut Schedules) {
        self.seen.fill(0);
        self.changed = false;
        match self.visit(root) {
            Err(Pending::Cycle) => (),
            Err(Pending::Choose(i)) => {
                for &node in &self.classes[i] {
                    self.chosen[i] = Some(node);
                    self.visit_choices(graph, root, schedules);
                }
                self.chosen[i] = None;
            }
            Ok(()) => {
                if !self.changed {
                    return;
                }
                let mut candidate = Graph::rewriting(graph.params().to_vec(), graph.inputs());
                if let Ok(result) = Rebuild::new(graph).node(&mut candidate, root, self) {
                    schedules.consider(candidate, result);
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
