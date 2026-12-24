//! Scheduled beta reduction of closed applications. The matching domain
//! is the original environment. One subset substitution represents any
//! order of single-slot reductions, without the factorial permutations.
use super::show::Calls;
use crate::show::Head;
use crate::show::Id;
use crate::{
    cache::Templates,
    lower::Body,
    optimize::{Pattern, WIDTH},
    show::Module,
    vm::Choice,
};
#[cfg(test)]
use donder_language::values::Value;
use egglog::util::IndexMap;
#[cfg(test)]
use std::collections::HashMap;

struct Family {
    key: Body,
    operator: Option<Id>,
    apps: Vec<Id>,
}

/// Substitutions on disjoint rows with the same set of formals.
type Assignments = Vec<(Pattern, Vec<usize>)>;

enum Schedule {
    Generic(Vec<usize>),
    Substitute(Assignments),
}

impl Module {
    pub(crate) fn specialize(
        &mut self,
        templates: &mut Templates,
        ticks: &Calls,
        fusions: usize,
        mut listing: Option<&mut String>,
    ) {
        // The product is the whole demand for one template. Operators
        // have their own classes because their inputs can be rewritten.
        let mut families = IndexMap::default();
        for &(app, key) in &self.seeds {
            let operator = (!ticks.contains_key(&app)).then_some(app);
            families
                .entry((key, operator))
                .or_insert_with(Vec::new)
                .push(app);
        }
        let mut groups: Vec<_> = families.into_iter().collect();
        // Spend the substitution budget where a match can remove the most
        // repeated work. Weight by active pixel-ticks and the static trip
        // counts of pixel reductions. This orders matches only. The whole
        // show cost judgment still chooses among all admitted alternatives.
        groups.sort_by_cached_key(|((key, _), apps)| {
            let repeats = templates.db.repeats(*key);
            std::cmp::Reverse(
                apps.iter()
                    .map(|a| self.demand(ticks, a).0)
                    .sum::<u128>()
                    .saturating_mul(1 + repeats),
            )
        });
        // Every earlier fusion contributes at most one binary decision.
        let mut remaining = (32768 / self.seeds.len().max(1)).clamp(32, 512) >> fusions;
        let width = match groups.len() {
            0 | 1 => remaining,
            n if n >= remaining.ilog2() as usize => 2,
            _ => WIDTH,
        };
        let mut groups = groups.into_iter();
        loop {
            // Batch a new generic with its first competitors. Until it
            // has a schedule, estimate one competing implementation for
            // planning the next family's work. A cached template can
            // reserve its whole share. Only admission below spends budget.
            let mut capacity = remaining;
            let mut ready = Vec::new();
            for ((key, operator), apps) in groups.by_ref() {
                let family = Family {
                    key,
                    operator,
                    apps,
                };
                let cap = capacity.min(width);
                let matches = if cap > 1 {
                    let matches = self.assignments(templates, &family, ticks);
                    for (pattern, _) in matches.iter().take(cap - 1).flatten() {
                        templates.prepare(key, pattern);
                    }
                    capacity /= if templates.get(key).choices.is_empty() {
                        2
                    } else {
                        cap
                    };
                    matches
                } else {
                    Vec::new()
                };
                ready.push((family, matches));
                if cap > 1 && capacity <= 1 {
                    break;
                }
            }
            templates.solve();
            for (family, matches) in ready {
                remaining /= self.introduce(
                    templates,
                    family,
                    matches,
                    remaining.min(width),
                    listing.as_deref_mut(),
                );
            }
            if groups.len() == 0 {
                break;
            }
        }
    }

    fn demand(&self, ticks: &Calls, id: &Id) -> (u128, usize) {
        let (duration, uses) = ticks.get(id).copied().unwrap_or((1, 1));
        let Head::Domain(_, count, ..) = self.node(self.domain(*id)).head else {
            unreachable!()
        };
        (
            duration * u128::from(count.unwrap_or(1).max(1) as u32),
            uses,
        )
    }

    fn assignments(
        &self,
        templates: &mut Templates,
        family: &Family,
        ticks: &Calls,
    ) -> Vec<Assignments> {
        let apps = &family.apps;
        let key = family.key;
        let values = apps.iter().map(|&app| {
            let slots = self.node(self.node(app).children[1]);
            let start = 1 + usize::from(matches!(slots.head, Head::Slots(true)));
            slots.children[start..]
                .iter()
                .map(|&id| self.value(id))
                .collect::<Vec<_>>()
        });
        let (durations, counts): (Vec<_>, Vec<_>) =
            apps.iter().map(|id| self.demand(ticks, id)).unzip();
        // Disjoint substitutions of the same formals commute. Expose
        // their product as one equality. Each row keeps its own fixed
        // values and its own list of live residual parameters.
        let mut matches = IndexMap::default();
        for (pattern, rows, _) in templates.db.patterns(key.env, values, &durations, &counts) {
            let formals = pattern.formals();
            matches
                .entry(formals)
                .or_insert_with(Vec::new)
                .push((pattern, rows));
        }
        let mut matches: Vec<_> = matches.into_values().collect();
        matches.sort_by_cached_key(|group| {
            std::cmp::Reverse(
                group
                    .iter()
                    .flat_map(|(_, rows)| rows)
                    .map(|&i| durations[i])
                    .sum::<u128>(),
            )
        });
        matches
    }

