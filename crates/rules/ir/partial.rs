//! Scheduled beta reduction of closed applications. The matching domain
//! is the original environment. One subset substitution represents any
//! order of single-slot reductions, without the factorial permutations.
use crate::{
    ir::{Expr, Module, Sorts, execute},
    lower::{Key, Pattern, Templates},
};
use donder_language::ir::Head;
#[cfg(test)]
use donder_runtime_types::Value;
use egg::{Applier, EGraph, ENodeOrVar, Id, PatternAst, Searcher, Subst, Symbol, Var};
use indexmap::IndexMap;
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
};

const WIDTH: usize = 8;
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
    // Rank before any substitution or saturation. Duration is an upper
    // proxy for demand. For equal duration prefer more fixed operands,
    // then the assignment itself so editor ordering cannot break ties.
    let rank = |p: Pattern, rows: Vec<usize>| {
        let demand = rows.iter().map(|&i| ticks[i]).sum::<u128>();
        (std::cmp::Reverse((demand, p.0.len())), p, rows)
    };
    let mut common = Vec::new();
    for (rows, mut p) in shared {
        p.0.sort_unstable();
        if identities.get(&p) != Some(&rows) {
            common.push(rank(p, rows));
        }
    }
    // Single-use applications can lose their entire environment. Use
    // unfilled shared slots for full tuples in deterministic demand order.
    let mut tuples = IndexMap::<Pattern, Vec<usize>>::new();
    for (i, p) in fixed.iter().enumerate() {
        if !p.0.is_empty() {
            tuples.entry(p.clone()).or_default().push(i);
        }
    }
    let room = WIDTH.saturating_sub(common.len());
    let mut full = tuples
        .into_iter()
        .filter(|(p, rows)| {
            room > 0 && identities.get(p) != Some(rows) && !common.iter().any(|(_, q, _)| q == p)
        })
        .map(|(p, rows)| rank(p, rows))
        .collect::<Vec<_>>();
    if full.len() > room {
        full.select_nth_unstable(room);
        full.truncate(room);
    }
    let mut joint = identities
        .into_iter()
        .map(|(p, rows)| rank(p, rows))
        .collect::<Vec<_>>();
    common.extend(full);
    // Partition rather than sorting the entire population of calls.
    let mut result = Vec::new();
    for (group, extra) in [(&mut joint, false), (&mut common, true)] {
        if group.len() > WIDTH {
            group.select_nth_unstable(WIDTH);
            group.truncate(WIDTH);
        }
        group.sort_unstable();
        result.extend(group.drain(..).map(|(_, p, rows)| (p, rows, extra)));
    }
    result
}

/// Only the scheduler chooses which fixed subsets to visit. It does not
/// consult code sizes, the user's memory policy or the work model.
struct Scheduled {
    key: Key,
    fixed: Pattern,
    patterns: Vec<Pattern>,
}

impl Module<'_> {
    pub(crate) fn specialize(
        &mut self,
        templates: &mut Templates,
        ticks: &HashMap<Id, (u128, usize)>,
        mut listing: Option<&mut String>,
    ) {
        let mut families = IndexMap::<Key, IndexMap<Id, (u128, usize)>>::new();
        let mut arities = BTreeSet::new();
        for &(app, key) in &self.seeds {
            let e = self.node(app);
            arities.insert(e.children.len());
            let args = e.children[1];
            let entry = families.entry(key).or_default().entry(args).or_default();
            let (duration, count) = ticks.get(&app).copied().unwrap_or((1, 1));
            entry.0 += duration;
            entry.1 += count;
        }
        let mut schedule = HashMap::new();
        for (key, sites) in families {
            let template = templates.get(key);
            let f = self.execute(template.base.clone());
            let mut fixed = Vec::new();
            let mut durations = Vec::new();
            let mut counts = Vec::new();
            for (&args, &(duration, count)) in &sites {
                let slots = self.node(args);
                let start = 1 + usize::from(matches!(slots.head, Head::Slots(true)));
                let values = slots.children[start..]
                    .iter()
                    .map(|id| self.value(*id).clone())
                    .collect::<Vec<_>>();
                fixed.push(Pattern::fixed(&template.graph, &values));
                durations.push(duration);
                counts.push(count);
            }
            let mut patterns = vec![Vec::new(); sites.len()];
            for (pattern, rows, _) in candidates(&fixed, &durations, &counts) {
                if let Some(out) = listing.as_deref_mut() {
                    use std::fmt::Write;
                    let _ = writeln!(
                        out,
                        "specialization {f} {:?}  {} applications",
                        pattern.0,
                        rows.len()
                    );
                }
                for i in rows {
                    patterns[i].push(pattern.clone());
                }
            }
            for ((args, fixed), patterns) in sites.into_keys().zip(fixed).zip(patterns) {
                if !patterns.is_empty() || !template.others.is_empty() {
                    schedule.insert(
                        (f, args),
                        Scheduled {
                            key,
                            fixed,
                            patterns,
                        },
                    );
                }
            }
        }
        if schedule.is_empty() {
            self.rebuild();
            return;
        }

        // Match against the generic applications before merging signal
        // aliases. An operand must still denote its original typed witness.
        self.graph.rebuild();
        let rule = PartialApply {
            templates: RefCell::new(templates),
            schedule,
        };
        let patterns = arities
            .into_iter()
            .map(|arity| {
                let mut ast = PatternAst::default();
                let children = (0..arity)
                    .map(|i| ast.add(ENodeOrVar::Var(Var::from_u32(i as u32))))
                    .collect::<Vec<_>>();
                ast.add(ENodeOrVar::ENode(Expr::new(Head::Apply, children)));
                egg::Pattern::new(ast)
            })
            .collect::<Vec<_>>();
        let matches = patterns
            .iter()
            .flat_map(|p| p.search(&self.graph))
            .collect::<Vec<_>>();
        rule.apply_matches(&mut self.graph, &matches, Symbol::from("partial-apply"));
        self.rebuild();
    }
}

