//! A class may have several representations, even cyclic ones. A binder
//! affects a demand key only if *some* implementation can read it free.
//! Propagate reads backwards through implementation operands until their
//! binding edge. This is a may analysis, never a proof of availability.
use super::{Binder, Id, Key, Op, Rule, Saturated, alternatives};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Free(BTreeMap<Id, BTreeSet<Binder>>, BTreeSet<Id>);

type Users = BTreeMap<Id, Vec<(Id, Option<Binder>, Option<Binder>)>>;
impl Free {
    pub(super) fn infer(sat: &Saturated) -> Self {
        let mut users = Users::new();
        let mut seen = BTreeSet::new();
        let mut needed = vec![sat.root];
        let mut reads = Vec::new();
        let mut captures = Vec::new();
        while let Some(class) = needed.pop() {
            if !seen.insert(class) {
                continue;
            }
            for w in alternatives(sat, class) {
                if let Op::Var(x) = w.erasure.op {
                    reads.push((class, x))
                }
                if let Some((x, _)) = w.previous {
                    reads.push((class, x))
                }
                // Materializations escape the invocation and integration
                // needs per-clock state. All inline uses remain parameterized
                // by the invocation passed to place(), even for clock reads.
                if matches!(
                    w.rule,
                    Rule::Stage | Rule::Table | Rule::Prefix | Rule::ArrayRead
                ) || matches!(w.erasure.op, Op::Observe(donder_ir::Observation::Integral))
                {
                    captures.push(class);
                }
                let args = w.inputs();
                for (i, &child) in args.iter().enumerate() {
                    needed.push(child);
                    // A procedure or materialization starts with its own
                    // environment. It cannot inherit a caller's binders.
                    if w.rule == Rule::Procedure
                        || i == 0 && matches!(w.rule, Rule::Prefix | Rule::ArrayRead)
                    {
                        continue;
                    }
                    let (first, second) = match w.erasure.op {
                        Op::Let(x) | Op::CaseOpt(x) | Op::Tabulate(_, x) if i + 1 == args.len() => {
                            (Some(x), None)
                        }
                        Op::Fold(_, a, x) | Op::Scan(_, a, x) if i + 1 == args.len() => {
                            (Some(a), Some(x))
                        }
                        _ => (None, None),
                    };
                    users.entry(child).or_default().push((class, first, second));
                }
            }
        }
        let mut free = Self::default();
        while let Some((class, x)) = reads.pop() {
            if free.0.entry(class).or_default().insert(x) {
                for &(user, a, b) in users.get(&class).into_iter().flatten() {
                    if a != Some(x) && b != Some(x) {
                        reads.push((user, x))
                    }
                }
            }
        }
        while let Some(class) = captures.pop() {
            if free.1.insert(class) {
                captures.extend(users.get(&class).into_iter().flatten().map(|u| u.0));
            }
        }
        free
    }
    pub(super) fn restrict(&self, mut key: Key) -> Key {
        // Reuse the search result, never a rendered value. A closure
        // over a stage must still be keyed by the exact source identity.
        if let Some(site) = &mut key.clip
            && !self.1.contains(&key.class)
        {
            site.origin = None;
        }
        if !key.bound.is_empty() {
            if let Some(vars) = self.0.get(&key.class) {
                key.bound.retain(|x| vars.contains(x));
            } else {
                key.bound.clear()
            }
        }
        key
    }
}
