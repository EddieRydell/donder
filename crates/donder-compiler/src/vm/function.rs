//! A closed Execute term. The annotations fix placement, sharing, masks,
//! kernels and iteration domains before any resource judgment runs.
use super::{LowerError, facts::Facts};
use crate::vm::Slots;
use crate::vm::cost::function::Cost;

use donder_language::{Shared, vm::Program};
use std::sync::OnceLock;

pub(crate) struct Choice {
    pub(crate) slots: Shared<Slots>,
    facts: Option<Facts>,
    pub(crate) demand: OnceLock<Result<Cost, LowerError>>,
    pub(crate) encoded: OnceLock<Shared<Program>>,
}

impl Choice {
    pub(crate) fn new(slots: Shared<Slots>, facts: Facts) -> Self {
        Self {
            slots,
            facts: Some(facts),
            demand: OnceLock::new(),
            encoded: OnceLock::new(),
        }
    }
    pub(crate) fn new_gpu(slots: Shared<Slots>) -> Self {
        Self {
            slots,
            facts: None,
            demand: OnceLock::new(),
            encoded: OnceLock::new(),
        }
    }
    pub(crate) fn facts(&self) -> &Facts {
        self.facts
            .as_ref()
            .unwrap_or_else(|| unreachable!("CPU VM facts required"))
    }
    #[cfg(test)]
    pub(crate) fn facts_mut(&mut self) -> &mut Facts {
        self.facts
            .as_mut()
            .unwrap_or_else(|| unreachable!("CPU VM facts required"))
    }
    pub(crate) fn local_literals(&self) -> bool {
        self.facts.as_ref().is_some_and(|f| f.local_literals)
    }
    pub(crate) fn simple_score(&self) -> u128 {
        let Some(facts) = &self.facts else {
            return self.slots.score.max(1);
        };
        use super::facts::Fold;
        let stencils = facts
            .nodes
            .iter()
            .filter(|&&n| matches!(facts[n].fold, Some(Fold::Stencil { .. })))
            .count();
        let accelerated = (facts.disks.len() + facts.searches.len() + stencils).min(16);
        (self.slots.score >> (2 * accelerated)).max(1)
    }
    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn preferred(choices: &[(usize, u128)]) -> Option<usize> {
        choices
            .iter()
            .enumerate()
            .min_by_key(|&(pos, &(_, score))| (score, pos))
            .map(|(_, &(idx, _))| idx)
    }
}
