//! Emit the selected closed expressions. Only selected Execute nodes
//! reach the binary encoder. IDs for clips and voices are issued in order.
use crate::ir::Module;
use donder_language::ir::Head;
use donder_runtime::{ShowBuilder, SignalHandle};
use donder_runtime_types::{BoundProgram, Color};
use egg::Id;
use std::collections::HashMap;

impl<'id> Module<'_, 'id> {
    fn bind(&self, id: Id) -> (BoundProgram, Option<Color>) {
        let app = self.node(self.chosen(id));
        let Head::Values(index) = self.node(app.children[1]).head else {
            unreachable!("unbound function")
        };
        let args = &self.arguments[index];
        let function = &self.functions[&app.children[0]];
        (
            BoundProgram::new(function.program().clone(), args.values.to_vec()),
            args.black,
        )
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
            let Head::Clip(i) = e.head else { continue };
            let site = &self.sites[i];
            let (program, _) = self.bind(e.children[0]);
            let handle = builder.clip(site.id, &program, site.start, site.duration, site.target);
            for &(automation, word) in &site.snapshots {
                builder.snapshot(handle, automation, word);
            }
            voices.push(site.voice.then(|| builder.voice(handle)));
            handles.insert(id, handle);
        }
        let mut signals = HashMap::new();
        for &id in &roots[1..] {
            let e = self.node(id);
            if let Head::Layer(i) = e.head {
                signals.insert(
                    id,
                    builder.layer(self.enabled[i], e.children.iter().map(|x| handles[x])),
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
                Head::Layer(_) | Head::Black => continue,
                _ => unreachable!("non-signal at output"),
            };
            signals.insert(id, signal);
        }
        (signals.get(&output).copied(), voices)
    }
}
