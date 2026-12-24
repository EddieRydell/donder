use super::Choice;
use crate::semantics::Graph;
use donder_language::{Shared, ir::Node};

#[derive(Default)]
struct Candidates(Vec<Shared<Choice>>);
impl Candidates {
    fn body(&mut self, graph: Graph, root: Node) {
        if self
            .0
            .iter()
            .any(|t| t.root == root && t.graph.same_structure(&graph))
        {
            return;
        }
        let graph = Shared::new(graph);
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
}

pub(crate) fn schedule(bodies: impl Iterator<Item = (Graph, Node)>) -> Vec<Shared<Choice>> {
    let mut choices = Candidates::default();
    for (graph, root) in bodies {
        choices.body(graph, root);
    }
    choices.0
}

#[cfg(any(test, feature = "tooling"))]
/// A generic translation of the original Core with all parameters left
/// in declaration order. The same target rules and allocator serve both paths.
pub(crate) fn open(
    body: crate::lower::Body<'_>,
    baseline: bool,
) -> Result<Vec<Shared<Choice>>, crate::LowerError> {
    let (graph, root) = crate::optimize::rebuild::open(body, baseline)?;
    if baseline {
        let mut choices = Candidates::default();
        choices.schedules(Shared::new(graph.close()), root, crate::vm::baseline);
        return Ok(choices.0);
    }
    // Optimizations can increase storage even when they reduce work.
    // Rank the original Core alongside the transformed implementations.
    let mut choices = crate::optimize::implementations(graph, root);
    choices.extend(open(body, true)?);
    Ok(choices)
}
