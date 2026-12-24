//! Cost of a closed function. A failed target judgment is infeasible.
//! Cache only facts that are independent of a call's domain or arguments.
use super::{
    LowerError,
    function::{Cost, REFERENCE},
};
use crate::vm::Choice;
#[cfg(any(test, feature = "tooling"))]
use donder_language::Shared;

impl Choice {
    pub(crate) fn infer(&self) -> Result<&Cost, LowerError> {
        self.demand
            .get_or_init(|| Cost::infer(&self.graph, self.root, &self.facts))
            .as_ref()
            .map_err(|e| *e)
    }

    pub(crate) fn cost(&self) -> &Cost {
        self.infer()
            .unwrap_or_else(|_| unreachable!("unadmitted execution"))
    }

    pub(crate) fn bytes(&self) -> usize {
        self.cost().bytes()
    }
    pub(crate) fn work(&self) -> crate::vm::cost::Work {
        self.cost().estimate(REFERENCE)
    }
}

#[cfg(any(test, feature = "tooling"))]
pub(crate) fn minimum(choices: &[Shared<Choice>]) -> Result<&Choice, LowerError> {
    minimum_for(choices, &crate::VmTarget::default())
}

#[cfg(any(test, feature = "tooling"))]
pub(crate) fn minimum_for<'a>(
    choices: &'a [Shared<Choice>],
    target: &crate::VmTarget,
) -> Result<&'a Choice, LowerError> {
    let mut error = None;
    let candidates = choices
        .iter()
        .enumerate()
        .filter_map(|(i, term)| match term.infer() {
            Ok(cost)
                if target.image_limit.is_none_or(|limit| cost.bytes() <= limit)
                    && target
                        .workspace_limit
                        .is_none_or(|limit| cost.storage().arena_words * 4 <= limit) =>
            {
                Some((i, term.simple_score()))
            }
            Ok(_) => {
                error = Some(LowerError::Capacity);
                None
            }
            Err(e) => {
                error.get_or_insert(e);
                None
            }
        });
    crate::equations::minimum(candidates)
        .map(|i| &*choices[i])
        .ok_or_else(|| error.unwrap_or(LowerError::Capacity))
}
