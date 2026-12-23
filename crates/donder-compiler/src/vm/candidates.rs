use super::Choice;
use crate::semantics::Graph;
use donder_language::{Shared, ir::Node};

#[derive(Default)]
struct Candidates(Vec<Shared<Choice>>);
impl Candidates {
    fn body(&mut self, mut graph: Graph, root: Node) {
        crate::vm::pair_factors(&mut graph);
        if self
            .0
            .iter()
            .any(|t| t.root == root && t.graph.same_structure(&graph))
        {
            return;
        }
        let graph = Shared::new(graph.close());
        self.schedules(graph, root, crate::vm::schedule);
    }

    /// Keep the once-per-query loads as a candidate. When the scalar
    /// definitions could fill the address space, also price shorter live
    /// ranges against repeating some loads per strip.
    fn schedules(
        &mut self,
        graph: Shared<Graph>,
        root: Node,
        schedule: fn(&Graph, Node, &[Node]) -> super::facts::Facts,
    ) {
        let facts = schedule(&graph, root, &[]);
        let placement = facts.body_literals(&graph);
        let first = self.0.len();
        self.0
            .push(Shared::new(Choice::new(graph.clone(), root, facts)));
        if let Some(placement) = placement {
            let local = schedule(&graph, root, &placement.nodes);
            self.0.push(Shared::new(Choice::new(graph, root, local)));
            // A large show may only introduce the first witness. Prioritize
            // the short ranges when the preloads alone threaten capacity.
            if placement.prefer_local {
                self.0.swap(first, first + 1);
            }
        }
    }

    fn consider(&mut self, graph: Graph, root: Node) {
        if let Ok(Some((masked, result))) = crate::vm::cull(&graph, root)
            && (root != result || !graph.same_structure(&masked))
        {
            self.body(masked, result);
        }
        let packed = crate::vm::compact(&graph, root);
        self.body(graph, root);
        if let Ok(Some((packed, result))) = packed {
            self.body(packed, result);
        }
    }
}

pub(crate) fn implementations(graph: Graph, root: Node) -> Vec<Shared<Choice>> {
    let mut choices = Candidates::default();
    crate::optimize::alternatives(graph, root, |g, n| choices.consider(g, n));
    #[cfg(feature = "tooling")]
    crate::experiment::record(|s| s.scheduled_candidates += choices.0.len());
    choices.0
}
#[cfg(any(test, feature = "tooling"))]
/// A generic translation of the original Core with all parameters left
/// in declaration order. The same target rules and allocator serve both paths.
pub(crate) fn open(
    body: crate::lower::Body<'_>,
    baseline: bool,
) -> Result<Vec<Shared<Choice>>, crate::LowerError> {
    use crate::compose::application;
    use crate::optimize::{
        normalize,
        rebuild::{Rebuild, Substitute},
    };
    struct Generic {
        baseline: bool,
    }
    impl Substitute for Generic {
        fn prune_choices(&self) -> bool {
            !self.baseline
        }
        fn param_integral(&mut self, target: &mut Graph, index: u32) -> Node {
            application::constant_integral(target, index)
        }
    }
    let inputs = body.graph.inputs();
    let mut graph = if baseline {
        Graph::with_rewrite(body.graph.params().to_vec(), inputs, normalize::legalize)
    } else {
        crate::optimize::normalize::graph(body.graph.params().to_vec(), inputs)
    };
    let root = Rebuild::new(body.graph).node(&mut graph, body.root, &mut Generic { baseline })?;
    if baseline {
        let mut choices = Candidates::default();
        choices.schedules(Shared::new(graph.close()), root, crate::vm::baseline);
        return Ok(choices.0);
    }
    // Optimizations can increase storage even when they reduce work.
    // Rank the original Core alongside the transformed implementations.
    let mut choices = implementations(graph, root);
    choices.extend(open(body, true)?);
    Ok(choices)
}
