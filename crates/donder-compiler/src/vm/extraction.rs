//! Extract a single additive-cost show derivation. Resource judgments
//! remain exact and independent of the approximate score.
use crate::show::Id;
use crate::{
    TargetError, VmTarget, equations,
    show::{Head, Module},
};
use donder_runtime::builder::ShowMemory;
use egglog::prelude::*;
use indexmap::IndexMap;
use std::collections::HashMap;

pub(crate) struct Plan {
    pub(crate) score: u128,
    pub(crate) memory: ShowMemory,
    pub(crate) picks: HashMap<Id, Id>,
}

impl Module {
    /// Minimum additive-cost signal derivation, independent of the timeline.
    /// Positive edge costs make the selected dependency graph acyclic.
    fn cheap_signal(
        &self,
        output: Id,
        options: &HashMap<Id, Vec<Id>>,
    ) -> Option<(u128, HashMap<Id, Id>)> {
        let root = self.graph.find(output);
        let mut engine = equations::engine();
        equations::cost_schema(&mut engine);
        let root_value = equations::checked(engine.update(|mut state| {
            let nil = state.add("Nil", egglog::RawValues(vec![]))?;
            let value = |state: &mut FullState<'_, '_>, class: Id| {
                state.add("Opaque", (usize::from(class) as i64, nil))
            };
            for (&class, nodes) in options {
                for &id in nodes {
                    let expr = self.node(id);
                    let weight = match expr.head {
                        Head::Calls => continue,
                        Head::Apply => {
                            self.graph.bindings.functions[&expr.children[0]].simple_score() + 1
                        }
                        _ => 1,
                    };
                    let class = value(&mut state, class)?;
                    let operands = expr
                        .signals()
                        .iter()
                        .map(|&id| value(&mut state, self.graph.find(id)))
                        .collect::<Result<Vec<_>, _>>()?;
                    equations::price(
                        &mut state,
                        usize::from(id),
                        class,
                        operands.into_iter(),
                        weight,
                    )?;
                }
            }
            value(&mut state, root)
        }));
        let mut winners = HashMap::new();
        equations::select(&mut engine, |_, id| {
            let id = Id::from(id);
            winners.insert(self.graph.find(id), id);
        });
        let score = equations::cost(&engine, root_value)?;
        let mut picks = HashMap::new();
        let mut pending = vec![root];
        while let Some(class) = pending.pop() {
            let id = winners[&class];
            if picks.insert(class, id).is_none() {
                pending.extend(self.node(id).signals().iter().map(|&n| self.graph.find(n)));
            }
        }
        Some((score, picks))
    }
}

