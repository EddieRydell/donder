//! Inspection of a selected derivation. Only reachable programs are encoded.
use crate::show::{Id, ShowNode};
use donder_language::values::Value;

fn write_node_summary(out: &mut String, node: &ShowNode) {
    use std::fmt::Write;
    let mut children = Vec::new();
    node.for_each_child(|c| children.push(c));
    match node {
        ShowNode::Lambda { env, .. } => {
            let _ = write!(out, "Lambda({env:?})   {children:?}");
        }
        ShowNode::BoundArguments { serial, arity, .. } => {
            let _ = write!(out, "BoundArguments({serial}, {arity})   {children:?}");
        }
        ShowNode::Placement {
            target,
            pixel_count,
            duration_bits,
            kind,
        } => {
            let _ = write!(
                out,
                "Placement({target:?}, {pixel_count:?}, {duration_bits:?}, {kind:?})   {children:?}"
            );
        }
        ShowNode::Slots { dark, args, .. } => {
            let _ = write!(out, "Slots({dark:?}, {args:?})   {children:?}");
        }
        ShowNode::Timing(start, duration) => {
            let _ = write!(out, "Timing({start}, {duration})   {children:?}");
        }
        ShowNode::Snapshot(index) => {
            let _ = write!(out, "Snapshot({index})   {children:?}");
        }
        ShowNode::Invoke { .. } => {
            let _ = write!(out, "Invoke   {children:?}");
        }
        ShowNode::Calls(_) => {
            let _ = write!(out, "Calls   {children:?}");
        }
        ShowNode::Execute { local, .. } => {
            let _ = write!(out, "Execute({local})   {children:?}");
        }
        ShowNode::Clip {
            serial,
            event,
            voice,
            ..
        } => {
            let _ = write!(out, "Clip({serial}, {event:?}, {voice})   {children:?}");
        }
        ShowNode::Layer { index, enabled, .. } => {
            let _ = write!(out, "Layer({index}, {enabled})   {children:?}");
        }
        ShowNode::Mix(_) => {
            let _ = write!(out, "Mix   {children:?}");
        }
        ShowNode::Black => {
            let _ = write!(out, "Black   {children:?}");
        }
        ShowNode::Show { .. } => {
            let _ = write!(out, "Show   {children:?}");
        }
    }
}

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
                self.raw_node(id).for_each_child(|c| stack.push(c));
            }
        }
        let _ = writeln!(
            out,
            "show {root}   * reachable   id = class -> representative   operation   operands"
        );
        let count = self.node_count();
        for i in 0..count {
            let id = Id::from(i);
            let node = self.raw_node(id);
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
            if let ShowNode::Slots { args, .. } = *node {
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
            let _ = write!(
                out,
                "{mark} {id} = {} -> {}   ",
                self.find(id),
                self.selection(id)
                    .map_or_else(|| "-".to_owned(), |x| x.to_string()),
            );
            write_node_summary(out, node);
            out.push('\n');
        }
        for i in 0..count {
            let id = Id::from(i);
            if matches!(self.raw_node(id), ShowNode::Execute { .. }) {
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
impl crate::database::Database {
    /// Decode only for the independent tests.
    pub(crate) fn assignments(&self, pattern: crate::database::PatternId) -> Vec<(usize, Value)> {
        let mut values: Vec<_> = self
            .pattern_entries(pattern)
            .iter()
            .map(|(k, c)| (*k, c.value.clone()))
            .collect();
        values.sort_by_key(|(k, _)| *k);
        values
    }
}
