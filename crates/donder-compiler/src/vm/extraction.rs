//! Extract complete show witnesses. Scope decisions are shared by all
//! uses of the same class. Only complete layouts participate in dominance.
use crate::vm::cost::{Estimate, Target, Totals, Work};
use crate::{Compiler, TargetError, show::Module};
mod playback;
/// Work is the target score. Events retain all tick-integrated counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    not(any(test, feature = "tooling")),
    expect(unreachable_pub, reason = "exported only by compiler tooling")
)]
pub struct ShowCost {
    pub work: u128,
    pub events: Totals,
    pub image: usize,
    pub workspace: usize,
}

use crate::show::Head;
use donder_runtime::builder::ShowMemory;
use egg::Id;
use indexmap::IndexMap;
use std::collections::HashMap;

struct OptionCost {
    bindings: Vec<donder_runtime::builder::BindingCost>,
    node: Id,
    work: Vec<(usize, Work)>,
}

struct Site {
    class: Id,
    choices: Vec<OptionCost>,
}

#[derive(Clone, Default)]
struct Signal {
    picks: Vec<(Id, Id)>,
}

impl ShowCost {
    fn dominates(self, other: Self) -> bool {
        self.work <= other.work && self.image <= other.image && self.workspace <= other.workspace
    }
}

pub(crate) struct Plan {
    pub(crate) cost: ShowCost,
    pub(crate) picks: HashMap<Id, Id>,
}

fn retain(plans: &mut Vec<Plan>, cost: ShowCost, picks: &HashMap<Id, Id>) {
    if !plans.iter().any(|p| p.cost.dominates(cost)) {
        plans.retain(|p| !cost.dominates(p.cost));
        plans.push(Plan {
            cost,
            picks: picks.clone(),
        });
    }
}

/// Mixed-radix odometer. The sizes are precisely the alternatives offered
/// by the graph. Yield the empty assignment once when there are no clips.
fn assignments(sites: &[Site]) -> impl Iterator<Item = Vec<usize>> {
    std::iter::successors(Some(vec![0; sites.len()]), move |digits| {
        let mut next = digits.clone();
        for (digit, site) in next.iter_mut().zip(sites) {
            *digit += 1;
            if *digit < site.choices.len() {
                return Some(next);
            }
            *digit = 0;
        }
        None
    })
}

impl Module {
    /// Minimum additive-cost signal derivation, independent of the timeline.
    /// Positive edge costs make the selected dependency graph acyclic.
    fn cheap_signal(&self, output: Id, options: &HashMap<Id, Vec<Id>>) -> Option<(u128, HashMap<Id, Id>)> {
        let mut best = HashMap::<Id, (u128, Id)>::new();
        loop {
            let mut changed = false;
            for (&class, nodes) in options {
                for &id in nodes {
                    let e = self.node(id);
                    if e.head == Head::Calls { continue; }
                    let local = if e.head == Head::Apply {
                        self.graph.analysis.functions[&e.children[0]].simple_score() + 1
                    } else { 1 };
                    let Some(score) = e.signals().iter().try_fold(local, |sum, &child| {
                        sum.checked_add(best.get(&self.graph.find(child))?.0)
                    }) else { continue; };
                    let choice = (score, id);
                    if best.get(&class).is_none_or(|&previous| choice < previous) {
                        best.insert(class, choice);
                        changed = true;
                    }
                }
            }
            if !changed { break; }
        }
        let root = self.graph.find(output);
        let score = best.get(&root)?.0;
        let mut picks = HashMap::new();
        let mut pending = vec![root];
        while let Some(class) = pending.pop() {
            let id = best.get(&class)?.1;
            if picks.insert(class, id).is_none() {
                pending.extend(self.node(id).signals().iter().map(|&n| self.graph.find(n)));
            }
        }
        Some((score, picks))
    }

