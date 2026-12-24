//! Cache templates and variants by their graph and exact assignments.
use crate::semantics::Graph;
use crate::vm::{Choice, candidates::implementations};
use crate::{
    LowerError, Residual,
    optimize::{Pattern, frontier},
};
use donder_language::ir::Node;
use donder_language::{Shared, values::Value};
use rayon::prelude::*;
use std::collections::HashMap;

pub(crate) struct Template {
    pub(crate) graph: Graph,
    root: Node,
    pub(crate) choices: Vec<Shared<Choice>>,
    variants: HashMap<Pattern, (Option<Variant>, bool)>,
    used: bool,
}

pub(crate) struct Variant {
    pub(crate) choices: Vec<Shared<Choice>>,
    pub(crate) keep: Vec<usize>,
}

impl Template {
    pub(crate) fn sibling(&self) -> Option<usize> {
        Choice::sibling(&self.choices)
    }

    pub(crate) fn variant(&mut self, key: &Pattern) -> Option<&Variant> {
        let (choice, used) = self.variants.entry(key.clone()).or_insert_with_key(|p| {
            let variant =
                p.clone()
                    .specialize(&self.graph, self.root)
                    .map(|(graph, root, keep)| Variant {
                        choices: implementations(graph, root),
                        keep,
                    });
            (variant, true)
        });
        *used = true;
        choice.as_ref()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key(u64, usize);

#[derive(Default)]
pub(crate) struct Templates(HashMap<u64, Vec<Template>>);
impl Templates {
    pub(crate) fn intern(&mut self, expr: &Residual) -> Result<(Key, Vec<Value>), LowerError> {
        Ok(self
            .intern_all([frontier(expr)?])
            .pop()
            .unwrap_or_else(|| unreachable!("one template")))
    }

    /// Give each distinct graph a key in source order before solving it.
    /// Complete every new entry before handing any of the keys to the show.
    pub(crate) fn intern_all(
        &mut self,
        expressions: impl IntoIterator<Item = Residual>,
    ) -> Vec<(Key, Vec<Value>)> {
        let mut pending = Vec::new();
        let mut bindings = Vec::new();
        for Residual {
            graph,
            root,
            values,
        } in expressions
        {
            let hash = graph.fingerprint(root);
            let entries = self.0.entry(hash).or_default();
            let index = entries
                .iter()
                .position(|e| root == e.root && graph.same_structure(&e.graph))
                .unwrap_or_else(|| {
                    let index = entries.len();
                    entries.push(Template {
                        graph: graph.snapshot(),
                        root,
                        choices: Vec::new(),
                        variants: HashMap::new(),
                        used: true,
                    });
                    pending.push((Key(hash, index), graph, root));
                    index
                });
            entries[index].used = true;
            bindings.push((Key(hash, index), values));
        }
        let grain = super::min_job_size(pending.len());
        let solved = pending
            .into_par_iter()
            .with_min_len(grain)
            .map(|(key, graph, root)| (key, implementations(graph, root)))
            .collect::<Vec<_>>();
        for (key, choices) in solved {
            self.get(key).choices = choices;
        }
        bindings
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
