//! IR -> IR execution rules and extraction. Alternatives retain the same
//! lexical scope. Derive use/region facts once per storage decision. Only
//! contenders need dry placement to establish exact feasibility and bytes.
use super::{LowerError, cull, emit, facts::Facts, saturate};
use donder_language::ir::{Execution, Graph, Node, Op, Rebuild, Substitute, structural_operands};

pub(crate) struct Choice {
    pub(crate) graph: Graph,
    pub(crate) root: Node,
    pub(crate) execution: Execution,
    cost: super::extract::Cost,
    pub(super) layout: emit::Allocated,
    encoded: std::sync::OnceLock<donder_runtime_types::Shared<donder_runtime_types::Program>>,
}

struct Extract {
    best: Option<Choice>,
    error: LowerError,
}

impl Extract {
    fn body(&mut self, graph: Graph, root: Node) {
        let mut best = None;
        let mut price = self.best.as_ref().map(Choice::rank);
        let mut offer = |facts: &Facts| {
            let cost = facts.cost(&graph);
            if price.is_some_and(|p| cost.typical() > p.0) {
                return;
            }
            match emit::compile(&graph, root, facts) {
                Ok(layout) if price.is_none_or(|p| (cost.typical(), layout.footprint()) < p) => {
                    price = Some((cost.typical(), layout.footprint()));
                    best = Some((layout, cost, facts.execution));
                }
                Err(e) => self.error = e,
                _ => {}
            }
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
        let stored = Execution {
            store: true,
            product: true,
            ..Execution::default()
        };
        let facts = Facts::derive(&graph, root, stored);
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
                    ..stored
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
                    ..stored
                },
            ));
        }
        if inline {
            alternatives(Facts::derive(
                &graph,
                root,
                Execution {
                    store: false,
                    ..stored
                },
            ));
        }
        if let Some((layout, cost, execution)) = best {
            self.best = Some(Choice {
                graph,
                root,
                layout,
                cost,
                execution,
                encoded: Default::default(),
            });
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

pub(super) fn allocate(mut graph: Graph, root: Node) -> Result<Choice, LowerError> {
    let mut extraction = Extract {
        best: None,
        error: LowerError::Slots,
    };
    let classes = saturate::equations(&mut graph, root);
    if classes.is_empty() {
        extraction.consider(graph, root);
    } else {
        // Try representatives in their actual execution context. A cheaper
        // expression tree can lose a field, a cover or a shared producer.
        // Start with a legal source witness and keep it on ties.
        extraction.consider(graph.clone(), root);
        let len = graph.nodes().len();
        let mut picks = Picks(vec![None; len]);
        let edges: Vec<_> = graph
            .nodes()
            .map(|n| structural_operands(&graph, n))
            .collect();
        let mut seen = vec![0; len];
        let mut trial = vec![0; len];
        let valid = picks.visit(&edges, root, &mut seen);
        debug_assert!(valid);
        let mut chosen = vec![None; classes.len()];
        for _ in 0..2.min(classes.len()) {
            let mut changed = false;
            for (class, winner) in classes.iter().zip(&mut chosen).rev() {
                if !class.iter().any(|n| seen[n.index()] == 2) {
                    continue;
                }
                for &n in class {
                    // Only rebuild when a demanded edge would change.
                    if !class.iter().any(|&m| m != n && seen[m.index()] == 2) {
                        continue;
                    }
                    picks.choose(class, Some(n));
                    trial.fill(0);
                    if !picks.visit(&edges, root, &mut trial) {
                        continue;
                    }
                    let mut candidate = Graph::new(graph.params().to_vec(), graph.inputs());
                    let Ok(result) = Rebuild::new(&graph).node(&mut candidate, root, &mut picks)
                    else {
                        continue;
                    };
                    let before = extraction.best.as_ref().map(Choice::rank);
                    extraction.consider(candidate, result);
                    if before != extraction.best.as_ref().map(Choice::rank) {
                        *winner = Some(n);
                        std::mem::swap(&mut seen, &mut trial);
                        changed = true;
                    }
                }
                picks.choose(class, *winner);
            }
            if !changed {
                break;
            }
        }
    }
    extraction.best.ok_or(extraction.error)
}

/// A redirect is local to one binder scope. Equality saturation can
/// introduce cycles, whereas a concrete implementation must be finite.
struct Picks(Vec<Option<Node>>);
impl Picks {
    fn choose(&mut self, class: &[Node], winner: Option<Node>) {
        for &n in class {
            self.0[n.index()] = winner.filter(|&x| x != n);
        }
    }
    fn visit(&self, edges: &[Vec<Node>], n: Node, seen: &mut [u8]) -> bool {
        let node = self.0[n.index()].unwrap_or(n);
        let i = node.index();
        match seen[i] {
            2 => return true,
            1 => return false,
            _ => {}
        }
        seen[i] = 1;
        if !edges[i].iter().all(|&child| self.visit(edges, child, seen)) {
            return false;
        }
        seen[i] = 2;
        true
    }
}
impl Substitute for Picks {
    fn redirect(&mut self, n: Node) -> Option<Node> {
        self.0[n.index()]
    }
}

impl Choice {
    fn rank(&self) -> (super::extract::Price, usize) {
        (self.price(), self.layout.footprint())
    }
    pub(crate) fn bytes(&self) -> usize {
        self.layout.bytes()
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.graph.inputs() == other.graph.inputs() && self.layout.same(&other.layout)
    }
    pub(crate) fn price(&self) -> super::extract::Price {
        self.cost.typical()
    }
    pub(crate) fn price_at<'id>(
        &self,
        builder: &donder_runtime::ShowBuilder<'id>,
        target: donder_runtime::TargetHandle<'id>,
    ) -> super::extract::Price {
        use donder_language::ir::{Context, Domain, reachable};
        use donder_runtime_types::bytecode::Input;
        let g = &self.graph;
        let mut spatial = false;
        let mut projection = None;
        let mut multiple = false;
        for n in reachable(g, self.root) {
            if let Op::Context(c) = *g.op(n) {
                if let Some(input) = emit::pixel_input(c) {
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
        self.cost.at(builder.clip_strips(
            target,
            domain.per_pixel(),
            spatial,
            domain.contains(Domain::TARGET),
            projection.filter(|_| !multiple),
        ))
    }
    pub(crate) fn program(&self) -> &donder_runtime_types::Shared<donder_runtime_types::Program> {
        self.encoded
            .get_or_init(|| donder_runtime_types::Shared::new(self.encode()))
    }
    pub(super) fn encode(&self) -> donder_runtime_types::Program {
        donder_runtime_types::Program {
            inputs: self.graph.inputs() as usize,
            bytecode: self.layout.encode(),
        }
    }
}
