//! Whole-show extraction. Only complete applications are equated.
//! Charge a distinct installed implementation once, and credit each use
//! with the largest saving of the selected alternatives that cover it.
use crate::{
    CompileError, Compiler,
    ir::Module,
    lower::{Choice, Key, Pattern},
};
use donder_language::ir::Head;
use donder_runtime::ShowBuilder;
use donder_runtime_types::{Shared, Value};
use egg::Id;
use indexmap::IndexMap;
use std::collections::HashMap;

const SHARED: usize = 8;
struct Demand {
    call: Id,
    ticks: u128,
    uses: usize,
    args: Id,
    values: Shared<Vec<Value>>,
    plain: Id,
    alternatives: Vec<(usize, u128, Id)>,
}

/// Every call has at most one joint identity pattern. Additional patterns
/// are the maximal fixed assignments common to each observed support set.
fn candidates(
    fixed: &[Pattern],
    ticks: &[u128],
    uses: &[usize],
) -> Vec<(Pattern, Vec<usize>, bool)> {
    let mut identities = IndexMap::<Pattern, Vec<usize>>::new();
    let mut groups = IndexMap::<_, Vec<usize>>::new();
    for (i, p) in fixed.iter().enumerate() {
        let key = p.identities();
        if !key.0.is_empty() {
            identities.entry(key).or_default().push(i);
        }
        for &slot in &p.0 {
            groups.entry(slot).or_default().push(i);
        }
    }
    let mut shared = IndexMap::<Vec<usize>, Pattern>::new();
    for (slot, rows) in groups {
        if rows.len() == 1 && uses[rows[0]] < 2 {
            continue;
        }
        shared
            .entry(rows)
            .or_insert_with(|| Pattern(vec![]))
            .0
            .push(slot);
    }
    let mut extra = Vec::new();
    for (rows, mut p) in shared {
        p.0.sort_unstable();
        if identities.get(&p) == Some(&rows) {
            continue;
        }
        let weight = rows.iter().map(|&i| ticks[i]).sum::<u128>();
        extra.push((std::cmp::Reverse(weight), p, rows));
    }
    extra.sort_unstable();
    identities
        .into_iter()
        .map(|(p, rows)| (p, rows, false))
        .chain(
            extra
                .into_iter()
                .take(SHARED)
                .map(|(_, p, rows)| (p, rows, true)),
        )
        .collect()
}

struct Offer {
    bytes: usize,
    gains: Vec<(usize, u128)>,
    shared: bool,
}
#[derive(Default, Clone)]
struct Plan {
    bytes: usize,
    gain: u128,
    picks: Vec<usize>,
}
fn prune(mut plans: Vec<Plan>) -> Vec<Plan> {
    plans.sort_by_key(|p| (p.bytes, std::cmp::Reverse(p.gain)));
    let mut best = None;
    plans.retain(|p| {
        if best.is_none_or(|g| p.gain > g) {
            best = Some(p.gain);
            true
        } else {
            false
        }
    });
    plans
}
fn combine(a: &[Plan], b: &[Plan], limit: usize) -> Vec<Plan> {
    let mut plans = vec![];
    for x in a {
        for y in b {
            if y.bytes > limit - x.bytes {
                break;
            }
            plans.push(Plan {
                bytes: x.bytes + y.bytes,
                gain: x.gain + y.gain,
                picks: x.picks.iter().chain(&y.picks).copied().collect(),
            });
        }
    }
    prune(plans)
}