    fn introduce(
        &mut self,
        templates: &mut Templates,
        family: Family,
        matches: Vec<Assignments>,
        cap: usize,
        mut listing: Option<&mut String>,
    ) -> usize {
        let Family {
            key,
            operator,
            apps,
        } = family;
        let f = self.execute(templates.get(key).choices[0].clone());
        let base = apps
            .iter()
            .map(|&app| self.project_call(app, f, None))
            .collect::<Vec<_>>();
        let class = if let Some(id) = operator {
            self.equivalent(id, base[0]);
            base[0]
        } else {
            let tuple = self.add(Head::Calls, base);
            for (index, &call) in apps.iter().enumerate() {
                self.position(call, tuple, index);
            }
            tuple
        };
        if cap <= 1 {
            return 1;
        }
        let template = templates.get(key);
        // Reserve the first competing witness for a hot-loop algebraic
        // change. Individual substitutions could otherwise take the entire beam.
        let mut schedules = matches
            .into_iter()
            .map(Schedule::Substitute)
            .collect::<Vec<_>>();
        let mut generic = (1..template.choices.len()).collect::<Vec<_>>();
        if let Some(i) = Choice::sibling(&template.choices) {
            generic.swap(0, i - 1);
            schedules.insert(0, Schedule::Generic(generic));
        } else {
            schedules.push(Schedule::Generic(generic));
        }
        let mut alternatives = vec![class];
        // Round robin over substitutions and generic bodies.
        // Stop when the rule has no further witnesses to introduce.
        'round: for round in 0..cap {
            let mut any = false;
            for schedule in &schedules {
                let rows = match schedule {
                    Schedule::Substitute(group) => {
                        let mut rows = if operator.is_some() {
                            vec![class]
                        } else {
                            self.node(class).children.to_vec()
                        };
                        let mut active = false;
                        for (pattern, indices) in group {
                            let variant = templates.variant(key, pattern);
                            if round == 0
                                && let Some(out) = listing.as_deref_mut()
                            {
                                use std::fmt::Write;
                                let f = self.node(apps[0]).children[0];
                                let _ = writeln!(
                                    out,
                                    "specialization {f} {:?}  {} applications",
                                    pattern.0,
                                    indices.len()
                                );
                            }
                            active |= round < variant.choices.len();
                            let choice = variant.choices.get(round).unwrap_or(&variant.choices[0]);
                            let f = self.execute(choice.clone());
                            for &i in indices {
                                rows[i] = self.project_call(apps[i], f, Some(&variant.keep));
                            }
                        }
                        if !active {
                            continue;
                        }
                        rows
                    }
                    Schedule::Generic(generic) => {
                        let Some(&index) = generic.get(round) else {
                            continue;
                        };
                        let choice = &templates.get(key).choices[index];
                        let f = self.execute(choice.clone());
                        apps.iter()
                            .map(|&id| self.project_call(id, f, None))
                            .collect()
                    }
                };
                any = true;
                let other = if operator.is_some() {
                    rows[0]
                } else {
                    self.add(Head::Calls, rows)
                };
                if !alternatives.contains(&other) {
                    self.equivalent(class, other);
                    alternatives.push(other);
                    if alternatives.len() >= cap {
                        break 'round;
                    }
                }
            }
            if !any {
                break;
            }
        }
        alternatives.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thousand_identity_combinations_have_bounded_deterministic_search() {
        use donder_language::{
            ir::{Domain, Param},
            values::Type,
        };
        let mut db = crate::lower::Database::default();
        let env = db.signature(vec![
            Param {
                ty: Type::Int,
                domain: Domain::PARAM,
                range: Some((0., 1.))
            };
            10
        ]);
        let mut patterns = (0..1000)
            .map(|i| {
                (0..10)
                    .map(|bit| Value::Int((i >> bit) & 1))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let mut ticks = vec![1; patterns.len()];
        ticks[999] = 50;
        let mut shortlist = |patterns: &[Vec<Value>], ticks: &[u128]| {
            let choices = db.patterns(env, patterns, ticks, &[1; 1000]);
            assert_eq!(choices.len(), 2 * WIDTH);
            for (p, rows, _) in &choices {
                for &i in rows {
                    for &(k, scalar) in &p.0 {
                        assert_eq!(patterns[i][k as usize], scalar.value());
                    }
                }
            }
            choices.into_iter().map(|(p, _, _)| p).collect::<Vec<_>>()
        };
        let chosen = shortlist(&patterns, &ticks);
        assert_eq!(
            chosen[0].0.iter().map(|v| v.1.value()).collect::<Vec<_>>(),
            patterns[999]
        );
        let mut columns = HashMap::new();
        for pattern in &chosen[WIDTH..] {
            *columns.entry(pattern.formals()).or_insert(0) += 1;
        }
        assert!(columns.values().all(|&count| count == 2));
        patterns.reverse();
        ticks.reverse();
        assert_eq!(chosen, shortlist(&patterns, &ticks));
    }

    #[test]
    fn joint_substitution_preserves_the_other_arguments_of_each_call() {
        use crate::show::Binding;
        let d = donder_frontend::check_script(
            "effect Stripe { param n: int in 1..30; param gain: float in 0.0..1.0; sample { rgb(pixel.index % n, time * gain, 0.0) } }"
        ).unwrap().script.into_definitions().remove(0);
        let mut m = Module::default();
        let mut clips = vec![];
        let mut calls = vec![];
        for (i, n) in [3, 3, 4, 4].into_iter().enumerate() {
            let call = d
                .invoke(
                    vec![Value::Int(n), Value::Float([0.25, 0.75][i % 2])],
                    Box::default(),
                )
                .unwrap();
            let app = m.apply(
                Binding {
                    invocation: &call,
                    constants: Default::default(),
                    live: vec![],
                },
                None,
                vec![],
            );
            let at = m.add(Head::At(i as u32, 1), []);
            clips.push(m.add(Head::Clip(i, None, false), [app, at]));
            calls.push(app);
        }
        let layer = m.add(Head::Layer(0, true), clips.clone());
        let root = m.add(
            Head::Show,
            std::iter::once(layer).chain(clips).collect::<Vec<_>>(),
        );
        m.saturate(root, &mut crate::Compiler::default(), None);
        let (class, _) = m.projection(calls[0]).unwrap();
        for (i, &app) in calls.iter().enumerate() {
            assert_eq!(m.projection(app), Some((class, i)));
        }
        let tuple = m
            .graph
            .members(class)
            .iter()
            .map(|&id| m.node(id))
            .find(|t| {
                let f = |i: usize| m.node(t.children[i]).children[0];
                f(0) == f(1)
                    && f(2) == f(3)
                    && f(0) != f(2)
                    && t.children
                        .iter()
                        .all(|&id| m.node(m.node(id).children[1]).children.len() == 2)
            })
            .unwrap();
        for (i, &id) in tuple.children.iter().enumerate() {
            let args = m.node(id).children[1];
            assert_eq!(
                *m.value(m.node(args).children[1]),
                Value::Float([0.25, 0.75][i % 2])
            );
        }
        assert!(
            m.graph
                .bindings
                .functions
                .values()
                .all(|t| t.demand.get().is_none() && t.encoded.get().is_none())
        );
    }

    #[test]
    fn different_arguments_share_a_nonidentity_partial_application() {
        use donder_frontend::check_script;
        let d=check_script("effect Stripe { param n: int in 1..30; param gain: float in 0.0..1.0; sample { rgb(pixel.index % n, time * gain, 0.0) } }").unwrap().script.into_definitions().remove(0);
        let mut templates = crate::cache::Templates::default();
        let mut args = vec![];
        for gain in [0.25, 0.75] {
            let inv = d
                .invoke(vec![Value::Int(3), Value::Float(gain)], Box::default())
                .unwrap();
            let call = crate::compose::application::Call::new(crate::show::Binding {
                invocation: &inv,
                constants: Default::default(),
                live: vec![],
            });
            let body = templates.bind(
                &call,
                crate::compose::application::Arguments::new(&call, &[]),
            );
            args.push(templates.intern(&body));
        }
        assert_eq!(args[0].0, args[1].0);
        let key = args[0].0;
        let options =
            templates
                .db
                .patterns(key.env, args.iter().map(|(_, xs)| xs), &[5, 6], &[1, 1]);
        let (p, rows, extra) = options.iter().find(|(_, rows, _)| rows.len() == 2).unwrap();
        assert!(*extra);
        assert_eq!(rows, &[0, 1]);
        assert_eq!(p.0.len(), 1);
        let initial = templates.db.params(key.env).len();
        let variant = templates.variant(key, p);
        assert_eq!(variant.keep.len(), initial - 1);
        for c in &variant.choices {
            assert_eq!(c.graph.params().len(), variant.keep.len());
        }
        let complete = options
            .iter()
            .find(|(p, rows, _)| p.0.len() == initial && rows == &[0])
            .unwrap();
        let full = templates.variant(key, &complete.0);
        assert!(full.keep.is_empty());
        // Saturation must not visit cost rules or write programs, even
        // for a fully closed application with concrete arguments.
        let terms = &full.choices;
        assert!(
            terms
                .iter()
                .all(|t| t.demand.get().is_none() && t.encoded.get().is_none())
        );
        let winner = crate::vm::cost::standalone::minimum(terms).unwrap();
        assert!(
            terms
                .iter()
                .all(|t| t.demand.get().is_some() && t.encoded.get().is_none())
        );
        winner.program();
        assert_eq!(
            terms.iter().filter(|t| t.encoded.get().is_some()).count(),
            1
        );
        assert!(full.choices.iter().all(|c| c.graph.params().is_empty()));
    }
}
