//! Memoize the rewrite of an application to a residual template and its
//! operands. Recompute demand, placement prices and image decisions per show.
use crate::{
    TargetError,
    compose::application::{Applications, Call},
};
mod templates;
#[cfg(test)]
pub(crate) use crate::optimize::Scalar;
use donder_language::{Shared, values::Value};
use egglog::util::IndexMap;
use rayon::prelude::*;
use std::collections::HashMap;

pub(crate) use templates::{Key, Template, Templates};

type Binding = (Key, Shared<Vec<Value>>);

/// Hard limits in bytes, inclusive. None leaves a resource unconstrained.
#[derive(Clone, Copy, Debug, Default)]
pub struct VmTarget {
    pub image_limit: Option<usize>,
    pub workspace_limit: Option<usize>,
}

#[derive(Default)]
pub struct Compiler {
    pub(crate) library: crate::lower::Library,
    pub(crate) target: VmTarget,
    pub(crate) templates: Templates,
    clips: HashMap<Shared<Call>, CachedClip>,
}
struct CachedClip {
    binding: Binding,
    used: bool,
}

enum Request {
    Hit(Binding),
    Pending(usize),
}

// Small batches run on the caller and lazily load the rules they use.
// With enough work to share, let Rayon steal individual calls or templates.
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
    }
    /// Deduplicate exact invocations before dispatch. Evaluate independent
    /// bindings in bounded batches and consume the results in source order,
    /// including the first error. No worker allocates a show or template ID.
    pub(crate) fn residuals(
        &mut self,
        calls: impl Iterator<Item = (Shared<Call>, Option<u32>)>,
    ) -> Result<Vec<Binding>, TargetError> {
        let mut missing = IndexMap::default();
        let order = calls
            .map(|(call, event)| {
                if let Some(hit) = self.clips.get_mut(&call) {
                    hit.used = true;
                    self.templates.get(hit.binding.0);
                    Request::Hit(hit.binding.clone())
                } else {
                    let entry = missing.entry(call);
                    let index = entry.index();
                    entry.or_insert(event);
                    Request::Pending(index)
                }
            })
            .collect::<Vec<_>>();
        let work = missing.into_iter().collect::<Vec<_>>();
        if work.len() >= PARALLEL_AT {
            crate::optimize::directed::prepare();
        }
        let mut bound = Vec::with_capacity(work.len());
        for batch in work.chunks(512) {
            let prepared = batch
                .par_iter()
                .with_min_len(min_job_size(batch.len()).max(16))
                .enumerate()
                .map_init(Applications::default, |applications, (i, (call, event))| {
                    applications.bind(call, i).map_err(|e| e.at(*event))
                })
                .collect::<Vec<_>>();
            let prepared = prepared.into_iter().collect::<Result<Vec<_>, _>>()?;
            bound.extend(self.templates.intern_all(prepared));
        }
        // These are semantic closures. Schedule the pending bodies together
        // with the first substitutions after the whole demand is known.
        for ((call, _), binding) in work.into_iter().zip(&bound) {
            self.clips.insert(
                call,
                CachedClip {
                    binding: binding.clone(),
                    used: true,
                },
            );
        }
        Ok(order
            .into_iter()
            .map(|request| match request {
                Request::Hit(hit) => hit,
                Request::Pending(index) => bound[index].clone(),
            })
            .collect())
    }

    #[cfg(test)]
    pub(crate) fn residual(&mut self, call: Shared<Call>) -> Result<Binding, TargetError> {
        let mut bindings = self.residuals(std::iter::once((call, None)))?;
        self.templates.solve();
        Ok(bindings.pop().unwrap_or_else(|| unreachable!("one clip")))
    }
}
