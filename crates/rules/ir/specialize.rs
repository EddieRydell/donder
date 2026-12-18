//! Partial application specializes a subset of the fixed frontier. All
//! witnesses keep the same argument, resource, and scratch contract.
use super::{Choice, LowerError, Residual, allocate, frontier};
use donder_language::ir::{Domain, Graph, Node, Rebuild, Substitute};
use donder_runtime_types::{Shared, Value};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Scalar {
    Int(i32),
    Float(u32),
}

impl Scalar {
    fn identity(self) -> bool {
        match self {
            Self::Int(i) => i == 0 || i == 1,
            Self::Float(bits) => matches!(f32::from_bits(bits), 0.0 | 1.0),
        }
    }
}

/// Sorted by formal index. Float bits retain signed zero.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Pattern(pub(crate) Vec<(u32, Scalar)>);

impl Pattern {
    pub(crate) fn fixed(graph: &Graph, values: &[Value]) -> Self {
        Self(
            graph
                .params()
                .iter()
                .zip(values)
                .enumerate()
                .filter_map(|(i, (p, v))| {
                    if p.domain != Domain::PARAM {
                        return None;
                    }
                    Some((
                        i as u32,
                        match v {
                            Value::Int(n) => Scalar::Int(*n),
                            Value::Float(n) if n.is_finite() => Scalar::Float(n.to_bits()),
                            _ => return None,
                        },
                    ))
                })
                .collect(),
        )
    }
    pub(crate) fn identities(&self) -> Self {
        Self(
            self.0
                .iter()
                .copied()
                .filter(|(_, n)| n.identity())
                .collect(),
        )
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
        let Ok(i) = self.0.binary_search_by_key(&index, |(slot, _)| *slot) else {
            return target.add(donder_language::ir::Op::Param(index));
        };
        match self.0[i].1 {
            Scalar::Int(n) => target.int(n),
            Scalar::Float(n) => target.float(f32::from_bits(n)),
        }
    }
}

pub(crate) struct Template {
    pub(crate) graph: Graph,
    root: Node,
    pub(crate) base: Shared<Choice>,
    variants: HashMap<Pattern, (Option<Shared<Choice>>, bool)>,
    used: bool,
}

impl Template {
    pub(crate) fn variant(&mut self, key: &Pattern) -> Option<Shared<Choice>> {
        let (choice, used) = self.variants.entry(key.clone()).or_insert_with_key(|p| {
            (
                p.clone()
                    .specialize(&self.graph, self.root, &self.base)
                    .map(Shared::new),
                true,
            )
        });
        *used = true;
        choice.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key(u64, usize);

#[derive(Default)]
pub(crate) struct Templates(HashMap<u64, Vec<Template>>);
impl Templates {
    pub(crate) fn intern(&mut self, expr: &Residual) -> Result<(Key, Vec<Value>), LowerError> {
        let Residual {
            graph,
            root,
            values,
        } = frontier(expr)?;
        let hash = graph.fingerprint(root);
        let entries = self.0.entry(hash).or_default();
        let index = if let Some(index) = entries
            .iter()
            .position(|e| root == e.root && graph.same_structure(&e.graph))
        {
            index
        } else {
            let base = Shared::new(allocate(graph.clone(), root)?);
            entries.push(Template {
                graph,
                root,
                base,
                variants: HashMap::new(),
                used: true,
            });
            entries.len() - 1
        };
        entries[index].used = true;
        Ok((Key(hash, index), values))
    }
    pub(crate) fn get(&mut self, key: Key) -> &mut Template {
        let Some(entries) = self.0.get_mut(&key.0) else {
            unreachable!("expired template")
        };
        let entry = &mut entries[key.1];
        entry.used = true;
        entry
    }
    pub(crate) fn finish(&mut self) {
        self.0.retain(|_, bucket| {
            let mut keep = false;
            for t in bucket {
                keep |= std::mem::take(&mut t.used);
                t.variants.retain(|_, (_, used)| std::mem::take(used));
            }
            keep
        });
    }
}
