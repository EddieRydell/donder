//! Memoize the rewrite of an application to a residual template and its
//! operands. Recompute demand, placement prices and image decisions per show.
use crate::{TargetError, compose::application::Call};
mod templates;
use donder_language::{Shared, values::Value};
use std::collections::HashMap;
#[cfg(test)]
pub(crate) use templates::Scalar;
pub(crate) use templates::{Key, Pattern, Templates};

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
    key: Key,
    values: Shared<Vec<Value>>,
    used: bool,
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