    // Only immutable actuals can refine control. Time, automation and
    // live observations stay unknown even when a default value is present.
    fn parameters(&self, app: Id) -> Vec<Option<u32>> {
        use donder_language::ir::Domain;
        use donder_language::{
            values::Value,
            vm::{ParamStorage, ParameterKind},
        };
        let f = &self.graph.analysis.functions[&self.node(app).children[0]];
        // Retain the cheap per-template cache for ordinary pointwise calls.
        if !f.execution().keyed && !f.execution().spatial {
            return vec![];
        }
        f.graph
            .params()
            .iter()
            .zip(self.slots(app).1)
            .filter(|(_, (ty, _))| {
                ParameterKind::for_type(&ty.ty).storage() == Some(ParamStorage::Word)
            })
            .map(|(p, (_, value))| {
                if p.domain != Domain::PARAM {
                    return None;
                }
                match value {
                    Value::Float(v) => Some(v.to_bits()),
                    Value::Int(v) => Some(*v as u32),
                    Value::Bool(v) => Some(u32::from(*v)),
                    _ => None,
                }
            })
            .collect()
    }
    /// Enumerate reachable signal DAGs, choosing a single witness for
    /// each demanded class. Ignore original source applications.
    fn signal_choices(&self, output: Id, options: &HashMap<Id, Vec<Id>>) -> Vec<Signal> {
        let mut out = Vec::<Signal>::new();
        let mut pending = vec![(vec![self.graph.find(output)], Signal::default())];
        let generic = self
            .seeds
            .iter()
            .map(|s| s.0)
            .collect::<std::collections::HashSet<_>>();
        let mut reference = None;
        'path: while let Some((mut todo, mut signal)) = pending.pop() {
            while let Some(class) = todo.pop() {
                if signal.picks.iter().any(|(k, _)| *k == class) {
                    continue;
                }
                let mut choices = options[&class].iter().copied();
                let add = |todo: &mut Vec<Id>, signal: &mut Signal, id| {
                    signal.picks.push((class, id));
                    todo.extend(self.node(id).signals().iter().map(|x| self.graph.find(*x)));
                };
                let Some(first) = choices.next() else {
                    continue 'path;
                };
                for id in choices.rev() {
                    let mut next = todo.clone();
                    let mut other = signal.clone();
                    add(&mut next, &mut other, id);
                    pending.push((next, other));
                }
                add(&mut todo, &mut signal, first);
            }
            let mut plain = true;
            for &(_, id) in &signal.picks {
                let e = self.node(id);
                if e.head == Head::Apply {
                    plain &= generic.contains(&id);
                }
            }
            if plain && reference.is_none() {
                reference = Some(out.len());
            }
            out.push(signal);
        }
        if let Some(i) = reference {
            out.swap(0, i);
        }
        out
    }
}

impl crate::vm::pipeline::Show<'_, '_> {
    pub(crate) fn costs(&self, target: &Target) -> Result<Frontier, TargetError> {
        let mut plans = Vec::new();
        let (reference, visited) =
            self.for_each_cost(target, |cost, picks| retain(&mut plans, cost, picks))?;
        if plans.is_empty() {
            return Err(TargetError::capacity(target));
        }
        plans.sort_by_key(|p| (p.cost.image, p.cost.workspace, p.cost.work));
        Ok(Frontier {
            plans,
            reference,
            visited,
        })
    }

