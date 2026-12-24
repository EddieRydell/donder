//! Price a whole show after saturation. Signals can refer to other signals.
//! Each demanded tuple is a separate root whose projections move together.
use crate::show::{Head, Id, Module};
use crate::{TargetError, VmTarget, equations};
use egglog::Write;
use egglog::util::IndexMap;
use std::collections::HashMap;

pub(crate) type Demands = IndexMap<Id, IndexMap<usize, (Id, Option<u32>)>>;

pub(crate) struct Selection {
    pub(crate) score: u128,
    pub(crate) picks: HashMap<Id, Id>,
}

impl Module {
    pub(crate) fn select_show(
        &self,
        output: Id,
        demands: &Demands,
        target: &VmTarget,
    ) -> Result<Selection, TargetError> {
        let root = self.graph.find(output);
        let mut tuples = Vec::with_capacity(demands.len());
        for (&class, rows) in demands {
            let mut failure = None;
            let before = tuples.len();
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
                tuples.push((id, weight));
            }
            if tuples.len() == before {
                return Err(failure.unwrap_or_else(|| unreachable!("no executable calls")));
            }
        }
        if let Some(selection) = self.cheapest(root, demands, tuples) {
            return Ok(selection);
        }
        // Recover the first failing demanded operator. If there is more
        // than one in its class, retain the last failure in witness order.
        let mut engine = self.graph.engine.borrow_mut();
        equations::checked(engine.update(|mut state| {
            state.add("Need", (self.graph.class(root),))?;
            Ok(())
        }));
        while equations::checked(engine.step_rules("explain")).updated {}
        let mut required = Vec::new();
        equations::checked(engine.constructor_enodes("Required", |row| {
            required.push(Id::from(
                engine.value_to_base::<i64>(row.children[0]) as usize
            ));
        }));
        drop(engine);
        let mut failed = None;
        for id in required {
            let choice = &self.graph.bindings.functions[&self.node(id).children[0]];
            if let Err(error) = choice.infer() {
                let key = (self.graph.find(id), std::cmp::Reverse(id));
                if failed.is_none_or(|(k, _)| key < k) {
                    failed = Some((key, error));
                }
            }
        }
        let Some(((class, _), error)) = failed else {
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

    fn cheapest(
        &self,
        output: Id,
        demands: &Demands,
        tuples: Vec<(Id, u128)>,
    ) -> Option<Selection> {
        let mut engine = self.graph.engine.borrow_mut();
        equations::checked(engine.update(|mut state| {
            for (id, weight) in tuples {
                equations::price(
                    &mut state,
                    Some(usize::from(id)),
                    self.graph.class(id),
                    std::iter::empty(),
                    weight,
                )?;
            }
            Ok(())
        }));
        let mut winners = HashMap::new();
        equations::select(&mut engine, |_, id, amount| {
            let id = Id::from(id);
            winners.insert(self.graph.find(id), (id, amount));
        });
        drop(engine);
        let mut pending = std::iter::once(output)
            .chain(demands.keys().copied())
            .collect::<Vec<_>>();
        let score = pending
            .iter()
            .try_fold(0u128, |sum, root| sum.checked_add(winners.get(root)?.1?))?;
        let mut picks = HashMap::new();
        while let Some(class) = pending.pop() {
            let (id, _) = winners[&class];
            if picks.insert(class, id).is_none() {
                pending.extend(self.node(id).signals().iter().map(|&n| self.graph.find(n)));
            }
        }
        Some(Selection { score, picks })
    }
}
