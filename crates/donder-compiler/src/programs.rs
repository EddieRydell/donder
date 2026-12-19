//! Memoize the rewrite of an application to a residual template and its
//! operands. Recompute demand, placement prices and image decisions per show.
use crate::{
    CompileError,
    optimize::application::Call,
    optimize::{Key, Templates},
};
use donder_language::{Shared, Value};
use std::collections::HashMap;

pub use crate::extraction::ShowCost;

#[derive(Default)]
pub struct Compiler {
    pub(crate) target: crate::work::Target,
    pub(crate) selected: Option<crate::work::Estimate>,
    pub(crate) specialization_bytes: Option<usize>,
    pub(crate) frontier: Vec<ShowCost>,
    pub(crate) policy: Option<fn(&ShowCost) -> u128>,
    pub(crate) templates: Templates,
    clips: HashMap<Shared<Call>, CachedClip>,
}
struct CachedClip {
    key: Key,
    values: Shared<Vec<Value>>,
    used: bool,
}
impl Compiler {
    pub fn with_target(target: crate::work::Target) -> Self {
        Self {
            target,
            ..Default::default()
        }
    }
    /// The previous winner, before converting counters to the target score.
    pub fn estimate(&self) -> Option<&crate::work::Estimate> {
        self.selected.as_ref()
    }
    pub fn set_target(&mut self, target: crate::work::Target) {
        self.target = target;
        self.frontier.clear();
        self.selected = None;
    }
    pub fn set_specialization_budget(&mut self, bytes: usize) {
        self.specialization_bytes = Some(bytes);
    }

    /// Nondominated complete implementations from the last compilation.
    pub fn frontier(&self) -> &[ShowCost] {
        &self.frontier
    }

    /// Choose a minimum of a target-specific monotone loss on the frontier.
    pub fn with_policy(loss: fn(&ShowCost) -> u128) -> Self {
        Self {
            policy: Some(loss),
            ..Self::default()
        }
    }

    /// Additional total image bytes over the reference implementation.
    pub fn with_specialization_budget(bytes: usize) -> Self {
        Self {
            specialization_bytes: Some(bytes),
            ..Self::default()
        }
    }
    pub(crate) fn finish(&mut self) {
        self.clips
            .retain(|_, entry| std::mem::take(&mut entry.used));
        self.templates.finish();
    }
    pub(crate) fn residual(
        &mut self,
        call: Shared<Call>,
    ) -> Result<(Key, Shared<Vec<Value>>), CompileError> {
        if let Some(hit) = self.clips.get_mut(&call) {
            hit.used = true;
            self.templates.get(hit.key);
            return Ok((hit.key, hit.values.clone()));
        }
        let (key, values) = self
            .templates
            .intern(&call.reduce()?)
            .map_err(|e| CompileError::limit(&call.definition, e))?;
        let values = Shared::new(values);
        self.clips.insert(
            call,
            CachedClip {
                key,
                values: values.clone(),
                used: true,
            },
        );
        Ok((key, values))
    }
}
