//! Cost of a closed function. A failed target judgment is infeasible.
//! Cache only facts that are independent of a call's domain or arguments.
use super::{
    LowerError,
    function::{Cost, Loss, REFERENCE},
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
    pub(crate) fn price(&self) -> Loss {
        self.cost()
            .rank(&super::Target::default())
            .unwrap_or_else(|| unreachable!("unconstrained target"))
    }

    pub(crate) fn work_at<'id>(
        &self,
        domain: &donder_runtime::builder::ShowDomain<'_, 'id>,
        target: donder_runtime::builder::TargetHandle<'id>,
        params: &[Option<u32>],
    ) -> super::Work {
        use donder_language::ir::{Context, Domain, Op, reachable};
        use donder_language::vm::Input;
        let g = &self.graph;
        let mut spatial = false;
        let mut projection = None;
        let mut multiple = false;
        for n in reachable(g, self.root) {
            if let Op::Context(c) = *g.op(n) {
                if let Some(input) = crate::vm::fold::pixel_input(c) {
                    multiple |= projection.is_some_and(|p| p != input);
                    projection = Some(input);
                    spatial |= matches!(input, Input::PixelX | Input::PixelY | Input::PixelZ);
                } else {
                    spatial |= matches!(
                        c,
                        Context::TargetMinX
                            | Context::TargetMinY
                            | Context::TargetMinZ
                            | Context::TargetMaxX
                            | Context::TargetMaxY
                            | Context::TargetMaxZ
                            | Context::TargetMembers
                            | Context::TargetStrands
                            | Context::TargetStrandLength
                    );
                }
            }
        }
        let variation = g.domain(self.root);
        let mut positions = Vec::new();
        let inspect = spatial && (self.execution().keyed || self.execution().spatial);
        let strips = domain.clip_geometry(
            target,
            variation.per_pixel(),
            spatial,
            variation.contains(Domain::TARGET),
            projection.filter(|_| !multiple),
            inspect.then_some(&mut positions),
        );
        let d = &self.cost().demand;
        super::Sections::new(&d.query, &d.target, &d.body, &d.repetitions)
            .estimate_at(strips, &positions, params)
    }
}

#[cfg(any(test, feature = "tooling"))]
pub(crate) fn minimum(choices: &[Shared<Choice>]) -> Result<&Choice, LowerError> {
    minimum_for(choices, &super::Target::default())
}

#[cfg(any(test, feature = "tooling"))]
pub(crate) fn minimum_for<'a>(
    choices: &'a [Shared<Choice>],
    target: &super::Target,
) -> Result<&'a Choice, LowerError> {
    let mut error = None;
    if crate::optimize::simple_extraction() {
        return choices.iter().filter_map(|term| match term.infer() {
            Ok(cost) if target.image.limit.is_none_or(|limit| cost.bytes() <= limit)
                && target.workspace.limit.is_none_or(|limit| cost.storage().arena_words * 4 <= limit) => Some(&**term),
            Ok(_) => { error = Some(LowerError::Capacity); None },
            Err(e) => { error.get_or_insert(e); None },
        }).min_by_key(|term| term.simple_score()).ok_or_else(|| error.unwrap_or(LowerError::Capacity));
    }
    choices
        .iter()
        .filter_map(|term| match term.infer() {
            Ok(cost) => match cost.rank(target) {
                Some(rank) => Some(((rank, cost.footprint()), &**term)),
                None => {
                    // A valid schedule proves the VM can represent this body.
                    // An infeasible sibling must not mask a target memory limit.
                    error = Some(LowerError::Capacity);
                    None
                }
            },
            Err(e) => {
                error.get_or_insert(e);
                None
            }
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, term)| term)
        .ok_or_else(|| error.unwrap_or_else(|| unreachable!("each body has a schedule")))
}
