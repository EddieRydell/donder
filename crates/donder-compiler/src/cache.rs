//! Memoize the rewrite of an application to a residual template and its
//! operands. Recompute demand, placement prices and image decisions per show.
use crate::{
    compose::application::{Arguments, Call},
    lower::Body,
};
mod templates;
use donder_language::{Shared, values::Value};
use egglog::util::IndexSet;
use rayon::prelude::*;
use std::collections::HashMap;

pub(crate) use templates::Templates;

type Binding = (Body, Shared<Vec<Value>>);

/// Hard limits in bytes, inclusive. None leaves a resource unconstrained.
#[derive(Clone, Copy, Debug, Default)]
pub struct VmTarget {
    pub image_limit: Option<usize>,
    pub workspace_limit: Option<usize>,
}

#[derive(Default)]
pub struct Compiler {
    pub(crate) target: VmTarget,
    pub(crate) templates: Templates,
    clips: HashMap<Shared<Call>, CachedClip>,
    generation_limit: Option<usize>,
}
struct CachedClip {
    binding: Binding,
    used: bool,
}

enum Request {
    Hit(Binding),
    Pending(usize),
}

// Keep small batches on the caller.
const PARALLEL_AT: usize = 64;

fn min_job_size(count: usize) -> usize {
    if count < PARALLEL_AT { PARALLEL_AT } else { 1 }
}

impl Compiler {
    pub fn new(target: VmTarget) -> Self {
        Self {
            target,
            ..Self::default()
        }
    }
    pub(crate) fn finish(&mut self) {
        self.clips
            .retain(|_, entry| std::mem::take(&mut entry.used));
        self.templates.finish();
        // An egglog database retains old terms and their proofs. Bound edit
        // history by one additional show's worth of rows. All native handles
        // die with the database, after the VM has taken its own immutable image.
        let rows = self.templates.db.eg.num_tuples();
        let limit = self
            .generation_limit
            .get_or_insert_with(|| rows.saturating_mul(2));
        if rows > *limit {
            self.clips.clear();
            self.templates = Templates::default();
            self.generation_limit = None;
        }
    }
    /// Deduplicate exact invocations. Workers prepare external argument
    /// data. Submit the rows to the same egglog database in source order.
    pub(crate) fn residuals(&mut self, calls: impl Iterator<Item = Shared<Call>>) -> Vec<Binding> {
        let mut missing = IndexSet::default();
        let order = calls
            .map(|call| {
                if let Some(hit) = self.clips.get_mut(&call) {
                    hit.used = true;
                    self.templates.get(hit.binding.0);
                    Request::Hit(hit.binding.clone())
                } else {
                    let (index, _) = missing.insert_full(call);
                    Request::Pending(index)
                }
            })
            .collect::<Vec<_>>();
        let work = missing.into_iter().collect::<Vec<_>>();
        let mut bound = Vec::with_capacity(work.len());
        for batch in work.chunks(512) {
            let prepared = batch
                .par_iter()
                .with_min_len(min_job_size(batch.len()).max(16))
                .map(|call| Arguments::new(call, &[]))
                .collect::<Vec<_>>();
            let requests = batch
                .iter()
                .zip(prepared)
                .map(|(call, args)| (&**call, args));
            bound.extend(
                self.templates
                    .close_batch(requests)
                    .into_iter()
                    .map(|(body, values)| (body, Shared::new(values))),
            );
        }
        // These are semantic closures. Schedule the pending bodies together
        // with the first substitutions after the whole demand is known.
        for (call, binding) in work.into_iter().zip(&bound) {
            self.clips.insert(
                call,
                CachedClip {
                    binding: binding.clone(),
                    used: true,
                },
            );
        }
        order
            .into_iter()
            .map(|request| match request {
                Request::Hit(hit) => hit,
                Request::Pending(index) => bound[index].clone(),
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn residual(&mut self, call: Shared<Call>) -> Binding {
        let mut bindings = self.residuals(std::iter::once(call));
        self.templates.solve();
        bindings.pop().unwrap_or_else(|| unreachable!("one clip"))
    }
}
