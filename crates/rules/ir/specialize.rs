//! A prepared graph describes a family of programs. Bindings can differ
//! without redoing instruction selection or scratch placement. An identity
//! is worth baking only if refolding makes the scheduled graph cheaper.
use super::Choice;
use super::{Instance, allocate};
use donder_language::ir::{Domain, Graph, Node, Op, Rebuild, Substitute};
use donder_runtime_types::{Program, Shared, Type, Value};
use std::collections::HashMap;

pub(super) fn generic(graph: Graph, root: Node) -> Program {
    compiled(graph, root).encode()
}

fn compiled(graph: Graph, root: Node) -> Choice {
    allocate(graph, root).unwrap_or_else(|error| {
        unreachable!("checked definitions fit their scratch layouts: {error:?}")
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Identity {
    Zero,
    One,
}

/// The complete specialization key within one template. Never bake a live
/// or automated slot. The binding layout stays identical for either program.
#[derive(PartialEq, Eq)]
struct Pattern(Vec<(u32, Identity)>);

impl Pattern {
    fn new(graph: &Graph, values: &[Value]) -> Self {
        let mut slots = Vec::new();
        for (i, (p, v)) in graph.params().iter().zip(values).enumerate() {
            if p.domain != Domain::PARAM {
                continue;
            }
            let id = match (&p.ty, v) {
                (Type::Float, Value::Float(0.0)) | (Type::Int, Value::Int(0)) => Identity::Zero,
                (Type::Float, Value::Float(1.0)) | (Type::Int, Value::Int(1)) => Identity::One,
                _ => continue,
            };
            slots.push((i as u32, id));
        }
        Self(slots)
    }

    fn specialize(&mut self, graph: &Graph, root: Node, base: &Choice) -> Option<Choice> {
        if self.0.is_empty() {
            return None;
        }
        let mut target = Graph::new(graph.params().to_vec(), graph.inputs());
        let result = Rebuild::new(graph).node(&mut target, root, self).ok()?;
        let choice = allocate(target, result).ok()?;
        choice.layout.compatible(&base.layout).then_some(choice)
    }
}
impl Substitute for Pattern {
    fn param(&mut self, target: &mut Graph, index: u32) -> Node {
        let Ok(i) = self.0.binary_search_by_key(&index, |&(slot, _)| slot) else {
            return target.add(Op::Param(index));
        };
        let value = i32::from(self.0[i].1 == Identity::One);
        if target.params()[index as usize].ty == Type::Int {
            target.int(value)
        } else {
            target.float(value as f32)
        }
    }
}

impl Instance {
    /// Inspect the most specialized candidate eligible for a single use.
    /// A sequence may instead choose the shared template under its budget.
    pub fn lower_specialized(&self) -> super::Lowered {
        let Instance {
            graph,
            root,
            values,
        } = self.prepared();
        let mut pattern = Pattern::new(&graph, &values);
        let program = if pattern.0.is_empty() {
            generic(graph, root)
        } else {
            let base = compiled(graph.clone(), root);
            pattern
                .specialize(&graph, root, &base)
                .filter(|other| other.price() < base.price())
                .unwrap_or(base)
                .encode()
        };
        super::Lowered { program, values }
    }
}

struct Template {
    graph: Graph,
    root: Node,
    base: Shared<Choice>,
    choices: Vec<(Pattern, Option<Shared<Choice>>)>,
}

#[derive(Default)]
pub(crate) struct Templates(HashMap<u64, Vec<Template>>);

impl Templates {
    pub(crate) fn programs(
        &mut self,
        instance: &Instance,
        specialize: bool,
    ) -> (Shared<Choice>, Option<Shared<Choice>>, Vec<Value>) {
        let Instance {
            graph,
            root,
            values,
        } = instance.prepared();
        let entries = self.0.entry(graph.fingerprint(root)).or_default();
        let index = entries
            .iter()
            .position(|e| root == e.root && graph.same_structure(&e.graph))
            .unwrap_or_else(|| {
                let program = compiled(graph.clone(), root);
                entries.push(Template {
                    graph,
                    root,
                    base: Shared::new(program),
                    choices: Vec::new(),
                });
                entries.len() - 1
            });
        let t = &mut entries[index];
        if !specialize {
            return (t.base.clone(), None, values);
        }
        let mut pattern = Pattern::new(&t.graph, &values);
        let fast = if pattern.0.is_empty() {
            None
        } else if let Some((_, choice)) = t.choices.iter().find(|(key, _)| *key == pattern) {
            choice.clone()
        } else {
            let choice = pattern.specialize(&t.graph, root, &t.base).map(Shared::new);
            t.choices.push((pattern, choice.clone()));
            choice
        };
        (t.base.clone(), fast, values)
    }
}
