//! Extract complete show witnesses. Scope decisions are shared by all
//! uses of the same class. Only complete layouts participate in dominance.
use crate::{CompileError, Compiler, ir::Module};
/// A nondominated complete show. Work uses the strip target's primary
/// loss weighted by active ticks. Image and workspace are separate bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShowCost {
    pub work: u128,
    pub image: usize,
    pub workspace: usize,
}

use donder_language::ir::Head;
use donder_runtime::{ShowDomain, ShowMemory};
use donder_runtime_types::bytecode::STRIP;
use egg::Id;
use indexmap::IndexMap;
use std::collections::HashMap;

struct OptionCost {
    bindings: Vec<donder_runtime::BindingCost>,
    node: Id,
    work: u128,
}

struct Site {
    class: Id,
    choices: Vec<OptionCost>,
}

#[derive(Clone, Default)]
struct Signal {
    picks: Vec<(Id, Id)>,
    work: u128,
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

impl<'id> Module<'id> {
    /// Enumerate reachable signal DAGs, choosing a single witness for
    /// each demanded class. Ignore original source applications.
    fn signal_choices(
        &self,
        output: Id,
        options: &HashMap<Id, Vec<Id>>,
        domain: &ShowDomain<'_, 'id>,
    ) -> Vec<Signal> {
        let mut out = Vec::<Signal>::new();
        let mut pending = vec![(vec![self.graph.find(output)], Signal::default())];
        let mut prices = HashMap::new();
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
                    let f = e.children[0];
                    signal.work += *prices.entry(f).or_insert_with(|| {
                        let choice = &self.graph.analysis.functions[&f];
                        let n = domain.pixels();
                        let strips = (0..n).step_by(STRIP).map(|i| crate::work::Strip {
                            lanes: STRIP.min(n - i),
                            new_target: i == 0,
                            ..Default::default()
                        });
                        u128::from(choice.cost().estimate(strips).loss().primary())
                            * u128::from(domain.duration_ticks())
                    });
                }
            }
            if plain && reference.is_none_or(|i: usize| out[i].work >= signal.work) {
                reference = Some(out.len())
            }
            out.push(signal);
        }
        if let Some(i) = reference {
            out.swap(0, i);
        }
        out
    }
}

impl crate::ir::Show<'_, '_> {
    pub(crate) fn costs(&self) -> Result<Frontier, CompileError> {
        let mut plans = Vec::new();
        let (reference, visited) =
            self.for_each_cost(|cost, picks| retain(&mut plans, cost, picks))?;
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
        mut visit: impl FnMut(ShowCost, &HashMap<Id, Id>),
    ) -> Result<(usize, usize), CompileError> {
        let root = self.root;
        let domain = &self.domain;
        let module = self.module;
        let roots = &module.node(root).children;
        let mut options = HashMap::<Id, Vec<Id>>::new();
        let black = module.graph.lookup(crate::ir::Expr::new(Head::Black, []));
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
        let mut prices = HashMap::new();
        let mut image = domain.cost();
        if let Some(console) = &module.console {
            image.console(console);
        }
        let mut bindings = HashMap::new();
        let mut sites = vec![];
        // Every projection retains its own demand. A tuple has a
        // single implementation choice shared by all of its projections.
        let mut demands = IndexMap::<Id, IndexMap<usize, (Id, Option<u32>, u128)>>::new();
        for &id in &roots[1..] {
            let decl = module.node(id);
            let event = match decl.head {
                Head::Clip(_, event, voice) => {
                    image.clip(
                        module.target(decl.children[0]),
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
                .or_insert((call, event, 0))
                .2 += u128::from(module.timing(id).1.as_ticks());
        }
        for (class, rows) in demands {
            let mut choices = vec![];
            let mut failure = None;
            'tuple: for &node in &options[&class] {
                let mut work = 0;
                let mut required = Vec::with_capacity(rows.len());
                for (&i, &(call, event, duration)) in &rows {
                    let target = module.target(call);
                    let app = module.node(node).children[i];
                    let f = module.node(app).children[0];
                    let choice = &module.graph.analysis.functions[&f];
                    if let Err(e) = choice.infer() {
                        let d = &module.definitions[&module.node(call).children[0]];
                        failure = Some(CompileError::limit(d, e).at(event));
                        continue 'tuple;
                    }
                    required.push(
                        *bindings
                            .entry(app)
                            .or_insert_with(|| module.binding_cost(app, Some(target), &mut image)),
                    );
                    let price = *prices
                        .entry((target, f))
                        .or_insert_with(|| choice.price_at(domain, target).primary());
                    work += u128::from(price) * duration.max(1);
                }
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
        let mut reference = None;
        let mut visited = 0;
        for signal in module.signal_choices(roots[0], &options, domain) {
            let mut picks: HashMap<_, _> = signal.picks.into_iter().collect();
            let fixed = crate::ir::View {
                module,
                selected: &picks,
            }
            .signal_cost(roots[0], &mut image);
            for plan in assignments(&sites) {
                let mut work = signal.work;
                for (site, &i) in sites.iter().zip(&plan) {
                    let choice = &site.choices[i];
                    picks.insert(site.class, choice.node);
                    work += choice.work;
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
                visit(
                    ShowCost {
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
            return Err(CompileError::limit(definition, error));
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
                        work: 0,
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
                    work: programs[i].1,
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
                    work: a.work + b.work,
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
                                work[j] = work[j].min(loss);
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