struct PartialApply<'a> {
    templates: RefCell<&'a mut Templates>,
    schedule: HashMap<(Id, Id), Scheduled>,
}
impl Applier<Expr, Sorts> for PartialApply<'_> {
    fn apply_one(
        &self,
        eg: &mut EGraph<Expr, Sorts>,
        class: Id,
        subst: &Subst,
        _: Option<&PatternAst<Expr>>,
        _: Symbol,
    ) -> Vec<Id> {
        let f = subst[Var::from_u32(0)];
        let args = subst[Var::from_u32(1)];
        let Some(site) = self.schedule.get(&(f, args)) else {
            return vec![];
        };
        let slots = eg.id_to_node(args).clone();
        let Head::Slots(black) = slots.head else {
            unreachable!("residual arguments")
        };
        let first = 1 + usize::from(black);
        let mut templates = self.templates.borrow_mut();
        let t = templates.get(site.key);
        let inputs = (0..t.graph.inputs())
            .map(|i| subst[Var::from_u32(i + 2)])
            .collect::<Vec<_>>();
        let mut changed = Vec::new();
        let mut add = |eg: &mut EGraph<Expr, Sorts>, choice, pack| {
            let function = execute(eg, choice);
            let app = eg.add(Expr::new(
                Head::Apply,
                [function, pack]
                    .into_iter()
                    .chain(inputs.iter().copied())
                    .collect::<Vec<_>>(),
            ));
            if eg.union(class, app) {
                changed.push(app);
            }
        };
        for other in &t.others {
            add(eg, other.clone(), args)
        }
        for pattern in &site.patterns {
            // The search heuristic is not trusted to justify this equality.
            assert!(
                pattern
                    .0
                    .iter()
                    .all(|v| site.fixed.0.binary_search(v).is_ok())
            );
            let Some(variant) = t.variant(pattern) else {
                continue;
            };
            let compact = slots.children[..first]
                .iter()
                .copied()
                .chain(variant.keep.iter().map(|i| slots.children[first + i]))
                .collect::<Vec<_>>();
            let pack = eg.add(Expr::new(slots.head, compact));
            for choice in &variant.choices {
                add(eg, choice.clone(), pack)
            }
        }
        changed
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thousand_identity_combinations_have_bounded_deterministic_search() {
        use crate::lower::Scalar;
        let mut patterns = (0..1000)
            .map(|i| {
                Pattern(
                    (0..10)
                        .map(|bit| (bit, Scalar::Int((i >> bit) & 1)))
                        .collect(),
                )
            })
            .collect::<Vec<_>>();
        let mut ticks = vec![1; patterns.len()];
        ticks[999] = 50;
        let shortlist = |patterns: &[Pattern], ticks: &[u128]| {
            let choices = candidates(patterns, ticks, &[1; 1000]);
            assert_eq!(choices.len(), 2 * WIDTH);
            for (p, rows, _) in &choices {
                for &i in rows {
                    assert!(p.0.iter().all(|value| patterns[i].0.contains(value)));
                }
            }
            choices.into_iter().map(|(p, _, _)| p).collect::<Vec<_>>()
        };
        let chosen = shortlist(&patterns, &ticks);
        assert_eq!(chosen[0], patterns[999]);
        patterns.reverse();
        ticks.reverse();
        assert_eq!(chosen, shortlist(&patterns, &ticks));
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
        let (p, rows, extra) = options.iter().find(|(_, rows, _)| rows.len() == 2).unwrap();
        assert!(*extra);
        assert_eq!(rows, &[0, 1]);
        assert_eq!(p.0.len(), 1);
        let template = templates.get(args[0].0);
        let initial = template.graph.params().len();
        let variant = template.variant(p).unwrap();
        assert_eq!(variant.keep.len(), initial - 1);
        for c in &variant.choices {
            assert_eq!(c.graph.params().len(), variant.keep.len());
        }
        let full = template.variant(&args[0].1).unwrap();
        assert!(full.keep.is_empty());
        assert!(full.choices.iter().all(|c| c.graph.params().is_empty()));
    }
}
