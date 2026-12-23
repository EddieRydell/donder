//! Place the selected closed expressions. Only selected Execute nodes
//! reach the binary encoder. IDs for clips and voices are issued in order.
use crate::show::Head;
use crate::show::View;
use donder_language::values::Color;
use donder_runtime::builder::{ShowBuilder, SignalHandle};
use crate::show::Id;
use std::collections::HashMap;

impl View<'_> {
    pub(crate) fn bind<'id>(
        &self,
        id: Id,
        placement: &crate::vm::pipeline::Placement<'id>,
        builder: &mut ShowBuilder<'id>,
    ) -> (donder_runtime::builder::BindingHandle<'id>, Option<Color>) {
        let app = self.node(id);
        let (black, params) = self.slots(id);
        let f = app.children[0];
        let function = &self.graph.bindings.functions[&f];
        let demand = function.cost().program(function.graph.inputs() as usize);
        (
            builder.bind_ir(
                usize::from(f),
                demand,
                params.map(|p| placement.argument(p)),
                || function.program().clone(),
            ),
            black,
        )
    }
}

impl crate::show::Module {
    pub(crate) fn place<'id>(
        self,
        root: Id,
        selected: &HashMap<Id, Id>,
        builder: &mut ShowBuilder<'id>,
        placement: crate::vm::pipeline::Placement<'id>,
    ) -> Option<SignalHandle<'id>> {
        let view = View {
            module: &self,
            selected,
        };
        let roots = &view.node(root).children;
        let output = view.chosen(roots[0]);
        let mut handles = HashMap::new();
        for &id in &roots[1..] {
            let e = view.node(id);
            let Head::Clip(_, event, voice) = e.head else {
                continue;
            };
            let (start, duration) = view.timing(id);
            let (program, _) = view.bind(view.chosen(e.children[0]), &placement, builder);
            let handle = builder.bound_clip(
                event,
                program,
                start,
                duration,
                placement.targets[view.target(e.children[0]) as usize],
            );
            for &s in &e.children[2..] {
                let Head::Snapshot(index) = view.node(s).head else {
                    unreachable!("snapshot")
                };
                let (automation, word) = placement.snapshots[index];
                builder.snapshot(handle, automation, word);
            }
            if voice {
                builder.voice(handle);
            }
            handles.insert(id, handle);
        }
        let mut signals = HashMap::new();
        for (id, _) in view.uses(output) {
            let e = view.node(id);
            let signal = match e.head {
                Head::Apply => {
                    let (program, black) = view.bind(id, &placement, builder);
                    builder
                        .bound_operator(program, black, |i| signals[&view.chosen(e.signals()[i])])
                }
                Head::Mix => builder.mix(e.signals().iter().map(|x| signals[&view.chosen(*x)])),
                Head::Layer(_, enabled) => {
                    builder.layer(enabled, e.children.iter().map(|x| handles[x]))
                }
                Head::Black => continue,
                _ => unreachable!("non-signal at output"),
            };
            signals.insert(id, signal);
        }
        // Dormant layers still own clips and console state.
        for &id in &roots[1..] {
            let e = view.node(id);
            if let Head::Layer(_, enabled) = e.head
                && !signals.contains_key(&id)
            {
                builder.layer(enabled, e.children.iter().map(|x| handles[x]));
            }
        }
        if let Some(program) = placement.console {
            builder.install_console(*program);
        }
        signals.get(&output).copied()
    }
}
