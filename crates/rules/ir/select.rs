//! Resolve shared scoped implementations. A cost belongs to the whole
//! derivation. Only the winning program is serialized.
use super::{LowerError, cull, emit, facts::Facts, saturate};
use crate::work::Work;
use donder_language::ir::{Execution, Graph, Node, Op, Rebuild, Substitute, structural_operands};
use donder_runtime_types::Shared;

pub(crate) struct Choice {
    pub(crate) graph: Shared<Graph>,
    pub(crate) root: Node,
    pub(crate) execution: Execution,
    pub(crate) work: Work,
    pub(crate) cost: super::extract::Cost,
    encoded: std::sync::OnceLock<donder_runtime_types::Shared<donder_runtime_types::Program>>,
}

pub(super) const STORED: Execution = Execution {
    baseline: false,
    store: true,
    product: true,
    search: false,
    vector: false,
    fuse: false,
};

struct Extract {
    best: Option<Choice>,
    alternatives: Option<Vec<Choice>>,
    error: LowerError,
}

impl Extract {
    fn body(&mut self, graph: Graph, root: Node) {
        let graph = Shared::new(graph);
        let mut price = self.best.as_ref().map(Choice::rank);
        let mut offer = |facts: &Facts| match super::extract::Cost::infer(&graph, root, facts) {
            Ok(cost) => {
                let work = cost.estimate(super::extract::REFERENCE);
                let rank = (work.loss(), cost.footprint());
                let choice = Choice {
                    graph: graph.clone(),
                    root,
                    execution: facts.execution,
                    work,
                    cost,
                    encoded: Default::default(),
                };
                let other = if price.is_none_or(|p| rank < p) {
                    price = Some(rank);
                    self.best.replace(choice)
                } else {
                    Some(choice)
                };
                if let (Some(all), Some(other)) = (&mut self.alternatives, other) {
                    all.push(other)
                }
            }
            Err(e) => self.error = e,
        };

        let mut alternatives = |mut facts: Facts| {
            let vector = facts.fields.iter().any(|f| f.batch);
            let fuse = facts.terms.iter().any(|t| t.operand.is_some());
            for batch in [false, true].into_iter().take(1 + usize::from(vector)) {
                for fused in [true, false].into_iter().skip(usize::from(!fuse)) {
                    facts.execution.vector = batch;
                    facts.execution.fuse = fused;
                    offer(&facts);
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
            !matches!(field.binding, super::fields::Binding::Value)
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

/// A standalone request has no other consumers. Inside a show keep
/// the other realizations as well, including the slower, smaller ones.
pub(super) fn allocate(graph: Graph, root: Node) -> Result<Choice, LowerError> {
    Ok(explore(graph, root, false)?.0)
}
pub(super) fn implementations(graph: Graph, root: Node) -> Result<Vec<Shared<Choice>>, LowerError> {
    let (reference, others) = explore(graph, root, true)?;
    Ok(std::iter::once(reference)
        .chain(others)
        .map(Shared::new)
        .collect())
}
fn explore(
    mut graph: Graph,
    root: Node,
    retain: bool,
) -> Result<(Choice, Vec<Choice>), LowerError> {
    crate::script::tables(donder_language::script::Body {
        graph: &graph,
        root,
    })?;
    let mut extraction = Extract {
        best: None,
        alternatives: retain.then(Vec::new),
        error: LowerError::Slots,
    };
    let classes = saturate::equations(&mut graph, root);
    if classes.is_empty() {
        extraction.consider(graph, root);
    } else {
        extraction.consider(graph.clone(), root);
        let mut search = Search::new(&graph, &classes);
        search.explore(&graph, root, &mut extraction);
    }
    Ok((
        extraction.best.ok_or(extraction.error)?,
        extraction.alternatives.unwrap_or_default(),
    ))
}

/// Resolve a class on demand, keeping the binding for all other uses.
/// No local scalar minimum is sound when siblings can share a producer.
struct Search<'a> {
    classes: &'a [Vec<Node>],
    owner: Vec<Option<usize>>,
    chosen: Vec<Option<Node>>,
    edges: Vec<Vec<Node>>,
    seen: Vec<u8>,
    exhaustive: bool,
    changed: bool,
}

enum Pending {
    Choose(usize),
    Cycle,
}

impl<'a> Search<'a> {
    fn new(graph: &Graph, classes: &'a [Vec<Node>]) -> Self {
        let len = graph.nodes().len();
        let mut owner = vec![None; len];
        let mut size = 1usize;
        for (i, class) in classes.iter().enumerate() {
            size = size.saturating_mul(class.len());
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
            exhaustive: size <= 256,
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

    fn explore(&mut self, graph: &Graph, root: Node, extraction: &mut Extract) {
        self.seen.fill(0);
        self.changed = false;
        match self.visit(root) {
            Err(Pending::Cycle) => (),
            Err(Pending::Choose(i)) => {
                let mut winner = self.classes[i][0];
                for &node in &self.classes[i] {
                    self.chosen[i] = Some(node);
                    let before = extraction.best.as_ref().map(Choice::rank);
                    self.explore(graph, root, extraction);
                    if before != extraction.best.as_ref().map(Choice::rank) {
                        winner = node;
                    }
                }
                // For very wide products only branch on the first demand.
                self.chosen[i] = (!self.exhaustive).then_some(winner);
            }
            Ok(()) => {
                if !self.changed {
                    return;
                }
                let mut candidate = Graph::new(graph.params().to_vec(), graph.inputs());
                if let Ok(result) = Rebuild::new(graph).node(&mut candidate, root, self) {
                    extraction.consider(candidate, result);
                }
            }
        }
    }
}
impl Substitute for Search<'_> {
    fn redirect(&mut self, n: Node) -> Option<Node> {
        self.chosen[self.owner[n.index()]?].filter(|&other| other != n)
    }
}

impl Choice {
    fn rank(&self) -> (super::extract::Loss, usize) {
        (self.price(), self.cost.footprint())
    }
    pub(crate) fn bytes(&self) -> usize {
        self.cost.bytes()
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.root == other.root
            && self.execution == other.execution
            && self.graph.same_structure(&other.graph)
    }
    pub(crate) fn price(&self) -> super::extract::Loss {
        self.work.loss()
    }
    pub(crate) fn price_at<'id>(
        &self,
        builder: &donder_runtime::ShowBuilder<'id>,
        target: donder_runtime::TargetHandle<'id>,
    ) -> super::extract::Loss {
        use donder_language::ir::{Context, Domain, reachable};
        use donder_runtime_types::bytecode::Input;
        let g = &self.graph;
        let mut spatial = false;
        let mut projection = None;
        let mut multiple = false;
        for n in reachable(g, self.root) {
            if let Op::Context(c) = *g.op(n) {
                if let Some(input) = super::interpret::pixel_input(c) {
                    multiple |= projection.is_some_and(|p| p != input);
                    projection = Some(input);
                    spatial |= matches!(input, Input::PixelX | Input::PixelY | Input::PixelZ);
                } else {
                    spatial |= matches!(
                        c,
                        Context::TargetMinX
                            | Context::TargetMinY
                            | Context::TargetMinZ
                            | Context::TargetMaxX
                            | Context::TargetMaxY
                            | Context::TargetMaxZ
                            | Context::TargetMembers
                            | Context::TargetStrands
                            | Context::TargetStrandLength
                    );
                }
            }
        }
        let domain = g.domain(self.root);
        self.cost
            .estimate(builder.clip_strips(
                target,
                domain.per_pixel(),
                spatial,
                domain.contains(Domain::TARGET),
                projection.filter(|_| !multiple),
            ))
            .loss()
    }
    pub(crate) fn program(&self) -> &donder_runtime_types::Shared<donder_runtime_types::Program> {
        self.encoded
            .get_or_init(|| donder_runtime_types::Shared::new(self.encode()))
    }
    pub(super) fn encode(&self) -> donder_runtime_types::Program {
        donder_runtime_types::Program {
            inputs: self.graph.inputs() as usize,
            bytecode: emit::encode(&self.graph, self.root, self.execution, &self.cost),
        }
    }
}
