//! Whole-show resource judgment. The placement walk is shared with
//! emission. Only the image pass can invoke a definition's encoder.
use crate::ir::Module;
use donder_language::ir::Head;
use donder_runtime::ShowBuilder;
use egg::Id;
use std::collections::HashMap;

/// Equality of the ordered producer DAG and the union of geometry
/// requirements is sufficient for sharing the static show layout.
#[derive(Default, PartialEq, Eq, Hash)]
struct ShapeKey {
    signals: Vec<(Id, Vec<Id>)>,
    geometry: std::collections::BTreeMap<Id, (bool, bool)>,
}
#[derive(Default)]
pub(crate) struct Layouts(HashMap<ShapeKey, donder_runtime::ShowShape>);

impl<'id> Module<'id> {
    pub(crate) fn measure(
        &self,
        root: Id,
        builder: &ShowBuilder<'id>,
        layouts: &mut Layouts,
        calls: impl Iterator<Item = Id> + Clone,
    ) -> donder_runtime::ShowMemory {
        let mut key = ShapeKey::default();
        let mut operators = Vec::new();
        let output = self.chosen(self.node(root).children[0]);
        for (id, _) in self.uses(output) {
            let e = self.node(id);
            if matches!(e.head, Head::Apply) {
                operators.push(id);
                key.signals.push((
                    self.graph.find(id),
                    e.signals().iter().map(|i| self.graph.find(*i)).collect(),
                ));
            } else {
                key.signals.push((id, Vec::new()));
            }
        }
        for app in calls.clone().chain(operators.iter().copied()) {
            let node = self.node(app);
            let choice = &self.graph.analysis.functions[&node.children[0]];
            let p = choice.cost.program(choice.graph.inputs() as usize);
            if p.spatial || p.structure {
                let flags = key.geometry.entry(self.domain(app)).or_default();
                flags.0 |= p.spatial;
                flags.1 |= p.structure;
            }
        }
        let shape = layouts
            .0
            .entry(key)
            .or_insert_with(|| builder.shape(|b| self.place(root, b).0));
        builder.measure(shape, |b| {
            for id in calls.chain(operators) {
                let (_, black) = self.bind(id, b);
                if let Some(color) = black {
                    b.demand_black_response(color);
                }
            }
        })
    }
}
