//! Selection only. The frontier contains complete derivations of the
//! immutable show, including the target's work and space judgments.
use crate::{
    Compiler,
    vm::extraction::{Frontier, Plan},
};
use std::fmt::Write;

impl Compiler {
    pub(crate) fn select<'a>(
        &mut self,
        costs: &'a Frontier,
        timed: bool,
        listing: Option<&mut String>,
    ) -> &'a Plan {
        let limit = Frontier::allowance(self, timed);
        let chosen = costs
            .plans
            .iter()
            .min_by_key(|p| costs.rank(&p.cost, self, limit))
            .unwrap_or_else(|| unreachable!("empty frontier"));
        self.selected = (!crate::optimize::simple_extraction()).then_some(crate::vm::cost::Estimate {
            events: chosen.cost.events,
            image: chosen.cost.image,
            workspace: chosen.cost.workspace,
        });
        self.frontier = costs.plans.iter().map(|p| p.cost).collect();
        if let Some(out) = listing {
            let _ = writeln!(
                out,
                "show costs: {} measured, reference {} bytes",
                costs.visited, costs.reference
            );
            for c in &self.frontier {
                let mark = if *c == chosen.cost { '*' } else { ' ' };
                let _ = writeln!(
                    out,
                    "{mark} frontier {} work {} image {} workspace",
                    c.work, c.image, c.workspace
                );
            }
            if crate::optimize::simple_extraction() {
                let _ = writeln!(out, "selected additive score {}", chosen.cost.work);
                return chosen;
            }
            let _ = writeln!(out, "selected events {:?}", chosen.cost.events);
            let extra = chosen.cost.image.saturating_sub(costs.reference);
            if self.policy.is_some() {
                let _ = writeln!(out, "custom frontier policy");
            } else {
                let _ = writeln!(out, "specialization budget {extra}/{limit} bytes");
            }
        }
        chosen
    }
}
