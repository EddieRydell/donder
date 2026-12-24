//! Cache VM schedules by native function identity and exact assignment.
//! A pending item carries root handles in the same egglog database.
use crate::{
    compose::application::{Applications, Arguments, Bound, Call},
    lower::{Body, Database},
    optimize::{Pattern, native::Term},
    vm::{Choice, candidates},
};
use donder_language::{Shared, values::Value};
use rayon::prelude::*;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Template {
    pub(crate) choices: Vec<Shared<Choice>>,
    variants: HashMap<Term, Variant>,
    used: bool,
}

#[derive(Default)]
pub(crate) struct Variant {
    pub(crate) choices: Vec<Shared<Choice>>,
    pub(crate) keep: Vec<usize>,
    used: bool,
}

#[derive(Default)]
pub(crate) struct Templates {
    pub(crate) db: Database,
    applications: Applications,
    entries: HashMap<Body, Template>,
    pending: Vec<(Body, Option<Term>)>,
}
impl Templates {
    pub(crate) fn bind(&mut self, call: &Call, args: Arguments) -> Bound {
        self.applications.bind(&mut self.db, call, args)
    }
    pub(crate) fn close_batch<'a>(
        &mut self,
        requests: impl IntoIterator<Item = (&'a Call, Arguments)>,
    ) -> Vec<(Body, Vec<Value>)> {
        let calls = self.applications.bind_all(&mut self.db, requests);
        self.db
            .project_all(&calls)
            .into_iter()
            .map(|call| self.enqueue(call))
            .collect()
    }
    pub(crate) fn intern(&mut self, call: &Bound) -> (Body, Vec<Value>) {
        let projected = self.db.project(call);
        self.enqueue(projected)
    }
    fn enqueue(&mut self, Bound { body, values }: Bound) -> (Body, Vec<Value>) {
        self.entries
            .entry(body)
            .or_insert_with(|| {
                self.pending.push((body, None));
                Template::default()
            })
            .used = true;
        (body, values)
    }
    pub(crate) fn prepare(&mut self, key: Body, pattern: &Pattern) {
        if let std::collections::hash_map::Entry::Vacant(entry) = self
            .entries
            .get_mut(&key)
            .unwrap_or_else(|| unreachable!("missing template"))
            .variants
            .entry(pattern.1)
        {
            entry.insert(Variant::default());
            self.pending.push((key, Some(pattern.1)));
        }
    }
    pub(crate) fn get(&mut self, key: Body) -> &Template {
        let t = self
            .entries
            .get_mut(&key)
            .unwrap_or_else(|| unreachable!("expired template"));
        t.used = true;
        t
    }
    pub(crate) fn variant(&mut self, key: Body, pattern: &Pattern) -> &Variant {
        self.prepare(key, pattern);
        self.solve();
        let v = self
            .entries
            .get_mut(&key)
            .and_then(|t| t.variants.get_mut(&pattern.1))
            .unwrap_or_else(|| unreachable!("missing variant"));
        v.used = true;
        v
    }
    /// Extract the competing implementations together. Only the selected
    /// immutable dependencies are sent to independent VM schedulers.
    pub(crate) fn solve(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let implementations = self.db.specialize(&pending);
        let jobs = implementations
            .iter()
            .map(|(b, keep)| (*b, keep.as_deref()))
            .collect::<Vec<_>>();
        let grain = super::min_job_size(jobs.len());
        let jobs = self.db.select(&jobs);
        let schedules = jobs
            .into_par_iter()
            .with_min_len(grain)
            .map(|bodies| candidates::schedule(bodies.into_iter()))
            .collect::<Vec<_>>();
        for (((body, pattern), (_, live)), choices) in
            pending.into_iter().zip(implementations).zip(schedules)
        {
            let template = self
                .entries
                .get_mut(&body)
                .unwrap_or_else(|| unreachable!("missing template"));
            if let Some(key) = pattern {
                let keep = live.unwrap_or_else(|| unreachable!("specialized formals"));
                template.variants.insert(
                    key,
                    Variant {
                        choices,
                        keep,
                        used: false,
                    },
                );
            } else {
                template.choices = choices;
            }
        }
    }
    pub(crate) fn finish(&mut self) {
        assert!(self.pending.is_empty());
        self.entries.retain(|_, t| {
            t.variants.retain(|_, v| std::mem::take(&mut v.used));
            std::mem::take(&mut t.used)
        });
    }
}
