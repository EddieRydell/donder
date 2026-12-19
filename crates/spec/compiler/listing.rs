//! Inspection of a selected derivation. Only reachable programs are encoded.
use crate::ir::View;
use donder_language::ir::{Graph, Head, Node};
use donder_runtime_types::Value;
use egg::Id;

impl View<'_, '_> {
    /// Print source and residual witnesses using original child IDs. Follow
    /// the selected representatives from the root to identify live code.
    pub(crate) fn listing(&self, root: Id, out: &mut String) {
        use std::fmt::Write;
        if let Some(console) = &self.console {
            let _ = writeln!(out, "{console:#?}");
        }
        let mut stack = vec![root];
        let mut live = std::collections::HashSet::new();
        while let Some(next) = stack.pop() {
            let id = self.chosen(next);
            if live.insert(id) {
                stack.extend_from_slice(&self.node(id).children)
            }
        }
        let _ = writeln!(
            out,
            "show {root}   * reachable   id = class -> representative   operation   operands"
        );
        for (i, e) in self.graph.nodes().iter().enumerate() {
            let id = Id::from(i);
            let body = |out: &mut String, g: &Graph, root: Node| {
                let _ = writeln!(out, "  root {root:?}");
                for n in donder_language::ir::reachable(g, root) {
                    let _ = writeln!(out, "  {n:?} = {:?}", g.op(n));
                }
            };
            if let Some(choice) = self.graph.analysis.functions.get(&id) {
                body(out, &choice.graph, choice.root);
            }
            if let Some(d) = self.definitions.get(&id) {
                body(out, d.body().graph, d.body().root);
                let _ = writeln!(
                    out,
                    "definition {id} {} {:?}",
                    d.name().as_str(),
                    d.body().graph.params()
                );
            }
            if let Head::Literal(_) = e.head {
                let value = self.value(id);
                if matches!(
                    value,
                    Value::Int(_)
                        | Value::Bool(_)
                        | Value::Float(_)
                        | Value::Color(_)
                        | Value::Enum(_)
                ) {
                    let _ = writeln!(out, "literal {id} {value:?}");
                }
            }
            let mark = if live.contains(&id) { '*' } else { ' ' };
            let _ = writeln!(
                out,
                "{mark} {id} = {} -> {}   {:?}   {:?}",
                self.graph.find(id),
                self.chosen(id),
                e.head,
                e.children
            );
        }
        for (i, e) in self.graph.nodes().iter().enumerate() {
            let id = Id::from(i);
            if matches!(e.head, Head::Execute(_)) {
                let choice = &self.graph.analysis.functions[&id];
                if let Err(reason) = choice.infer() {
                    let _ = writeln!(out, "program {id} infeasible {reason:?}");
                    continue;
                }
                let _ = writeln!(
                    out,
                    "program {id}  {:?}  {} bytes  {:?}  {:?}",
                    choice.price(),
                    choice.bytes(),
                    choice.cost().storage(),
                    choice.work()
                );
                if !live.contains(&id) {
                    continue;
                }
                out.push_str(&donder_runtime_types::bytecode::listing(
                    &choice.program().bytecode,
                ));
            }
        }
    }
}