impl crate::vm::pipeline::Show<'_, '_> {
    pub(crate) fn plan(&self, target_model: &VmTarget) -> Result<Plan, TargetError> {
        let root = self.root;
        let domain = &self.domain;
        let module = self.module;
        let roots = &module.node(root).children;
        let mut options = HashMap::<Id, Vec<Id>>::new();
        let black = module.graph.lookup(crate::show::Expr::new(Head::Black, []));
        for (i, e) in module.graph.nodes().iter().enumerate() {
            let id = Id::from(i);
            let class = module.graph.find(id);
            let legal = match e.head {
                Head::Black | Head::Calls => true,
                Head::Layer(_, true) => !e.children.is_empty(),
                Head::Mix => e.children.len() == 2,
                Head::Apply => module.graph.bindings.functions.contains_key(&e.children[0]),
                _ => false,
            };
            if legal
                && (Some(class) != black || e.head == Head::Black)
                && e.signals()
                    .iter()
                    .all(|x| Some(module.graph.find(*x)) != black)
            {
                options.entry(class).or_default().push(id);
            }
        }
        let mut infeasible = HashMap::new();
        for (&class, nodes) in &mut options {
            nodes.retain(|&id| {
                let node = module.node(id);
                if node.head == Head::Apply
                    && let Err(error) = module.graph.bindings.functions[&node.children[0]].infer()
                {
                    infeasible.insert(class, error);
                    return false;
                }
                true
            });
        }
        let mut image = domain.cost();
        if let Some(console) = &self.placement.console {
            image.console(console);
        }
        let mut bindings = HashMap::new();
        let mut picks = HashMap::new();
        let mut calls = Vec::new();
        let mut tuple_score = 0u128;
        // Every projection retains its own demand. A tuple has a
        // single implementation choice shared by all of its projections.
        let mut demands = IndexMap::<Id, IndexMap<usize, (Id, Option<u32>)>>::new();
        for &id in &roots[1..] {
            let decl = module.node(id);
            let event = match decl.head {
                Head::Clip(_, event, voice) => {
                    image.clip(
                        self.placement.targets[module.target(decl.children[0]) as usize],
                        event.is_some(),
                        voice,
                        decl.children.len() - 2,
                    );
                    event
                }
                Head::Layer(..) => {
                    image.layer(decl.children.len());
                    continue;
                }
                _ => unreachable!("show declaration"),
            };
            let call = decl.children[0];
            let (class, i) = module
                .projection(call)
                .unwrap_or_else(|| unreachable!("open clip"));
            demands
                .entry(class)
                .or_default()
                .entry(i)
                .or_insert((call, event));
        }
        for (class, rows) in demands {
            let mut best: Option<(u128, Id, Vec<donder_runtime::builder::BindingCost>)> = None;
            let mut failure = None;
            'tuple: for &node in &options[&class] {
                let mut simple_score = 0u128;
                let mut required = Vec::with_capacity(rows.len());
                for (&i, &(call, event)) in &rows {
                    let target = self.placement.targets[module.target(call) as usize];
                    let app = module.node(node).children[i];
                    let f = module.node(app).children[0];
                    let choice = &module.graph.bindings.functions[&f];
                    if let Err(e) = choice.infer() {
                        let d = &module.definitions[&module.node(call).children[0]];
                        failure = Some(TargetError::limit(d, e).at(event));
                        continue 'tuple;
                    }
                    required.push(*bindings.entry(app).or_insert_with(|| {
                        module.binding_cost(app, self.placement, Some(target), &mut image)
                    }));
                    simple_score += choice.simple_score();
                }
                if best
                    .as_ref()
                    .is_none_or(|(score, id, _)| (simple_score, node) < (*score, *id))
                {
                    best = Some((simple_score, node, required));
                }
            }
            let Some((score, node, required)) = best else {
                return Err(failure.unwrap_or_else(|| unreachable!("no executable calls")));
            };
            picks.insert(class, node);
            tuple_score += score;
            calls.extend(required);
        }
        let Some((work, signal_picks)) = module.cheap_signal(roots[0], &options) else {
            let Some((&class, &error)) = infeasible.iter().min_by_key(|(k, _)| **k) else {
                return Err(TargetError::capacity(target_model));
            };
            let definition = module
                .graph
                .nodes()
                .iter()
                .enumerate()
                .find_map(|(i, e)| {
                    (e.head == Head::Apply && module.graph.find(Id::from(i)) == class)
                        .then(|| module.definitions.get(&e.children[0]))
                        .flatten()
                })
                .unwrap_or_else(|| unreachable!("no source for invalid function"));
            return Err(TargetError::limit(definition, error));
        };
        picks.extend(signal_picks);
        let view = crate::show::View {
            module,
            selected: &picks,
        };
        let fixed = view.signal_cost(roots[0], self.placement, &mut image);
        let memory = image.total(
            fixed.widths.iter().copied(),
            calls.into_iter().chain(fixed.bindings.iter().copied()),
        );
        if target_model
            .image_limit
            .is_some_and(|limit| memory.image > limit)
            || target_model
                .workspace_limit
                .is_some_and(|limit| memory.workspace > limit)
        {
            return Err(TargetError::capacity(target_model));
        }
        Ok(Plan {
            score: work + tuple_score,
            memory,
            picks,
        })
    }
}