/// Union offers which compete for a call. Independent components compose
/// by sparse knapsack. Within a component enumerate the new alternatives
/// and solve the disjoint identity offers for the remaining marginal gain.
fn select(offers: &[Offer], limit: usize) -> Vec<usize> {
    let mut owner = HashMap::new();
    let mut parent: Vec<_> = (0..offers.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for (i, o) in offers.iter().enumerate() {
        for &(call, _) in &o.gains {
            if let Some(prev) = owner.insert(call, i) {
                let j = root(&mut parent, prev);
                parent[j] = i;
            }
        }
    }
    let mut components = IndexMap::<_, Vec<_>>::new();
    for (i, offer) in offers.iter().enumerate() {
        if !offer.gains.is_empty() {
            components.entry(root(&mut parent, i)).or_default().push(i);
        }
    }
    let mut plans = vec![Plan::default()];
    for ids in components.values() {
        let (shared, simple): (Vec<_>, Vec<_>) =
            ids.iter().copied().partition(|&i| offers[i].shared);
        let mut local = vec![];
        // Identical layouts may join several template families. Keep the
        // exploration bound even when those families bridge components.
        for mask in 0..1usize << shared.len().min(SHARED) {
            let mut chosen = Plan::default();
            let mut gains = HashMap::<usize, u128>::new();
            for (bit, &i) in shared.iter().take(SHARED).enumerate() {
                if mask & (1 << bit) == 0 {
                    continue;
                }
                chosen.bytes += offers[i].bytes;
                chosen.picks.push(i);
                for &(call, g) in &offers[i].gains {
                    let prev = gains.entry(call).or_default();
                    *prev = (*prev).max(g);
                }
            }
            if chosen.bytes > limit {
                continue;
            }
            chosen.gain = gains.values().sum();
            let mut options = vec![chosen];
            for &i in &simple {
                let gain = offers[i]
                    .gains
                    .iter()
                    .map(|&(call, g)| g.saturating_sub(*gains.get(&call).unwrap_or(&0)))
                    .sum();
                if gain > 0 {
                    options = combine(
                        &options,
                        &[
                            Plan::default(),
                            Plan {
                                bytes: offers[i].bytes,
                                gain,
                                picks: vec![i],
                            },
                        ],
                        limit,
                    );
                }
            }
            local.extend(options);
        }
        plans = combine(&plans, &prune(local), limit);
    }
    plans.pop().unwrap_or_default().picks
}

impl<'id> Module<'id> {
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
        let signal_end = self.graph.nodes().len();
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
        let mut families = IndexMap::<Key, Vec<usize>>::new();
        let mut demands = vec![];
        for (call, (event, ticks, uses)) in calls {
            let (key, values) = compiler
                .residual(self.application(call))
                .map_err(|e| e.at(event))?;
            let common = self.execute(compiler.templates.get(key).base.clone());
            let args = self.arguments(self.domain(call), &values, None);
            let plain = self.add(Head::Apply, [common, args]);
            self.equate(call, plain);
            families.entry(key).or_default().push(demands.len());
            demands.push(Demand {
                call,
                ticks,
                uses,
                args,
                values,
                plain,
                alternatives: vec![],
            });
        }
        let limit = if timed {
            compiler.specialization_bytes.unwrap_or(4096)
        } else {
            0
        };
        let mut offers = Vec::<Offer>::new();
        let mut programs = Vec::<Shared<Choice>>::new();
        let mut prices = HashMap::new();
        if limit > 0 {
            for (key, rows) in families {
                let template = compiler.templates.get(key);
                let fixed = rows
                    .iter()
                    .map(|&i| Pattern::fixed(&template.graph, &demands[i].values))
                    .collect::<Vec<_>>();
                let ticks = rows.iter().map(|&i| demands[i].ticks).collect::<Vec<_>>();
                let counts = rows.iter().map(|&i| demands[i].uses).collect::<Vec<_>>();
                for (pattern, uses, extra) in candidates(&fixed, &ticks, &counts) {
                    let Some(choice) = template.variant(&pattern) else {
                        continue;
                    };
                    if choice.bytes() > limit {
                        continue;
                    }
                    let f = self.execute(choice.clone());
                    if let Some(out) = listing.as_deref_mut() {
                        use std::fmt::Write;
                        let _ = writeln!(
                            out,
                            "specialization {f} {:?}  {} applications  {} bytes",
                            pattern.0,
                            uses.len(),
                            choice.bytes()
                        );
                    }
                    let offer = programs
                        .iter()
                        .position(|c| Shared::ptr_eq(c, &choice) || c.same(&choice))
                        .unwrap_or_else(|| {
                            programs.push(choice.clone());
                            offers.push(Offer {
                                bytes: choice.bytes(),
                                gains: vec![],
                                shared: extra,
                            });
                            offers.len() - 1
                        });
                    for row in uses {
                        let index = rows[row];
                        let d = &mut demands[index];
                        let target = self.target(d.call);
                        let saved = *prices.entry((key, target, f)).or_insert_with(|| {
                            template
                                .base
                                .price_at(builder, target)
                                .saving(choice.price_at(builder, target))
                        });
                        let gain = d.ticks * u128::from(saved);
                        if gain > 0 && !d.alternatives.iter().any(|(i, _, _)| *i == offer) {
                            let fast = self.add(Head::Apply, [f, d.args]);
                            self.equate(d.call, fast);
                            if let Some(out) = listing.as_deref_mut() {
                                use std::fmt::Write;
                                let _ = writeln!(
                                    out,
                                    "  application {} -> {fast}  saves {saved} x {} ticks",
                                    d.call, d.ticks
                                );
                            }
                            offers[offer].shared |= extra;
                            offers[offer].gains.push((index, gain));
                            d.alternatives.push((offer, gain, fast));
                        }
                    }
                }
            }
        }
        self.rebuild();
        // Expressions introduced for clips cannot be signal dependencies.
        // Each set names the selected application producers in a signal DAG.
        // Two ports can demand the same upstream application.
        let mut costs = HashMap::<_, (crate::work::Work, Vec<Id>)>::new();
        for (index, e) in self.graph.nodes()[..signal_end].iter().enumerate() {
            let id = Id::from(index);
            let class = self.graph.find(id);
            let mut producers = Vec::new();
            match e.head {
                Head::Black => (),
                Head::Layer(_, true) if !e.children.is_empty() => (),
                Head::Mix if !e.children.is_empty() => (),
                Head::Apply if self.functions.contains_key(&e.children[0]) => producers.push(id),
                _ => continue,
            }
            let valid = e.signals().iter().all(|&child| {
                let input = self.graph.find(child);
                let Some((_, upstream)) = costs.get(&input) else {
                    return false;
                };
                if self.node(self.selected[&input]).head == Head::Black {
                    return false;
                }
                producers.extend_from_slice(upstream);
                true
            });
            if !valid {
                continue;
            }
            producers.sort_unstable();
            producers.dedup();
            let mut work = crate::work::Work::default();
            for &producer in &producers {
                work += self.functions[&self.node(producer).children[0]].work;
            }
            if costs
                .get(&class)
                .is_none_or(|(prior, _)| work.loss() <= prior.loss())
            {
                self.selected.insert(class, id);
                costs.insert(class, (work, producers));
            }
        }

        let chosen = select(&offers, limit);
        if let Some(out) = listing {
            use std::fmt::Write;
            let total = chosen.iter().map(|&i| offers[i].bytes).sum::<usize>();
            let _ = writeln!(out, "specialization budget {total}/{limit} bytes");
        }
        for d in demands {
            let best = d
                .alternatives
                .iter()
                .filter(|(i, _, _)| chosen.contains(i))
                .max_by_key(|(_, gain, _)| *gain)
                .map_or(d.plain, |&(_, _, id)| id);
            self.selected.insert(self.graph.find(d.call), best);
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
        let offer = |bytes, gains, shared| Offer {
            bytes,
            gains,
            shared,
        };
        let offers = [
            offer(3, vec![(0, 10), (1, 15)], false),
            offer(4, vec![(2, 19)], false),
            offer(3, vec![(0, 9), (2, 18)], true),
            offer(2, vec![(1, 13), (2, 17)], true),
            offer(2, vec![(3, 9)], false),
        ];
        let evaluate = |picks: &[usize]| {
            let mut work = [0u128; 4];
            let mut bytes = 0;
            for &i in picks {
                bytes += offers[i].bytes;
                for &(call, gain) in &offers[i].gains {
                    work[call] = work[call].max(gain);
                }
            }
            (work.iter().sum::<u128>(), std::cmp::Reverse(bytes))
        };
        for limit in 0..=15 {
            let best = (0..1 << offers.len())
                .map(|mask| {
                    evaluate(
                        &(0..offers.len())
                            .filter(|i| mask & (1 << i) != 0)
                            .collect::<Vec<_>>(),
                    )
                })
                .filter(|(_, std::cmp::Reverse(bytes))| *bytes <= limit)
                .max()
                .unwrap();
            assert_eq!(evaluate(&select(&offers, limit)), best);
        }
    }

    #[test]
    fn different_arguments_share_a_nonidentity_partial_application() {
        use donder_language::script::check_script;
        let d=check_script("effect Stripe { param n: int in 1..30; param gain: float in 0.0..1.0; sample { rgb(pixel.index % n, time * gain, 0.0) } }").unwrap().remove(0);
        let mut templates = crate::lower::Templates::default();
        let mut args = vec![];
        for gain in [0.25, 0.75] {
            let inv = d
                .invoke(vec![Value::Int(3), Value::Float(gain)], Box::default())
                .unwrap();
            let body = crate::Residual::apply(&inv, Default::default(), &[]).unwrap();
            let (key, values) = templates.intern(&body).unwrap();
            args.push((key, Pattern::fixed(&templates.get(key).graph, &values)));
        }
        assert_eq!(args[0].0, args[1].0);
        let options = candidates(&[args[0].1.clone(), args[1].1.clone()], &[5, 6], &[1, 1]);
        let (p, rows, extra) = &options[0];
        assert!(*extra);
        assert_eq!(rows, &[0, 1]);
        assert_eq!(p.0.len(), 1);
        assert!(templates.get(args[0].0).variant(p).is_some());
    }
}
