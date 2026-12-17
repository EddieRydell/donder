//! A prepared graph describes a family of programs. Bindings can differ
//! without redoing instruction selection or register allocation. An identity
//! is worth baking only if refolding makes the emitted program cheaper.
use super::{Instance, LowerError, Prepared, allocate};
use donder_language::ir::{Domain, Graph, Node, Op, Rebuild, Substitute};
use donder_runtime_types::{Program, Shared, Type, Value};
use std::collections::HashMap;

fn emit(graph: Graph, root: Node) -> Result<Program, LowerError> {
    let inputs = graph.inputs() as usize;
    Ok(Program {
        inputs,
        bytecode: allocate(graph, root)?.encode(),
    })
}

pub(super) fn generic(graph: Graph, root: Node) -> Program {
    emit(graph, root)
        .unwrap_or_else(|error| unreachable!("checked definitions fit their banks: {error:?}"))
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

    fn specialize(&mut self, graph: &Graph, root: Node, base: &Program) -> Option<Program> {
        if self.0.is_empty() {
            return None;
        }
        let mut target = Graph::new(graph.params().to_vec(), graph.inputs());
        let result = Rebuild::new(graph).node(&mut target, root, self).ok()?;
        let program = emit(target, result).ok()?;
        let (a, b) = (&base.bytecode, &program.bytecode);
        if !crate::work::Storage::of(b).fits(crate::work::Storage::of(a))
            || b.resources != a.resources
            || b.enums != a.enums
            || b.code == a.code
        {
            return None;
        }
        Some(program)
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
        let Prepared {
            graph,
            root,
            values,
        } = self.prepared();
        let mut pattern = Pattern::new(&graph, &values);
        let program = if pattern.0.is_empty() {
            generic(graph, root)
        } else {
            let base = generic(graph.clone(), root);
            pattern
                .specialize(&graph, root, &base)
                .filter(|p| {
                    super::extract::estimate((&p.bytecode).into())
                        < super::extract::estimate((&base.bytecode).into())
                })
                .unwrap_or(base)
        };
        super::Lowered { program, values }
    }
}

/// Only identity slots are invariant across all uses of this alternative.
/// Keep ordinary bindings abstract, even when the first use has a literal.
pub(crate) struct Variant {
    pub(crate) program: Shared<Program>,
    pub(crate) facts: Box<[Option<u32>]>,
}

impl Pattern {
    fn variant(&self, p: Program) -> Shared<Variant> {
        let mut facts = Vec::new();
        for &(slot, id) in &self.0 {
            let i = slot as usize;
            let word = donder_runtime_types::bytecode::param_bank(&p.bytecode.params, i) as usize;
            let one = id == Identity::One;
            // The zero pattern includes both signs for floats.
            let bits = if p.bytecode.params[i] == Type::Int {
                Some(u32::from(one))
            } else if one {
                Some(1f32.to_bits())
            } else {
                None
            };
            facts.resize(word + 1, None);
            facts[word] = bits;
        }
        Shared::new(Variant {
            program: Shared::new(p),
            facts: facts.into_boxed_slice(),
        })
    }
}

struct Template {
    graph: Graph,
    root: Node,
    base: Shared<Program>,
    choices: Vec<(Pattern, Option<Shared<Variant>>)>,
}

#[derive(Default)]
pub(crate) struct Templates(HashMap<u64, Vec<Template>>);

impl Templates {
    pub(crate) fn programs(
        &mut self,
        instance: &Instance,
        specialize: bool,
    ) -> (Shared<Program>, Option<Shared<Variant>>, Vec<Value>) {
        let Prepared {
            graph,
            root,
            values,
        } = instance.prepared();
        let entries = self.0.entry(graph.fingerprint(root)).or_default();
        let index = entries
            .iter()
            .position(|e| root == e.root && graph.same_structure(&e.graph))
            .unwrap_or_else(|| {
                let base = Shared::new(generic(graph.clone(), root));
                entries.push(Template {
                    graph,
                    root,
                    base,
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
            let choice = pattern
                .specialize(&t.graph, root, &t.base)
                .map(|p| pattern.variant(p));
            t.choices.push((pattern, choice.clone()));
            choice
        };
        (t.base.clone(), fast, values)
    }
}
