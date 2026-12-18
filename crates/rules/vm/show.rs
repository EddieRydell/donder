//! Place the selected closed expressions. Only selected Execute nodes
//! reach the binary encoder. IDs for clips and voices are issued in order.
use crate::ir::Module;
use donder_language::ir::Head;
use donder_runtime::{ShowBuilder, SignalHandle};
use donder_runtime_types::Color;
use egg::Id;
use std::collections::HashMap;

impl<'id> Module<'id> {
    pub(crate) fn bind(
        &self,
        id: Id,
        builder: &mut ShowBuilder<'id>,
    ) -> (donder_runtime::BindingHandle<'id>, Option<Color>) {
        let app = self.node(id);
        let Head::Slots(has_black) = self.node(app.children[1]).head else {
            unreachable!("unbound function")
        };
        let slots = &self.node(app.children[1]).children[1..];
        let black = has_black.then(|| match self.value(slots[0]) {
            donder_runtime_types::Value::Color(c) => *c,
            _ => unreachable!("black response"),
        });
        let f = app.children[0];
        let function = &self.graph.analysis.functions[&f];
        let args = &slots[usize::from(has_black)..];
        assert_eq!(args.len(), function.graph.params().len());
        let params = function
            .graph
            .params()
            .iter()
            .zip(args)
            .map(|(p, &id)| (&p.ty, self.value(id)));
        let demand = function.cost.program(function.graph.inputs() as usize);
        (
            builder.bind_ir(usize::from(f), demand, params, || {
                function.program().clone()
            }),
            black,
        )
    }

    pub(crate) fn place(
        &self,
        root: Id,
        builder: &mut ShowBuilder<'id>,
    ) -> (Option<SignalHandle<'id>>, Vec<Option<u16>>) {
        let roots = &self.node(root).children;
        let output = self.chosen(roots[0]);
        let mut voices = Vec::new();
        let mut handles = HashMap::new();
        for &id in &roots[1..] {
            let e = self.node(id);
            let Head::Clip(_, event, voice) = e.head else {
                continue;
            };
            let (start, duration) = self.timing(id);
            let (program, _) = self.bind(self.chosen(e.children[0]), builder);
            let handle =
                builder.bound_clip(event, program, start, duration, self.target(e.children[0]));
            for &s in &e.children[2..] {
                let Head::Snapshot(automation, word) = self.node(s).head else {
                    unreachable!("snapshot")
                };
                builder.snapshot(handle, automation, word);
            }
            voices.push(voice.then(|| builder.voice(handle)));
            handles.insert(id, handle);
        }
        let mut signals = HashMap::new();
        for &id in &roots[1..] {
            let e = self.node(id);
            if let Head::Layer(_, enabled) = e.head {
                signals.insert(
                    id,
                    builder.layer(enabled, e.children.iter().map(|x| handles[x])),
                );
            }
        }
        for (id, _) in self.uses(output) {
            let e = self.node(id);
            let signal = match e.head {
                Head::Apply => {
                    let (program, black) = self.bind(id, builder);
                    builder
                        .bound_operator(program, black, |i| signals[&self.chosen(e.signals()[i])])
                }
                Head::Mix => builder.mix(e.signals().iter().map(|x| signals[&self.chosen(*x)])),
                Head::Layer(..) | Head::Black => continue,
                _ => unreachable!("non-signal at output"),
            };
            signals.insert(id, signal);
        }
        (signals.get(&output).copied(), voices)
    }
}