    /// Stream one cost per complete executable derivation. In particular,
    /// frontier membership never determines which derivations are visited.
    pub(crate) fn for_each_cost(
        &self,
        target_model: &Target,
        mut visit: impl FnMut(ShowCost, &HashMap<Id, Id>),
    ) -> Result<(usize, usize), TargetError> {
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
                Head::Apply => module.graph.analysis.functions.contains_key(&e.children[0]),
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
                    && let Err(error) = module.graph.analysis.functions[&node.children[0]].infer()
                {
                    infeasible.insert(class, error);
                    return false;
                }
                true
            });
        }
        let simple = crate::optimize::simple_extraction();
        let mut simple_prices = HashMap::<Id, u128>::new();
        let mut prices = HashMap::new();
        let mut image = domain.cost();
        if let Some(console) = &self.placement.console {
            image.console(console);
        }
        let mut bindings = HashMap::new();
        let mut sites = vec![];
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
            let mut choices = vec![];
            let mut failure = None;
            'tuple: for &node in &options[&class] {
                let mut work = Vec::with_capacity(rows.len());
                let mut simple_score = 0u128;
                let mut required = Vec::with_capacity(rows.len());
                for (&i, &(call, event)) in &rows {
                    let target = self.placement.targets[module.target(call) as usize];
                    let app = module.node(node).children[i];
                    let f = module.node(app).children[0];
                    let choice = &module.graph.analysis.functions[&f];
                    if let Err(e) = choice.infer() {
                        let d = &module.definitions[&module.node(call).children[0]];
                        failure = Some(TargetError::limit(d, e).at(event));
                        continue 'tuple;
                    }
                    required.push(*bindings.entry(app).or_insert_with(|| {
                        module.binding_cost(app, self.placement, Some(target), &mut image)
                    }));
                    if simple {
                        simple_score += choice.simple_score();
                    } else {
                        let price = *prices
                            .entry((target, f, module.parameters(app)))
                            .or_insert_with_key(|(_, _, params)| choice.work_at(domain, target, params));
                        work.push((i, price));
                    }
                }
                if simple { simple_prices.insert(node, simple_score); }
                choices.push(OptionCost {
                    node,
                    work,
                    bindings: required,
                });
            }
            if choices.is_empty() {
                return Err(failure.unwrap_or_else(|| unreachable!("no executable calls")));
            }
            sites.push(Site { class, choices });
        }
        if simple {
            let Some((mut work, mut picks)) = module.cheap_signal(roots[0], &options) else {
                return Err(TargetError::capacity(target_model));
            };
            let view = crate::show::View { module, selected: &picks };
            let fixed = view.signal_cost(roots[0], self.placement, &mut image);
            let mut calls = Vec::new();
            for site in &sites {
                let best = site.choices.iter().min_by_key(|choice| (simple_prices[&choice.node], choice.node))
                    .unwrap_or_else(|| unreachable!("no legal tuple"));
                picks.insert(site.class, best.node);
                work += simple_prices[&best.node];
                calls.extend(best.bindings.iter().copied());
            }
            let ShowMemory { image, workspace } = image.total(
                fixed.widths.iter().copied(),
                calls.into_iter().chain(fixed.bindings.iter().copied()),
            );
            #[cfg(feature = "tooling")]
            crate::experiment::record(|s| s.show_assignments += 1);
            // Capacity is a hard requirement rather than an optimization weight.
            if target_model.image.limit.is_some_and(|limit| image > limit)
                || target_model.workspace.limit.is_some_and(|limit| workspace > limit) {
                return Err(TargetError::capacity(target_model));
            }
            #[cfg(feature = "tooling")]
            crate::experiment::record(|s| s.feasible_assignments += 1);
            visit(ShowCost { work, events: Totals::default(), image, workspace }, &picks);
            return Ok((image, 1));
        }
        let mut reference = None;
        let mut visited = 0;
        let mut signals = HashMap::new();
        for signal in module.signal_choices(roots[0], &options) {
            let mut picks: HashMap<_, _> = signal.picks.into_iter().collect();
            let view = crate::show::View {
                module,
                selected: &picks,
            };
            let fixed = view.signal_cost(roots[0], self.placement, &mut image);
            let playback = view.playback(
                roots[0],
                self.placement.console.is_some(),
                domain,
                &mut signals,
            );
            // Cache per-site vectors under this signal graph. Repeated
            // assignments never need to traverse the timeline again.
            let totals: Vec<Vec<Totals>> = sites
                .iter()
                .map(|site| {
                    site.choices
                        .iter()
                        .map(|choice| {
                            let mut v = Totals::default();
                            for &(i, events) in &choice.work {
                                if let Some(&ticks) = playback.ticks.get(&(site.class, i)) {
                                    v += events.integrate(ticks);
                                }
                            }
                            v
                        })
                        .collect()
                })
                .collect();
            #[cfg(feature = "tooling")]
            let greedy = crate::experiment::config().greedy;
            #[cfg(not(feature = "tooling"))]
            let greedy = false;
            // In the experimental path, pick each site's lowest local work.
            // Keep the original assignment only for the reference image
            // allowance; do not silently substitute it for the greedy choice.
            let greedy_plan = greedy.then(|| {
                totals.iter().map(|table| {
                    table.iter().enumerate()
                        .min_by_key(|(_, cost)| cost.weighted(&target_model.weights))
                        .map_or(0, |(i, _)| i)
                }).collect::<Vec<_>>()
            });
            let plans = greedy_plan.into_iter();
            let exhaustive = assignments(&sites).take(if greedy { 0 } else { usize::MAX });
            if greedy && reference.is_none() {
                let calls = sites.iter().flat_map(|site| site.choices[0].bindings.iter().copied());
                reference = Some(image.total(
                    fixed.widths.iter().copied(),
                    calls.chain(fixed.bindings.iter().copied()),
                ).image);
            }
            for plan in plans.chain(exhaustive) {
                let mut events = playback.work;
                for ((site, table), &i) in sites.iter().zip(&totals).zip(&plan) {
                    let choice = &site.choices[i];
                    picks.insert(site.class, choice.node);
                    events += table[i];
                }
                let calls = sites
                    .iter()
                    .zip(&plan)
                    .flat_map(|(site, &i)| site.choices[i].bindings.iter().copied());
                let ShowMemory { image, workspace } = image.total(
                    fixed.widths.iter().copied(),
                    calls.chain(fixed.bindings.iter().copied()),
                );
                reference.get_or_insert(image);
                visited += 1;
                #[cfg(feature = "tooling")]
                crate::experiment::record(|s| s.show_assignments += 1);
                let Some(work) = target_model.loss(&Estimate {
                    events,
                    image,
                    workspace,
                }) else {
                    continue;
                };
                #[cfg(feature = "tooling")]
                crate::experiment::record(|s| s.feasible_assignments += 1);
                visit(
                    ShowCost {
                        events,
                        image,
                        workspace,
                        work,
                    },
                    &picks,
                );
            }
        }
        let Some(reference) = reference else {
            let (&class, &error) = infeasible
                .iter()
                .min_by_key(|(k, _)| **k)
                .unwrap_or_else(|| unreachable!("no signal derivation"));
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
        Ok((reference, visited))
    }
}

