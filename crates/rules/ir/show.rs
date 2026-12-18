//! Extract complete show witnesses. Scope decisions are shared by all
//! uses of the same class. Only complete layouts participate in dominance.
use crate::{CompileError, Compiler, ShowCost, ir::Module};
use donder_language::ir::Head;
use donder_runtime::{ShowBuilder, ShowMemory};
use donder_runtime_types::bytecode::STRIP;
use egg::Id;
use indexmap::{IndexMap, IndexSet};
use std::collections::HashMap;
use std::fmt::Write;

#[derive(Clone, Copy)]
struct OptionCost {
    node: Id,
    function: Id,
    work: u128,
    bytes: usize,
    arena: usize,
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

struct Plan {
    cost: ShowCost,
    picks: HashMap<Id, Id>,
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

// Enumerate the product exactly for small shows. For large products
// schedule complete assignments, with opportunities to share a definition
// across its users. The search scores below only order trials.
const LIMIT: usize = 96;
// Bound the number of bindings visited when measuring large portfolios.
// Keep enough trials for the reference, the three anchors and both sweeps.
const BINDINGS: usize = 16_384;

fn assignments(sites: &[Site], budget: usize) -> Vec<Vec<usize>> {
    let product = sites
        .iter()
        .fold(1usize, |n, s| n.saturating_mul(s.choices.len()));
    if product <= budget {
        return (0..product)
            .map(|mut k| {
                sites
                    .iter()
                    .map(|s| {
                        let radix = s.choices.len();
                        let v = k % radix;
                        k /= radix;
                        v
                    })
                    .collect()
            })
            .collect();
    }
    let mut plans = IndexSet::new();
    let base = vec![0; sites.len()];
    plans.insert(base.clone());
    let mut groups = IndexMap::<Id, Vec<(usize, usize)>>::new();
    for (i, s) in sites.iter().enumerate() {
        for (j, c) in s.choices.iter().enumerate() {
            groups.entry(c.function).or_default().push((i, j));
        }
    }
    let mut fastest = vec![];
    let mut compact = vec![];
    let mut shallow = vec![];
    for s in sites {
        let amortized = |c: &OptionCost| c.bytes.div_ceil(groups[&c.function].len());
        let pick = |key: &dyn Fn(&OptionCost) -> (u128, u128, u128)| {
            s.choices
                .iter()
                .enumerate()
                .min_by_key(|(_, c)| key(c))
                .map_or(0, |(i, _)| i)
        };
        fastest.push(pick(&|c| (c.work, amortized(c) as u128, c.arena as u128)));
        compact.push(pick(&|c| (amortized(c) as u128, c.work, c.arena as u128)));
        shallow.push(pick(&|c| (c.arena as u128, c.work, amortized(c) as u128)));
    }
    plans.insert(fastest);
    plans.insert(compact.clone());
    plans.insert(shallow);

    // Sweep additions in descending marginal work saved per program byte.
    // Recompute gains after each choice so overlapping users count once.
    let mut trail = Vec::new();
    for mut plan in [base, compact] {
        let mut path = vec![];
        for _ in 0..budget * 2 {
            type Gain<'a> = (u128, u128, &'a [(usize, usize)]);
            let mut best: Option<Gain<'_>> = None;
            for users in groups.values() {
                let gain = users
                    .iter()
                    .map(|&(i, j)| {
                        let options = &sites[i].choices;
                        options[plan[i]].work.saturating_sub(options[j].work)
                    })
                    .sum::<u128>();
                let (i, j) = users[0];
                let bytes = sites[i].choices[j].bytes.max(1) as u128;
                if gain > 0
                    && best.is_none_or(|(g, b, _)| gain.saturating_mul(b) > g.saturating_mul(bytes))
                {
                    best = Some((gain, bytes, users));
                }
            }
            let Some((_, _, users)) = best else { break };
            for &(i, j) in users {
                let options = &sites[i].choices;
                if options[j].work < options[plan[i]].work {
                    plan[i] = j;
                }
            }
            path.push(plan.clone());
        }
        trail.push(path);
    }
    for step in 0..budget {
        for path in &trail {
            let count = (budget / 2).max(1);
            if let Some(p) = path.get(if path.len() <= count {
                step
            } else {
                step * path.len() / count
            }) {
                plans.insert(p.clone());
            }
        }
        if plans.len() >= budget {
            break;
        }
    }
    // Include isolated storage tradeoffs, even if no user saves work.
    for users in groups.values() {
        if plans.len() >= budget {
            break;
        }
        let mut p = vec![0; sites.len()];
        for &(i, j) in users {
            p[i] = j;
        }
        plans.insert(p);
    }
    plans.into_iter().take(budget).collect()
}

// Always include the generic reference. Cover both axes through their
// fastest anchors before filling the remaining budget with mixed plans.
fn combinations(
    signals: &[Signal],
    plans: usize,
    fast_plan: usize,
    budget: usize,
) -> Vec<(usize, usize)> {
    let mut pairs = IndexSet::new();
    pairs.insert((0, 0));
    let fast_signal = (0..signals.len())
        .min_by_key(|&i| signals[i].work)
        .unwrap_or(0);
    for i in 0..plans.max(signals.len()) {
        if i < plans {
            pairs.insert((fast_signal, i));
        }
        if i < signals.len() {
            pairs.insert((i, fast_plan));
        }
        if pairs.len() >= budget / 2 {
            break;
        }
    }
    for round in 0..plans + signals.len() - 1 {
        for s in 0..signals.len().min(round + 1) {
            let p = round - s;
            if p < plans {
                pairs.insert((s, p));
            }
            if pairs.len() >= budget {
                return pairs.into_iter().collect();
            }
        }
    }
    pairs.into_iter().collect()
}

impl<'id> Module<'id> {
    /// Enumerate reachable signal DAGs, choosing a single witness for
    /// each demanded class. Ignore original source applications.
    fn signal_choices(
        &self,
        output: Id,
        options: &HashMap<Id, Vec<Id>>,
        builder: &ShowBuilder<'id>,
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
        while let Some((mut todo, mut signal)) = pending.pop() {
            while let Some(class) = todo.pop() {
                if signal.picks.iter().any(|(k, _)| *k == class) {
                    continue;
                }
                let mut choices = options[&class].iter().copied();
                let add = |todo: &mut Vec<Id>, signal: &mut Signal, id| {
                    signal.picks.push((class, id));
                    todo.extend(self.node(id).signals().iter().map(|x| self.graph.find(*x)));
                };
                let first = choices
                    .next()
                    .unwrap_or_else(|| unreachable!("no signal witness"));
                for id in choices.rev().take(LIMIT) {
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
                        let n = builder.pixels();
                        let strips = (0..n).step_by(STRIP).map(|i| crate::work::Strip {
                            lanes: STRIP.min(n - i),
                            new_target: i == 0,
                            ..Default::default()
                        });
                        u128::from(choice.cost.estimate(strips).loss().primary())
                            * u128::from(builder.duration_ticks())
                    });
                }
            }
            if plain && reference.is_none_or(|i: usize| out[i].work >= signal.work) {
                reference = Some(out.len())
            }
            out.push(signal);
            if out.len() == LIMIT {
                break;
            }
        }
        out.swap(0, reference.unwrap_or(0));
        out
    }

    pub(crate) fn extract(
        &mut self,
        root: Id,
        compiler: &mut Compiler,
        builder: &ShowBuilder<'id>,
        timed: bool,
        mut listing: Option<&mut String>,
    ) -> Result<Id, CompileError> {
        let roots = self.node(root).children.clone();
        self.signals(roots[0], &mut compiler.templates)?;
        let mut calls = IndexMap::new();
        for &id in &roots[1..] {
            let Head::Clip(_, event, _) = self.node(id).head else {
                continue;
            };
            let call = self.node(id).children[0];
            let (_, ticks, count) = calls.entry(call).or_insert((event, 0u128, 0usize));
            *count += 1;
            *ticks += u128::from(self.timing(id).1.as_ticks());
        }
        let mut ticks = HashMap::<Id, (u128, usize)>::new();
        let mut defaults = IndexMap::new();
        for (call, (event, duration, count)) in calls {
            let (key, values) = compiler
                .residual(self.application(call))
                .map_err(|e| e.at(event))?;
            let f = self.execute(compiler.templates.get(key).base.clone());
            let args = self.arguments(f, self.domain(call), &values, None);
            let plain = self.add(Head::Apply, [f, args]);
            self.equate(call, plain);
            if defaults.insert(plain, call).is_none() {
                self.seeds.push((plain, key));
            }
            let item = ticks.entry(plain).or_default();
            item.0 += duration;
            item.1 += count;
        }

        self.specialize(&mut compiler.templates, &ticks, listing.as_deref_mut());
        let mut options = HashMap::<Id, Vec<Id>>::new();
        let black = self.graph.lookup(crate::ir::Expr::new(Head::Black, []));
        for (i, e) in self.graph.nodes().iter().enumerate() {
            let id = Id::from(i);
            let class = self.graph.find(id);
            let legal = match e.head {
                Head::Black => true,
                Head::Layer(_, true) => !e.children.is_empty(),
                Head::Mix => !e.children.is_empty(),
                Head::Apply => self.graph.analysis.functions.contains_key(&e.children[0]),
                _ => false,
            };
            if legal
                && (Some(class) != black || e.head == Head::Black)
                && e.signals()
                    .iter()
                    .all(|x| Some(self.graph.find(*x)) != black)
            {
                options.entry(class).or_default().push(id);
            }
        }
        let mut signals = self.signal_choices(roots[0], &options, builder);
        let mut prices = HashMap::new();
        let mut sites = vec![];
        let mut demands = IndexMap::<Id, (Id, Id, u128)>::new();
        for (plain, call) in defaults {
            let class = self.graph.find(call);
            demands.entry(class).or_insert((plain, call, 0)).2 += ticks[&plain].0;
        }
        for (class, (plain, call, duration)) in demands {
            let target = self.target(call);
            let mut choices = vec![];
            let nodes = options
                .get_mut(&class)
                .unwrap_or_else(|| unreachable!("no application"));
            let index = nodes
                .iter()
                .position(|&n| n == plain)
                .unwrap_or_else(|| unreachable!("lost generic"));
            nodes.swap(0, index);
            for &node in nodes.iter() {
                let f = self.node(node).children[0];
                let choice = &self.graph.analysis.functions[&f];
                let price = *prices
                    .entry((target, f))
                    .or_insert_with(|| choice.price_at(builder, target).primary());
                let storage = choice.cost.storage();
                choices.push(OptionCost {
                    node,
                    function: f,
                    work: u128::from(price) * duration.max(1),
                    bytes: choice.bytes(),
                    arena: storage.arena_words,
                });
            }
            sites.push(Site { class, choices });
        }
        let budget = (BINDINGS / sites.len().max(1)).clamp(16, LIMIT);
        let plans = assignments(&sites, budget);
        let mut best = Vec::new();
        let mut layouts = crate::layout::Layouts::default();
        let mut reference = None;
        signals[1..].sort_by_key(|s| s.work);
        let fast_plan = (0..plans.len())
            .min_by_key(|&i| {
                sites
                    .iter()
                    .zip(&plans[i])
                    .map(|(s, &j)| s.choices[j].work)
                    .sum::<u128>()
            })
            .unwrap_or(0);
        let trials = combinations(&signals, plans.len(), fast_plan, budget);
        let visited = trials.len();
        for (s, p) in trials {
            let signal = &signals[s];
            let plan = &plans[p];
            self.selected.clear();
            self.selected.extend(signal.picks.iter().copied());
            let mut work = signal.work;
            for (site, &i) in sites.iter().zip(plan) {
                let choice = site.choices[i];
                self.selected.insert(site.class, choice.node);
                work += choice.work;
            }
            let ShowMemory { image, workspace } = self.measure(
                root,
                builder,
                &mut layouts,
                sites
                    .iter()
                    .zip(plan)
                    .map(|(site, &j)| site.choices[j].node),
            );
            reference.get_or_insert(image);
            retain(
                &mut best,
                ShowCost {
                    image,
                    workspace,
                    work,
                },
                &self.selected,
            );
        }
        let reference = reference.unwrap_or_else(|| unreachable!());
        let limit = compiler
            .specialization_bytes
            .unwrap_or(if timed { 4096 } else { 0 });
        best.sort_by_key(|p| (p.cost.image, p.cost.workspace, p.cost.work));
        compiler.frontier = best.iter().map(|p| p.cost).collect();
        let rank = |cost: &ShowCost| match compiler.policy {
            Some(loss) => (0, loss(cost)),
            None => (
                cost.image.saturating_sub(reference.saturating_add(limit)),
                cost.work,
            ),
        };
        let chosen = best
            .iter()
            .min_by_key(|p| rank(&p.cost))
            .unwrap_or_else(|| unreachable!("empty frontier"));
        self.selected.clone_from(&chosen.picks);
        self.prediction = ShowMemory {
            image: chosen.cost.image,
            workspace: chosen.cost.workspace,
        };
        if let Some(out) = listing {
            let _ = writeln!(
                out,
                "show costs: {visited} measured, reference {reference} bytes"
            );
            for c in &compiler.frontier {
                let mark = if *c == chosen.cost { '*' } else { ' ' };
                let _ = writeln!(
                    out,
                    "{mark} frontier {} work {} image {} workspace",
                    c.work, c.image, c.workspace
                );
            }
            let extra = chosen.cost.image.saturating_sub(reference);
            if compiler.policy.is_some() {
                let _ = writeln!(out, "custom frontier policy");
            } else {
                let _ = writeln!(out, "specialization budget {extra}/{limit} bytes");
            }
        }
        debug_assert!(
            self.selected
                .iter()
                .all(|(&from, &to)| self.graph.find(from) == self.graph.find(to))
        );
        Ok(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    node: Id::from(i),
                    function: Id::from(i),
                    bytes: programs[i].0,
                    work: programs[i].1,
                    arena: programs[i].2,
                })
                .collect(),
        });
        let mut frontier = vec![];
        for plan in assignments(&sites, LIMIT) {
            let a = sites[0].choices[plan[0]];
            let b = sites[1].choices[plan[1]];
            retain(
                &mut frontier,
                ShowCost {
                    work: a.work + b.work,
                    image: a.bytes + if a.function == b.function { 0 } else { b.bytes },
                    workspace: a.arena.max(b.arena),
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
                            if s.choices.iter().any(|c| usize::from(c.function) == i) {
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
