//! Only selected terms can acquire a VM schedule. All variants of a
//! physical placement read directly from [`crate::ir::Arena`].
use super::{Choice, Slots, schedule::schedule};
#[cfg(any(test, feature = "tooling"))]
use crate::database::{Database, PatternId};
use crate::ir::{Arena, TermId};
#[cfg(any(test, feature = "tooling"))]
use crate::ir::{facts, normalize};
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
        let env_len = self.arena.env_params(body.env).len();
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
        let cand_roots = self.optimize_bodies(&[(specialized, false)]).remove(0);
        let keep: Vec<usize> = if is_specialized {
            let mut live = std::collections::HashSet::new();
            for &r in &cand_roots {
                live.extend(facts::live_slots(&self.arena, r));
            }
            (0..env_len).filter(|i| live.contains(i)).collect()
        } else {
            (0..env_len).collect()
        };
        let params = self.params(body.env);
        place_arena(&self.arena, &cand_roots, &params, body.inputs, &keep)
    }
}

pub(crate) fn place_arena(
    arena: &Arena,
    roots: &[TermId],
    params: &[donder_language::ir::Param],
    inputs: u32,
    keep: &[usize],
) -> Vec<Shared<Choice>> {
    let mut choices = Vec::new();
    for &root in roots {
        let slots = Slots::assign(arena, root, params, inputs, keep);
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
