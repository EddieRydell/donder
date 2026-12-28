//! Only selected terms can acquire a VM schedule. Physical placements are
//! built directly from `donder-esat` [`Slots`] (with a legal-only baseline
//! witness path for tooling/tests).
use super::{Choice, Slots, schedule::schedule};
#[cfg(any(test, feature = "tooling"))]
use crate::database::{Database, PatternId};
#[cfg(any(test, feature = "tooling"))]
use crate::ir::normalize;
use donder_language::Shared;
#[cfg(any(test, feature = "tooling"))]
use std::collections::HashMap;

#[cfg(any(test, feature = "tooling"))]
impl Database {
    pub(crate) fn implementations(
        &mut self,
        body: crate::database::Body,
        assignment: Option<PatternId>,
    ) -> Vec<Shared<Choice>> {
        let (specialized, is_specialized) = match assignment {
            Some(pat_id) if !self.pattern_entries(pat_id).is_empty() => {
                let entries: Vec<_> = self.pattern_entries(pat_id).to_vec();
                let mut subst = HashMap::with_capacity(entries.len());
                for (slot, constant) in entries {
                    let p = self
                        .arena
                        .intern(crate::ir::Op::Param(body.env, slot as u32));
                    let c = self.arena.intern(crate::ir::Op::Const(constant));
                    subst.insert(p, c);
                }
                let sub = normalize::substitute(&mut self.arena, body.root, &subst);
                (normalize::normalize(&mut self.arena, sub, false), true)
            }
            _ => (
                normalize::normalize(&mut self.arena, body.root, false),
                false,
            ),
        };
        self.compile_body_fresh(specialized, false, body.env, body.inputs, !is_specialized)
    }
}

pub(crate) fn place_slots(slots_list: Vec<Slots>) -> Vec<Shared<Choice>> {
    let mut choices = Vec::with_capacity(slots_list.len() * 2);
    for slots in slots_list {
        place(&mut choices, slots, false);
    }
    choices
}

fn place(choices: &mut Vec<Shared<Choice>>, slots: Slots, baseline: bool) {
    let slots = Shared::new(slots);
    let graph = slots.view();
    let facts = schedule(&graph, &[], baseline);
    let placement = facts.body_literals(&graph);
    let first = choices.len();
    choices.push(Shared::new(Choice::new(slots.clone(), facts)));
    // Repeating a load inside the strip may shorten a live range enough
    // to fit a program that cannot preload every literal.
    if let Some(placement) = placement {
        let local = schedule(&graph, &placement.nodes, baseline);
        choices.push(Shared::new(Choice::new(slots, local)));
        if placement.prefer_local {
            choices.swap(first, first + 1);
        }
    }
}

#[cfg(any(test, feature = "tooling"))]
pub(crate) fn open(
    db: &mut crate::database::Database,
    definition: &donder_language::surface::CheckedDefinition,
    baseline: bool,
) -> Vec<Shared<Choice>> {
    let body = db.definition(definition);
    let mut choices = Vec::new();
    if !baseline {
        choices = db.implementations(body, None);
    }
    // A legal-only schedule is also an independent storage witness.
    let legal = normalize::normalize(&mut db.arena, body.root, false);
    let params = db.params(body.env);
    let keep: Vec<usize> = (0..params.len()).collect();
    place(
        &mut choices,
        Slots::assign(&db.arena, legal, &params, body.inputs, &keep),
        true,
    );
    choices
}
