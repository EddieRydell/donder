//! Whole-show extraction. Only applications with the same bindings are
//! equivalent. Specializing a function does not equate it with its template.
use crate::{
    Compiler,
    ir::Module,
    lower::{Choice, Templates},
};
use donder_language::ir::Head;
use donder_runtime::{ShowBuilder, TargetHandle};
use donder_runtime_types::Shared;
use egg::Id;
use std::collections::HashMap;

struct Offer {
    function: Shared<Choice>,
    benefit: u128,
    selected: bool,
}
impl Offer {
    fn bytes(&self) -> usize {
        self.function.bytes()
    }
}

#[derive(Default)]
struct Budget {
    offers: Vec<Offer>,
}
impl Budget {
    /// Sparse 0/1 knapsack. At each price keep only the highest benefit,
    /// discarding states dominated by a cheaper one. Never allocate by the
    /// caller's byte limit. Ties prefer lower storage, then earlier offers.
    fn select(&mut self, limit: usize) {
        if self.offers.iter().map(Offer::bytes).sum::<usize>() <= limit {
            for offer in &mut self.offers {
                offer.selected = true
            }
            return;
        }
        let mut frontier = vec![(0usize, 0u128, None)];
        let mut paths = Vec::new();
        for (id, offer) in self.offers.iter().enumerate() {
            let bytes = offer.bytes();
            if bytes > limit {
                continue;
            }
            let mut candidates = Vec::with_capacity(2 * frontier.len());
            for &(used, gain, path) in &frontier {
                candidates.push((used, gain, false, path));
                if used <= limit - bytes {
                    candidates.push((used + bytes, gain.saturating_add(offer.benefit), true, path))
                }
            }
            candidates.sort_unstable_by_key(|&(cost, gain, take, _)| {
                (cost, std::cmp::Reverse(gain), take)
            });
            frontier.clear();
            for (cost, gain, take, mut path) in candidates {
                if frontier.last().is_some_and(|&(_, best, _)| gain <= best) {
                    continue;
                }
                if take {
                    paths.push((id, path));
                    path = Some(paths.len() - 1)
                }
                frontier.push((cost, gain, path))
            }
        }
        let mut at = frontier.last().and_then(|x| x.2);
        while let Some(i) = at {
            let (id, prev) = paths[i];
            self.offers[id].selected = true;
            at = prev
        }
    }

    fn offer(&mut self, f: &Shared<Choice>) -> usize {
        self.offers
            .iter()
            .position(|o| Shared::ptr_eq(&o.function, f) || o.function.same(f))
            .unwrap_or_else(|| {
                self.offers.push(Offer {
                    function: f.clone(),
                    benefit: 0,
                    selected: false,
                });
                self.offers.len() - 1
            })
    }
}
impl<'id> Module<'_, 'id> {
    pub(crate) fn extract(
        &mut self,
        root: Id,
        compiler: &mut Compiler,
        builder: &ShowBuilder<'id>,
        timed: bool,
    ) -> Id {
        let roots = self.node(root).children.clone();
        let mut templates = Templates::default();
        self.signals(roots[0], &mut templates);
        let signal_end = self.graph.nodes().len();
        let mut calls = indexmap::IndexMap::new();
        for &id in &roots[1..] {
            let Head::Clip(i) = self.node(id).head else {
                continue;
            };
            let call = self.node(id).children[0];
            let duration = self.sites[i].duration.as_ticks();
            let ticks = calls.entry(call).or_insert((self.sites[i].target, 0u128));
            ticks.1 += u128::from(duration);
        }
        let mut clips = Vec::with_capacity(calls.len());
        for (call, (target, ticks)) in calls {
            let (base, alternative, values) =
                compiler.alternatives(self.application(call), &mut templates, timed);
            let args = self.arguments(values, None);
            let common = self.execute(base);
            let plain = self.add(Head::Apply, [common, args]);
            self.equate(call, plain);

            let fast = alternative.map(|choice| {
                let specialized = self.execute(choice);
                let fast = self.add(Head::Apply, [specialized, args]);
                self.equate(call, fast);
                fast
            });
            clips.push((target, ticks, plain, fast));
        }
        compiler.finish();
        drop(templates);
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
                Head::Layer(i) if self.enabled[i] && !e.children.is_empty() => (),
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
        let mut budget = Budget::default();
        let mut prices = HashMap::<(TargetHandle<'id>, Id, Id), (usize, u64)>::new();
        let mut pending = Vec::new();
        for (target, ticks, plain, fast) in clips {
            let call = self.graph.find(plain);
            self.selected.insert(call, plain);
            let Some(fast) = fast else { continue };
            let generic = self.node(plain).children[0];
            let other = self.node(fast).children[0];
            let (offer, saved) = *prices.entry((target, generic, other)).or_insert_with(|| {
                let base = &self.functions[&generic];
                let alternative = &self.functions[&other];
                let saved = base
                    .price_at(builder, target)
                    .saving(alternative.price_at(builder, target));
                (budget.offer(alternative), saved)
            });
            if saved > 0 {
                let gain = &mut budget.offers[offer].benefit;
                *gain = gain.saturating_add(ticks.saturating_mul(u128::from(saved)));
                pending.push((call, fast, offer));
            }
        }
        budget.select(compiler.specialization_bytes.unwrap_or(4096));
        for (call, fast, offer) in pending {
            if budget.offers[offer].selected {
                self.selected.insert(call, fast);
            }
        }
        debug_assert!(
            self.selected
                .iter()
                .all(|(&from, &to)| self.graph.find(from) == self.graph.find(to))
        );
        root
    }
}
