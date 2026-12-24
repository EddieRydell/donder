//! Price a whole show after saturation. Signals can refer to other signals.
//! Each demanded tuple is a separate root whose projections move together.
use super::directed::{Fact, Kind};
use crate::show::{Expr, Head, Id, Module};
use crate::{LowerError, TargetError, VmTarget, equations};
use egglog::prelude::*;
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};

pub(crate) type Demands = IndexMap<Id, IndexMap<usize, (Id, Option<u32>)>>;

pub(crate) struct Selection {
    pub(crate) score: u128,
    pub(crate) picks: HashMap<Id, Id>,
}

struct Witness {
    class: Id,
    id: Id,
    weight: u128,
}

impl Module {
    /// Follow all alternatives, including cycles. Only a demanded class
    /// or a dependency of one can affect the cost of an executable show.
    fn signals_to_price(&self, root: Id, witnesses: &mut Vec<Witness>) -> HashMap<Id, LowerError> {
        let black = self.graph.lookup(Expr::new(Head::Black, []));
        let mut infeasible = HashMap::new();
        let mut pending = vec![root];
        let mut seen = HashSet::new();
        while let Some(class) = pending.pop() {
            if !seen.insert(class) {
                continue;
            }
            for &id in self.graph.members(class) {
                let expr = self.node(id);
                let op = match expr.head {
                    Head::Black => Kind::Black,
                    Head::Layer(..) => Kind::Layer,
                    Head::Mix => Kind::Mix,
                    Head::Apply => Kind::Apply,
                    _ => continue,
                };
                let shape = Fact::SignalWitness {
                    op,
                    black: Some(class) == black,
                    black_input: expr
                        .signals()
                        .iter()
                        .any(|&x| Some(self.graph.find(x)) == black),
                    enabled: matches!(expr.head, Head::Layer(_, true)),
                    empty: expr.children.is_empty(),
                    pair: expr.children.len() == 2,
                };
                if !shape.admitted() {
                    continue;
                }
                let weight = if expr.head == Head::Apply {
                    let Some(choice) = self.graph.bindings.functions.get(&expr.children[0]) else {
                        continue;
                    };
                    if let Err(error) = choice.infer() {
                        infeasible.insert(class, error);
                        continue;
                    }
                    choice.simple_score() + 1
                } else {
                    1
                };
                witnesses.push(Witness { class, id, weight });
                pending.extend(expr.signals().iter().map(|&n| self.graph.find(n)));
            }
        }
        infeasible
    }

    pub(crate) fn select_show(
        &self,
        output: Id,
        demands: &Demands,
        target: &VmTarget,
    ) -> Result<Selection, TargetError> {
        let root = self.graph.find(output);
        let mut witnesses = Vec::new();
        let infeasible = self.signals_to_price(root, &mut witnesses);
        for (&class, rows) in demands {
            let mut failure = None;
            let before = witnesses.len();
            'tuples: for &id in self.graph.members(class) {
                let mut weight = 0;
                for (&i, &(call, event)) in rows {
                    let app = self.node(id).children[i];
                    let f = self.node(app).children[0];
                    let choice = &self.graph.bindings.functions[&f];
                    if let Err(error) = choice.infer() {
                        let definition = &self.definitions[&self.node(call).children[0]];
                        failure = Some(TargetError::limit(definition, error).at(event));
                        continue 'tuples;
                    }
                    weight += choice.simple_score();
                }
                witnesses.push(Witness { class, id, weight });
            }
            if witnesses.len() == before {
                return Err(failure.unwrap_or_else(|| unreachable!("no executable calls")));
            }
        }
        let roots = std::iter::once(root)
            .chain(demands.keys().copied())
            .collect::<Vec<_>>();
        if let Some(selection) = self.cheapest(roots, witnesses) {
            return Ok(selection);
        }
        let Some((&class, &error)) = infeasible.iter().min_by_key(|(k, _)| **k) else {
            return Err(TargetError::capacity(target));
        };
        let definition = self
            .graph
            .members(class)
            .iter()
            .find_map(|&id| {
                let expr = self.node(id);
                (expr.head == Head::Apply)
                    .then(|| self.definitions.get(&expr.children[0]))
                    .flatten()
            })
            .unwrap_or_else(|| unreachable!("no source for invalid function"));
        Err(TargetError::limit(definition, error))
    }

    fn cheapest(&self, roots: Vec<Id>, witnesses: Vec<Witness>) -> Option<Selection> {
        let mut engine = equations::cost_engine();
        let labels = equations::checked(engine.update(|mut state| {
            let label = |state: &mut FullState<'_, '_>, class: Id| {
                state.add("Label", (usize::from(class) as i64,))
            };
            for Witness { class, id, weight } in witnesses {
                let class = label(&mut state, class)?;
                let operands = self
                    .node(id)
                    .signals()
                    .iter()
                    .map(|&n| label(&mut state, self.graph.find(n)))
                    .collect::<Result<Vec<_>, _>>()?;
                equations::price(
                    &mut state,
                    usize::from(id),
                    class,
                    operands.into_iter(),
                    weight,
                )?;
            }
            roots
                .iter()
                .map(|&root| label(&mut state, root))
                .collect::<Result<Vec<_>, _>>()
        }));
        let mut winners = HashMap::new();
        equations::select(&mut engine, |_, id| {
            let id = Id::from(id);
            winners.insert(self.graph.find(id), id);
        });
        let score = labels
            .into_iter()
            .map(|label| equations::cost(&engine, label))
            .sum::<Option<u128>>()?;
        let mut picks = HashMap::new();
        let mut pending = roots;
        while let Some(class) = pending.pop() {
            let id = winners[&class];
            if picks.insert(class, id).is_none() {
                pending.extend(self.node(id).signals().iter().map(|&n| self.graph.find(n)));
            }
        }
        Some(Selection { score, picks })
    }
}