pub(crate) struct Frontier {
    pub(crate) plans: Vec<Plan>,
    pub(crate) reference: usize,
    pub(crate) visited: usize,
}

impl Frontier {
    pub(crate) fn allowance(compiler: &Compiler, timed: bool) -> usize {
        compiler
            .specialization_bytes
            .unwrap_or(if timed { 4096 } else { 0 })
    }

    pub(crate) fn rank(&self, cost: &ShowCost, compiler: &Compiler, limit: usize) -> (usize, u128) {
        match compiler.policy {
            Some(loss) => (0, loss(cost)),
            None => (
                cost.image
                    .saturating_sub(self.reference.saturating_add(limit)),
                cost.work,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_joint_assignment_is_visited_once() {
        let sites: Vec<_> = (0usize..10)
            .map(|i| Site {
                class: Id::from(i),
                choices: (0usize..2)
                    .map(|j| OptionCost {
                        bindings: vec![],
                        node: Id::from(j),
                        work: vec![],
                    })
                    .collect(),
            })
            .collect();
        let plans = assignments(&sites).collect::<Vec<_>>();
        assert_eq!(plans.len(), 1024);
        assert_eq!(
            plans
                .into_iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            1024
        );
        assert_eq!(
            assignments(&[]).collect::<Vec<_>>(),
            vec![Vec::<usize>::new()]
        );
    }

    #[test]
    fn overlapping_specializations_match_exhaustive_search() {
        // Program 2 can serve both applications. Each also has a private
        // implementation. Pay for a shared program only once.
        let programs = [(3, 0, 4), (4, 0, 3), (5, 2, 6), (2, 4, 1)];
        let sites = [[0, 2, 3], [1, 2, 3]].map(|ids| Site {
            class: Id::from(ids[0]),
            choices: ids
                .iter()
                .map(|&i| OptionCost {
                    bindings: vec![],
                    node: Id::from(i),
                    work: vec![(
                        0,
                        Work {
                            scalar_ops: programs[i].1,
                            ..Work::default()
                        },
                    )],
                })
                .collect(),
        });
        let mut frontier = vec![];
        for plan in assignments(&sites) {
            let a = &sites[0].choices[plan[0]];
            let b = &sites[1].choices[plan[1]];
            let (a_bytes, _, a_arena) = programs[usize::from(a.node)];
            let (b_bytes, _, b_arena) = programs[usize::from(b.node)];
            retain(
                &mut frontier,
                ShowCost {
                    work: u128::from(a.work[0].1.scalar_ops + b.work[0].1.scalar_ops),
                    events: Default::default(),
                    image: a_bytes + if a.node == b.node { 0 } else { b_bytes },
                    workspace: a_arena.max(b_arena),
                },
                &HashMap::new(),
            );
        }
        for image in 0..=12 {
            for workspace in 0..=6 {
                let mut best = None;
                for mask in 0..16 {
                    let mut size = 0;
                    let mut peak = 0;
                    let mut work = [u128::MAX; 2];
                    for (i, &(bytes, loss, arena)) in programs.iter().enumerate() {
                        if mask & (1 << i) == 0 {
                            continue;
                        }
                        size += bytes;
                        peak = peak.max(arena);
                        for (j, s) in sites.iter().enumerate() {
                            if s.choices.iter().any(|c| usize::from(c.node) == i) {
                                work[j] = work[j].min(u128::from(loss));
                            }
                        }
                    }
                    if size <= image && peak <= workspace && !work.contains(&u128::MAX) {
                        best = Some(best.unwrap_or(u128::MAX).min(work[0] + work[1]));
                    }
                }
                let actual = frontier
                    .iter()
                    .filter(|p| p.cost.image <= image && p.cost.workspace <= workspace)
                    .map(|p| p.cost.work)
                    .min();
                assert_eq!(actual, best);
            }
        }
    }
}
