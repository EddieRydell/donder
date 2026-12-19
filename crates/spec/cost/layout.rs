//! Cost judgment on the reachable signal DAG. A result frame is live from
//! its definition through its last read. No buffer numbers are needed.
use crate::ir::{Module, View};
use donder_language::ir::Head;
use donder_runtime::{BindingCost, ImageCost, TargetHandle};
use egg::Id;
use std::collections::HashMap;

impl<'id> Module<'id> {
    pub(crate) fn binding_cost(
        &self,
        id: Id,
        target: Option<TargetHandle<'id>>,
        cost: &mut ImageCost<'_, 'id>,
    ) -> BindingCost {
        let app = self.node(id);
        let f = app.children[0];
        let function = &self.graph.analysis.functions[&f];
        let (black, params) = self.slots(id);
        cost.binding(
            target,
            usize::from(f),
            function.cost().program(function.graph.inputs() as usize),
            params,
            black,
        )
    }
}

#[derive(Default)]
pub(crate) struct SignalCost {
    pub(crate) widths: Vec<(usize, usize)>,
    pub(crate) bindings: Vec<BindingCost>,
}

impl<'id> View<'_, 'id> {
    pub(crate) fn signal_cost(&self, output: Id, cost: &mut ImageCost<'_, 'id>) -> SignalCost {
        let mut signal = SignalCost::default();
        let mut live = 0;
        let mut uses = HashMap::new();
        for (id, n) in self.uses(self.chosen(output)) {
            let e = self.node(id);
            if e.head == Head::Black {
                continue;
            }
            if e.head == Head::Apply {
                signal.bindings.push(self.binding_cost(id, None, cost));
            }
            live += 1;
            signal.widths.push((e.signals().len(), live));
            uses.insert(id, n);
            for input in e.signals() {
                let remaining = uses
                    .get_mut(&self.chosen(*input))
                    .unwrap_or_else(|| unreachable!("inputs precede readers"));
                *remaining -= 1;
                if *remaining == 0 {
                    live -= 1;
                }
            }
        }
        signal
    }
}
