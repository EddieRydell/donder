//! First match between independent point and pixel domains. Keep the
//! original predicate intact unless both closed intervals are recognized.
use super::facts::Search;
use crate::vm::Name;
use crate::vm::Registers;
use crate::vm::VReg;
use donder_language::{values::Type, vm::STRIP};
use std::collections::HashSet;

pub(super) fn find(g: &Registers, n: VReg) -> Option<Search> {
    let id = g.fold(n)?;
    let data = g.loop_(id);
    let [px, x, dx, py, y, dy] = g.window(n)?;
    // Topologically ordered union of the two pointwise producers.
    let mut terms = HashSet::new();
    let mut pending = vec![px, py];
    let mut inputs = Vec::new();
    while let Some(t) = pending.pop() {
        if t == data.index {
            continue;
        }
        if g.loops_of(t).is_empty() {
            inputs.push(t);
            continue;
        }
        if !terms.insert(t) {
            continue;
        }
        if !matches!(g.form(t), Name::Unary | Name::Binary | Name::Ternary)
            || !matches!(g.ty(t), Type::Float | Type::Int | Type::Bool)
        {
            return None;
        }
        pending.extend(g.args(t));
    }
    let mut terms: Vec<_> = terms.into_iter().collect();
    terms.sort_unstable();
    super::fields::batch(terms.len(), STRIP).then_some(Search {
        points: [px, py],
        pixels: [x, y],
        radii: [dx, dy],
        terms,
        inputs,
    })
}
