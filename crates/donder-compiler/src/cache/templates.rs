//! Cache templates and variants by their graph and exact assignments.
use crate::semantics::Graph;
use crate::vm::Choice;
use crate::{
    LowerError, Residual,
    optimize::{Pattern, Projection, Scope, frontier},
};
use donder_language::ir::Node;
use donder_language::{Shared, values::Value};
use rayon::prelude::*;
use std::collections::HashMap;

pub(crate) struct Template {
    pub(crate) graph: Shared<Graph>,
    pub(crate) root: Node,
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

    fn request(&mut self, p: &Pattern) -> Option<(Scope, Node, Vec<usize>)> {
        let std::collections::hash_map::Entry::Vacant(entry) = self.variants.entry(p.clone())
        else {
            return None;
        };
        // A scheduled substitution may lose its turn to a cheaper generic
        // sibling. Only an actual request from the beam keeps it cached.
        entry.insert((None, false));
        p.specialize(&self.graph, self.root)
    }

    pub(crate) fn variant(&mut self, key: &Pattern) -> Option<&Variant> {
        if let Some((graph, root, keep)) = self.request(key) {
            let solution = crate::optimize::solve(vec![(graph, root)])
                .pop()
                .unwrap_or_else(|| unreachable!("one variant"));
            let choices = solution.schedule(Some(&keep));
            self.variants
                .insert(key.clone(), (Some(Variant { choices, keep }), true));
        }
        let (choice, used) = self
            .variants
            .get_mut(key)
            .unwrap_or_else(|| unreachable!("missing variant"));
        *used = true;
        choice.as_ref()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key(u64, usize);

struct Task {
    key: Key,
    specialization: Option<(Pattern, Vec<usize>)>,
}

#[derive(Default)]
pub(crate) struct Templates {
    entries: HashMap<u64, Vec<Template>>,
    pending: Vec<(Task, (Scope, Node))>,
}
impl Templates {
    pub(crate) fn intern(&mut self, expr: &Residual) -> Result<(Key, Vec<Value>), LowerError> {
        let (graph, root, values) = frontier(expr)?;
        Ok((self.bind(graph, root), values))
    }

    fn bind(&mut self, graph: Scope, root: Node) -> Key {
        let hash = graph.fingerprint(root);
        let entries = self.entries.entry(hash).or_default();
        let index = entries
            .iter()
            .position(|e| root == e.root && graph.same_structure(&e.graph))
            .unwrap_or_else(|| {
                let index = entries.len();
                entries.push(Template {
                    graph: Shared::new((*graph).clone()),
                    root,
                    choices: Vec::new(),
                    variants: HashMap::new(),
                    used: true,
                });
                self.pending.push((
                    Task {
                        key: Key(hash, index),
                        specialization: None,
                    },
                    (graph, root),
                ));
                index
            });
        entries[index].used = true;
        Key(hash, index)
    }

    /// Give each distinct graph a key in source order before solving it.
    pub(crate) fn intern_all(
        &mut self,
        expressions: impl IntoIterator<Item = (Projection, Vec<Value>)>,
    ) -> Vec<super::Binding> {
        let mut bindings: Vec<super::Binding> = Vec::new();
        for (projection, values) in expressions {
            let key = match projection {
                Projection::Earlier(row) => bindings[row].0,
                Projection::New(input) => self.bind(input.0, input.1),
            };
            bindings.push((key, Shared::new(values)));
        }
        // Keep small tails across binding batches. A large queue can be
        // solved in parallel and release its construction state immediately.
        if self.pending.len() >= super::PARALLEL_AT {
            self.solve();
        }
        bindings
    }

    pub(crate) fn prepare(&mut self, key: Key, pattern: &Pattern) {
        if let Some((graph, root, keep)) = self.get(key).request(pattern) {
            let task = Task {
                key,
                specialization: Some((pattern.clone(), keep)),
            };
            self.pending.push((task, (graph, root)));
        }
    }

    /// Fusion needs only the semantic template and the argument pack.
    /// Solve the resulting signal and clip bodies together, before exposing
    /// physical alternatives to whole-show extraction.
    pub(crate) fn solve(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let grain = super::min_job_size(pending.len());
        const GROUP: usize = 32;
        let solved = pending
            .into_par_iter()
            .chunks(GROUP)
            .with_min_len(grain.div_ceil(GROUP))
            .flat_map_iter(|batch| {
                let (tasks, inputs): (Vec<_>, Vec<_>) = batch.into_iter().unzip();
                tasks
                    .into_iter()
                    .zip(crate::optimize::solve(inputs))
                    .map(|(task, solution)| {
                        let choices = solution.schedule(
                            task.specialization
                                .as_ref()
                                .map(|(_, keep)| keep.as_slice()),
                        );
                        (task, choices)
                    })
            })
            .collect::<Vec<_>>();
        for (task, choices) in solved {
            let template = self.get(task.key);
            if let Some((pattern, keep)) = task.specialization {
                template
                    .variants
                    .insert(pattern, (Some(Variant { choices, keep }), false));
            } else {
                template.choices = choices;
            }
        }
    }

    pub(crate) fn get(&mut self, key: Key) -> &mut Template {
        let Some(entries) = self.entries.get_mut(&key.0) else {
            unreachable!("expired template")
        };
        let entry = &mut entries[key.1];
        entry.used = true;
        entry
    }
    pub(crate) fn finish(&mut self) {
        // A binding error can end a show before its signal templates run.
        // A solve consumes the entire queue, so outstanding entries form
        // a suffix of each bucket. No completed clip points into that suffix.
        for (task, _) in self.pending.drain(..).rev() {
            assert!(task.specialization.is_none());
            let Key(hash, index) = task.key;
            let Some(bucket) = self.entries.get_mut(&hash) else {
                unreachable!("missing queued template")
            };
            assert_eq!(bucket.len(), index + 1);
            bucket.pop();
        }
        self.entries.retain(|_, bucket| {
            let mut keep = false;
            for t in bucket {
                keep |= std::mem::take(&mut t.used);
                t.variants.retain(|_, (_, used)| std::mem::take(used));
            }
            keep
        });
    }
}
