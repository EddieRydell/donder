//! Inspection of a selected derivation. Only reachable programs are encoded.
use crate::show::Head;
use crate::show::Id;
use donder_language::values::Value;

impl crate::Compiler {
    /// Print source and residual witnesses using original child IDs. Follow
    /// the selected representatives from the root to identify live code.
    pub(crate) fn listing(&self, root: Id, out: &mut String) {
        use std::fmt::Write;
        let mut stack = vec![root];
        let mut live = std::collections::HashSet::new();
        while let Some(next) = stack.pop() {
            let id = self.selection(next).unwrap_or(next);
            if live.insert(id) {
                stack.extend_from_slice(&self.node(id).children)
            }
        }
        let _ = writeln!(
            out,
            "show {root}   * reachable   id = class -> representative   operation   operands"
        );
        for (i, e) in self.nodes().enumerate() {
            let id = Id::from(i);
            if let Some(choice) = self.show.functions.get(&id) {
                let g = choice.slots.view();
                let _ = writeln!(out, "  result {:?}", choice.slots.root);
                for n in g.nodes() {
                    let _ = writeln!(
                        out,
                        "  {n:?} = {:?} {:?} {:?}",
                        g.term(n),
                        g.form(n),
                        g.args(n)
                    );
                }
            }
            if let Some(d) = self.declared(id) {
                let source = d.body();
                for n in donder_language::surface::expressions::reachable(source.graph, source.root)
                {
                    let _ = writeln!(out, "  {n:?} = {:?}", source.graph.op(n));
                }
                let _ = writeln!(
                    out,
                    "definition {id} {} {:?}",
                    d.name().as_str(),
                    d.body().graph.params()
                );
            }
            if let Head::Slots(_, args) = e.head {
                for constant in self.arg_constants(args) {
                    let value = &constant.value;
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
            }
            let mark = if live.contains(&id) { '*' } else { ' ' };
            let _ = writeln!(
                out,
                "{mark} {id} = {} -> {}   {:?}   {:?}",
                self.find(id),
                self.selection(id)
                    .map_or_else(|| "-".to_owned(), |x| x.to_string()),
                e.head,
                e.children
            );
        }
        for (i, e) in self.nodes().enumerate() {
            let id = Id::from(i);
            if matches!(e.head, Head::Execute(_)) {
                let choice = &self.show.functions[&id];
                if let Err(reason) = choice.infer() {
                    let _ = writeln!(out, "program {id} infeasible {reason:?}");
                    continue;
                }
                let _ = writeln!(
                    out,
                    "program {id}  additive {}  {} bytes  {:?}  reference {:?}",
                    choice.simple_score(),
                    choice.bytes(),
                    choice.cost().storage(),
                    choice.work()
                );
                if !live.contains(&id) {
                    continue;
                }
                out.push_str(&donder_language::vm::listing(choice.program().bytecode()));
            }
        }
    }
}

#[cfg(test)]
impl crate::lower::Database {
    /// Decode only for the independent tests.
    pub(crate) fn assignments(&self, pattern: crate::lower::PatternId) -> Vec<(usize, Value)> {
        let mut values: Vec<_> = self
            .pattern_entries(pattern)
            .iter()
            .map(|(k, c)| (*k, c.value.clone()))
            .collect();
        values.sort_by_key(|(k, _)| *k);
        values
    }
}
