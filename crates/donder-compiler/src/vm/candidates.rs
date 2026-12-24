use super::Choice;
use crate::vm::Selection;
use donder_language::{Shared, ir::Node};

#[derive(Default)]
struct Candidates(Vec<Shared<Choice>>);
impl Candidates {
    fn body(&mut self, graph: Selection, root: Node) {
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
        graph: Shared<Selection>,
        root: Node,
        schedule: fn(&Selection, Node, &[Node]) -> super::facts::Facts,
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

pub(crate) fn schedule(bodies: impl Iterator<Item = (Selection, Node)>) -> Vec<Shared<Choice>> {
    let mut choices = Candidates::default();
    for (graph, root) in bodies {
        choices.body(graph, root);
    }
    choices.0
}

#[cfg(any(test, feature = "tooling"))]
/// An open definition keeps all parameters in declaration order. The
/// mandatory legalization of arrays and integrals also serves the baseline.
pub(crate) fn open(
    definition: &donder_language::surface::CheckedDefinition,
    baseline: bool,
) -> Vec<Shared<Choice>> {
    let mut db = crate::lower::Database::default();
    let mut body = db.definition(definition);
    let original = body.root;
    let mut choices = Candidates::default();
    if !baseline {
        body.root = crate::optimize::native::normalize(&mut db.eg, original, true);
        choices.0 = db.implementations(body);
    }
    // Consider the original as an independent storage witness.
    body.root = crate::optimize::native::normalize(&mut db.eg, original, false);
    let (graph, root) = db.selected(body, None);
    choices.schedules(Shared::new(graph), root, crate::vm::baseline);
    choices.0
}
