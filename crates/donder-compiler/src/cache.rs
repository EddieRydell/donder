//! Memoize the rewrite of an application to a residual template and its
//! operands. Recompute demand, placement prices and image decisions per show.
use crate::{TargetError, compose::application::Call};
mod templates;
use donder_language::{Shared, values::Value};
use std::collections::HashMap;
#[cfg(test)]
pub(crate) use templates::Scalar;
pub(crate) use templates::{Key, Pattern, Templates};

#[cfg_attr(
    not(any(test, feature = "tooling")),
    expect(unreachable_pub, reason = "exported only by compiler tooling")
)]
pub use crate::vm::extraction::ShowCost;

/// Hard limits in bytes, inclusive. None leaves a resource unconstrained.
#[derive(Clone, Copy, Debug, Default)]
pub struct VmTarget {
    pub image_limit: Option<usize>,
    pub workspace_limit: Option<usize>,
}

#[derive(Default)]
pub struct Compiler {
    pub(crate) library: crate::lower::Library,
    pub(crate) target: crate::vm::cost::Target,
    pub(crate) selected: Option<crate::vm::cost::Estimate>,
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
    pub fn new(config: VmTarget) -> Self {
        let mut target = crate::vm::cost::Target::default();
        target.image.limit = config.image_limit;
        target.workspace.limit = config.workspace_limit;
        Self {
            target,
            ..Default::default()
        }
    }
    /// The previous winner, before converting counters to the target score.
    #[cfg(any(test, feature = "tooling"))]
    pub fn estimate(&self) -> Option<&crate::vm::cost::Estimate> {
        self.selected.as_ref()
    }
    #[cfg(any(test, feature = "tooling"))]
    pub fn set_target(&mut self, target: crate::vm::cost::Target) {
        self.target = target;
        self.frontier.clear();
        self.selected = None;
    }
    #[cfg(any(test, feature = "tooling"))]
    pub fn set_specialization_budget(&mut self, bytes: usize) {
        self.specialization_bytes = Some(bytes);
    }

    /// Nondominated complete implementations from the last compilation.
    #[cfg(any(test, feature = "tooling"))]
    pub fn frontier(&self) -> &[ShowCost] {
        &self.frontier
    }

    /// Choose a minimum of a target-specific monotone loss on the frontier.
    #[cfg(any(test, feature = "tooling"))]
    pub fn with_policy(loss: fn(&ShowCost) -> u128) -> Self {
        Self {
            policy: Some(loss),
            ..Self::default()
        }
    }

    /// Additional total image bytes over the reference implementation.
    #[cfg(any(test, feature = "tooling"))]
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
    ) -> Result<(Key, Shared<Vec<Value>>), TargetError> {
        if let Some(hit) = self.clips.get_mut(&call) {
            hit.used = true;
            self.templates.get(hit.key);
            return Ok((hit.key, hit.values.clone()));
        }
        let (key, values) = self
            .templates
            .intern(&call.reduce()?)
            .map_err(|e| TargetError::limit(&call.definition, e))?;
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
