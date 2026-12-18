//! Emit the selected closed expressions. Only selected Execute nodes
//! reach the binary encoder. IDs for clips and voices are issued in order.
use crate::ir::Module;
use donder_language::ir::Head;
use donder_runtime::{ShowBuilder, SignalHandle};
use donder_runtime_types::{BoundProgram, Color};
use egg::Id;
use std::collections::HashMap;

impl<'id> Module<'id> {
    fn bind(&self, id: Id) -> (BoundProgram, Option<Color>) {
        let app = self.node(self.chosen(id));
        let Head::Slots(has_black) = self.node(app.children[1]).head else {
            unreachable!("unbound function")
        };
        let slots = &self.node(app.children[1]).children[1..];
        let black = has_black.then(|| match self.value(slots[0]) {
            donder_runtime_types::Value::Color(c) => *c,
            _ => unreachable!("black response"),
        });
        let values = slots[usize::from(has_black)..]
            .iter()
            .map(|&id| self.value(id).clone())
            .collect();
        let function = &self.functions[&app.children[0]];
        (BoundProgram::new(function.program().clone(), values), black)
    }

    pub(crate) fn emit(
        self,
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
            let (program, _) = self.bind(e.children[0]);
            let handle = builder.clip(event, &program, start, duration, self.target(e.children[0]));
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
                    let (program, black) = self.bind(id);
                    builder.operator(&program, black, |i| signals[&self.chosen(e.signals()[i])])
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
