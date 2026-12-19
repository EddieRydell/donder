//! Cost of a closed function. A failed target judgment is infeasible.
//! Cache only facts that are independent of a call's domain or arguments.
use super::{
    LowerError,
    function::{Cost, Loss, REFERENCE},
};
use crate::ir::Choice;
use donder_runtime_types::Shared;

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
    pub(crate) fn work(&self) -> crate::work::Work {
        self.cost().estimate(REFERENCE)
    }
    pub(crate) fn price(&self) -> Loss {
        self.work().loss()
    }

    pub(crate) fn price_at<'id>(
        &self,
        domain: &donder_runtime::ShowDomain<'_, 'id>,
        target: donder_runtime::TargetHandle<'id>,
    ) -> super::function::Loss {
        use donder_language::ir::{Context, Domain, Op, reachable};
        use donder_runtime_types::bytecode::Input;
        let g = &self.graph;
        let mut spatial = false;
        let mut projection = None;
        let mut multiple = false;
        for n in reachable(g, self.root) {
            if let Op::Context(c) = *g.op(n) {
                if let Some(input) = crate::ir::fold::pixel_input(c) {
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
        self.cost()
            .estimate(domain.clip_strips(
                target,
                variation.per_pixel(),
                spatial,
                variation.contains(Domain::TARGET),
                projection.filter(|_| !multiple),
            ))
            .loss()
    }
}

pub(crate) fn minimum(choices: &[Shared<Choice>]) -> Result<&Choice, LowerError> {
    let mut error = LowerError::Slots;
    choices
        .iter()
        .filter_map(|term| match term.infer() {
            Ok(cost) => Some(((cost.estimate(REFERENCE).loss(), cost.footprint()), &**term)),
            Err(e) => {
                error = e;
                None
            }
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, term)| term)
        .ok_or(error)
}
