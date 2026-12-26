//! Cost judgment on the reachable signal DAG. A result frame is live from
//! its definition through its last read. No buffer numbers are needed.
use crate::show::Head;
use crate::show::Id;
use donder_runtime::builder::{BindingCost, ImageCost, TargetHandle};
use std::collections::HashMap;

impl crate::Compiler {
    pub(crate) fn binding_cost<'id>(
        &self,
        id: Id,
        placement: &crate::vm::pipeline::Placement<'id>,
        target: Option<TargetHandle<'id>>,
        cost: &mut ImageCost<'_, 'id>,
    ) -> BindingCost {
        let app = self.node(id);
        let f = app.children[0];
        let function = &self.show.functions[&f];
        let (black, params) = self.slots(id);
        cost.binding(
            target,
            usize::from(f),
            function.cost().program(function.slots.inputs as usize),
            function
                .slots
                .params
                .iter()
                .zip(&params)
                .map(|p| placement.argument(p)),
            black,
        )
    }
}

#[derive(Default)]
pub(crate) struct SignalCost {
    pub(crate) widths: Vec<(usize, usize)>,
    pub(crate) bindings: Vec<BindingCost>,
}

impl crate::Compiler {
    pub(crate) fn signal_cost<'id>(
        &self,
        output: Id,
        placement: &crate::vm::pipeline::Placement<'id>,
        cost: &mut ImageCost<'_, 'id>,
    ) -> SignalCost {
        let mut signal = SignalCost::default();
        let mut live = 0;
        let mut uses = HashMap::new();
        for (id, n) in self.uses(self.chosen(output)) {
            let e = self.node(id);
            if e.head == Head::Black {
                continue;
            }
            if e.head == Head::Invoke {
                signal
                    .bindings
                    .push(self.binding_cost(id, placement, None, cost));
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
