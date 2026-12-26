//! A closed Execute term. The annotations fix placement, sharing, masks,
//! kernels and iteration domains before any resource judgment runs.
use super::{LowerError, facts::Facts};
use crate::vm::Slots;
use crate::vm::cost::function::Cost;

use donder_language::{Shared, vm::Program};
use std::sync::OnceLock;

pub(crate) struct Choice {
    pub(crate) slots: Shared<Slots>,
    pub(crate) facts: Facts,
    pub(crate) demand: OnceLock<Result<Cost, LowerError>>,
    pub(crate) encoded: OnceLock<Shared<Program>>,
}

impl Choice {
    pub(crate) fn new(slots: Shared<Slots>, facts: Facts) -> Self {
        Self {
            slots,
            facts,
            demand: OnceLock::new(),
            encoded: OnceLock::new(),
        }
    }
    pub(crate) fn simple_score(&self) -> u128 {
        use super::facts::Fold;
        let stencils = self
            .facts
            .nodes
            .iter()
            .filter(|&&n| matches!(self.facts[n].fold, Some(Fold::Stencil { .. })))
            .count();
        let accelerated = (self.facts.disks.len() + self.facts.searches.len() + stencils).min(16);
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
