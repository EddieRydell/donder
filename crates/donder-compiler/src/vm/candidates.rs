//! Only selected terms can acquire a VM schedule. Physical placements are
//! built directly from `donder-esat` [`Slots`] (with a legal-only baseline
//! witness path for tooling/tests).
use super::{Choice, Slots, schedule::schedule};
#[cfg(any(test, feature = "tooling"))]
use crate::database::{Database, PatternId};
use donder_language::Shared;

#[cfg(any(test, feature = "tooling"))]
impl Database {
    pub(crate) fn implementations(
        &mut self,
        body: crate::database::Body,
        assignment: Option<PatternId>,
    ) -> Vec<Shared<Choice>> {
        let bake: Vec<_> = match assignment {
            Some(pat_id) => self.pattern_entries(pat_id).to_vec(),
            None => Vec::new(),
        };
        let is_specialized = !bake.is_empty();
        let legal = self.store.legalize_open(body.root);
        self.compile_body_fresh(legal, false, body.env, body.inputs, !is_specialized, &bake)
    }
}

pub(crate) fn place_slots(slots_list: Vec<Slots>, gpu: bool) -> Vec<Shared<Choice>> {
    if gpu {
        return slots_list
            .into_iter()
            .map(|slots| Shared::new(Choice::new_gpu(Shared::new(slots))))
            .collect();
    }
    let mut choices = Vec::with_capacity(slots_list.len() * 2);
    for slots in slots_list {
        place(&mut choices, slots, false);
    }
    choices
}

pub(crate) fn place_one(slots: Slots, gpu: bool) -> Vec<Shared<Choice>> {
    if gpu {
        return vec![Shared::new(Choice::new_gpu(Shared::new(slots)))];
    }
    let mut choices = Vec::with_capacity(2);
    place(&mut choices, slots, false);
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
    let base = crate::store::lower_definition_baseline(definition);
    let params = db.params(body.env);
    let view = super::TheoryExtractView {
        theory: &base.theory,
        interner: &base.interner,
        best: &base.best,
        list_shapes: &base.list_shapes,
        meta: &base.meta,
    };
    let empty_ov = std::collections::HashMap::new();
    let (slots, _) = Slots::assign_from_theory(
        &view,
        base.root,
        &empty_ov,
        None,
        &params,
        body.inputs,
        true,
    );
    place(&mut choices, slots, true);
    choices
}
