//! Cost judgment on the reachable signal DAG. A result frame is live from
//! its definition through its last read. No buffer numbers are needed.
use crate::show::{Id, ShowNode};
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
        let ShowNode::Invoke { func: f, .. } = *self.raw_node(id) else {
            unreachable!("expected Invoke")
        };
        let function = &self.show.functions[&f];
        let (black, params) = self.slot_constants(id);
        cost.binding(
            target,
            usize::from(f),
            function.cost().program(function.slots.inputs as usize),
            function
                .slots
                .params
                .iter()
                .zip(params.iter().map(|c| &c.value))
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
            let e = self.raw_node(id);
            if matches!(e, ShowNode::Black) {
                continue;
            }
            if matches!(e, ShowNode::Invoke { .. }) {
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
