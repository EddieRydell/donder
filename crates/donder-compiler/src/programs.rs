//! Memoize the rewrite of an application to a residual template and its
//! operands. Recompute demand, placement prices and image decisions per show.
use crate::{
    CompileError,
    application::Call,
    lower::{Key, Templates},
};
use donder_runtime_types::{Shared, Value};
use std::{
    collections::HashMap,
    hash::{BuildHasher, Hash, Hasher},
};

/// A nondominated complete show. Work uses the strip target's primary
/// loss weighted by active ticks. Image and workspace are separate bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShowCost {
    pub work: u128,
    pub image: usize,
    pub workspace: usize,
}

#[derive(Default)]
pub struct Compiler {
    pub(crate) specialization_bytes: Option<usize>,
    pub(crate) frontier: Vec<ShowCost>,
    pub(crate) policy: Option<fn(&ShowCost) -> u128>,
    pub(crate) templates: Templates,
    clips: HashMap<u64, Vec<CachedClip>>,
    hasher: std::hash::RandomState,
}
struct CachedClip {
    call: Call,
    key: Key,
    values: Shared<Vec<Value>>,
    used: bool,
}
impl Call {
    fn same(&self, b: &Self) -> bool {
        self.definition == b.definition
            && self.constants.same(&b.constants)
            && self.live == b.live
            && self.values.len() == b.values.len()
            && self.values.iter().zip(&b.values).all(|(a, b)| a.same(b))
            && self.automation.len() == b.automation.len()
            && self
                .automation
                .iter()
                .zip(&b.automation)
                .all(|(a, b)| a.same(b))
    }
    fn hash(&self, h: &mut impl Hasher) {
        self.definition.name().hash(h);
        self.constants.hash_same(h);
        self.live.hash(h);
        for v in &self.values {
            v.hash_same(h);
        }
        for a in &self.automation {
            a.hash_same(h);
        }
    }
}
impl Compiler {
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
        self.clips.retain(|_, entries| {
            entries.retain_mut(|entry| std::mem::take(&mut entry.used));
            !entries.is_empty()
        });
        self.templates.finish();
    }
    pub(crate) fn residual(
        &mut self,
        call: Call,
    ) -> Result<(Key, Shared<Vec<Value>>), CompileError> {
        let mut hash = self.hasher.build_hasher();
        call.hash(&mut hash);
        let entries = self.clips.entry(hash.finish()).or_default();
        if let Some(hit) = entries.iter_mut().find(|e| e.call.same(&call)) {
            hit.used = true;
            self.templates.get(hit.key);
            return Ok((hit.key, hit.values.clone()));
        }
        let (key, values) = self
            .templates
            .intern(&call.reduce()?)
            .map_err(|e| CompileError::limit(&call.definition, e))?;
        let values = Shared::new(values);
        entries.push(CachedClip {
            call,
            key,
            values: values.clone(),
            used: true,
        });
        Ok((key, values))
    }
}
