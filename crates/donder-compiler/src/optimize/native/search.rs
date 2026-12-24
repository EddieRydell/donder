//! Control the bounded equality schedule. Both sides of every proposal
//! are native terms. The host orders admissions and accounts fuel per
//! body, without importing expressions or applying rewrite decisions.
use super::{Term, checked, normalize_all, reachable, saturate, traverse, ty};
use egglog::prelude::*;
use std::collections::HashSet;

const ROUNDS: usize = 20;
const LIMIT: usize = 64;

struct Search {
    id: i64,
    root: Term,
    published: HashSet<Term>,
    remaining: usize,
    room: usize,
    pairs: Vec<(i64, Term, Term)>,
}

impl Search {
    fn new(eg: &EGraph, id: i64, root: Term) -> Self {
        Self {
            id,
            root,
            published: reachable(eg, root).into_iter().collect(),
            remaining: LIMIT,
            room: 8 * LIMIT,
            pairs: Vec::new(),
        }
    }
    fn open(&self) -> bool {
        self.remaining > 0 && self.room > 0
    }
}

pub(crate) fn solve(eg: &mut EGraph, roots: &[Term]) -> Vec<Term> {
    if roots.is_empty() {
        return Vec::new();
    }
    let start = eg.get_size("Search") as i64;
    let mut searches: Vec<_> = roots
        .iter()
        .enumerate()
        .map(|(i, &root)| Search::new(eg, start + i as i64, root))
        .collect();
    checked(eg.update(|mut db| {
        for s in &searches {
            db.add("Search", (s.id, s.root))?;
            db.add("Active", (s.id,))?;
            let mut terms: Vec<_> = s.published.iter().copied().collect();
            terms.sort_unstable();
            for t in terms {
                db.add("Publish", (s.id, t))?;
            }
        }
        Ok(())
    }));
    saturate(eg, "publish");
    distribute(eg, &mut searches);
    for _ in 0..ROUNDS {
        checked(eg.step_rules("analyze"));
        checked(eg.step_rules("shapes"));
        let changed = checked(eg.step_rules("explore")).updated;
        // Power decomposition and evaluation at a strict threshold must
        // finish before this round is charged to the search.
        derive(eg);
        checked(eg.step_rules("validate"));
        eg.read(|db| {
            checked(db.constructor_enodes("Candidate", |row| {
                let [class, rhs, pref] = *row.children else {
                    unreachable!("equation columns")
                };
                let id = db.value_to_base::<i64>(
                    checked(db.lookup("component", (class,)))
                        .unwrap_or_else(|| unreachable!("unowned class")),
                );
                if id < start {
                    return;
                }
                let s = &mut searches[(id - start) as usize];
                if !s.open() || checked(db.lookup("member", (id, rhs))) == Some(class) {
                    return;
                }
                let lhs = checked(db.lookup("Ref", (class,)))
                    .unwrap_or_else(|| unreachable!("missing class representative"));
                s.pairs.push((db.value_to_base(pref), lhs, rhs));
            }));
        });
        let admitted = admit(eg, &mut searches, false);
        if !changed && !admitted {
            break;
        }
    }
    checked(eg.step_rules("competition"));
    let mut winners = roots.to_vec();
    let passes = checked(eg.update(|mut db| {
        let mut passes = Vec::new();
        for (i, s) in searches.iter().enumerate() {
            db.remove("Active", (s.id,))?;
            if db.lookup("competing", (s.id,))?.is_some() {
                let p = db.add("Extract", (s.id,))?;
                db.add("Visit", (p, s.root))?;
                passes.push((i, p));
            }
        }
        Ok(passes)
    }));
    if passes.is_empty() {
        return winners;
    }
    saturate(eg, "pricing");
    checked(eg.step_rules("winners"));
    saturate(eg, "affected");
    saturate(eg, "extract");
    eg.read(|db| {
        for (i, p) in passes {
            winners[i] = checked(db.lookup("mapped", (p, roots[i])))
                .unwrap_or_else(|| unreachable!("unpriced or cyclic witness"));
        }
    });
    // A new combination of winners can expose a directed simplification.
    normalize_all(eg, &winners, true)
}

fn distribute(eg: &mut EGraph, searches: &mut [Search]) {
    saturate(eg, "links");
    saturate(eg, "uses");
    saturate(eg, "distribute");
    let start = searches[0].id;
    let mut results = Vec::new();
    eg.read(|db| {
        checked(db.constructor_enodes("Distributed", |row| {
            if db.value_to_base::<i64>(row.children[0]) >= start {
                results.push(row.children[2]);
            }
        }))
    });
    if results.is_empty() {
        return;
    }
    normalize_all(eg, &results, true);
    checked(eg.step_rules("distributed"));
    eg.read(|db| {
        checked(db.constructor_enodes("Affine", |row| {
            let [s, x, y, d] = *row.children else {
                unreachable!("affine columns")
            };
            let id = db.value_to_base::<i64>(s);
            if id >= start {
                searches[(id - start) as usize]
                    .pairs
                    .push((-db.value_to_base::<i64>(d), x, y));
            }
        }))
    });
    admit(eg, searches, true);
}

fn derive(eg: &mut EGraph) {
    loop {
        saturate(eg, "derive");
        let pass = checked(eg.update(|mut db| db.add("Normal", (true,))));
        let mut todo = Vec::new();
        eg.read(|db| {
            checked(db.constructor_enodes("AtStep", |row| {
                let t = row.children[5];
                if checked(db.lookup("mapped", (pass, t))).is_none() {
                    todo.push(t);
                }
            }))
        });
        if todo.is_empty() {
            break;
        }
        traverse::apply(eg, "normal", pass, &todo);
    }
    super::analyze(eg);
}

fn admit(eg: &mut EGraph, searches: &mut [Search], initial: bool) -> bool {
    let pending = searches
        .iter()
        .flat_map(|s| s.pairs.iter().map(|&(_, _, t)| t))
        .collect::<Vec<_>>();
    if pending.is_empty() {
        return false;
    }
    let mut normalized = normalize_all(eg, &pending, true).into_iter();
    let mut publish = Vec::new();
    let mut equalities = Vec::new();
    for s in &mut *searches {
        for (_, _, b) in &mut s.pairs {
            *b = normalized
                .next()
                .unwrap_or_else(|| unreachable!("missing candidate"));
        }
        s.pairs.sort_unstable();
        s.pairs.dedup();
        let mut pending = HashSet::new();
        for (_, a, b) in s.pairs.drain(..) {
            if s.remaining == 0 || (!initial && s.room == 0) {
                break;
            }
            if a == b {
                continue;
            }
            let class = eg
                .read(|db| checked(db.lookup("member", (s.id, a))))
                .unwrap_or_else(|| unreachable!("unpublished source"));
            if eg.read(|db| checked(db.lookup("member", (s.id, b)))) == Some(class)
                || !pending.insert((class, b))
            {
                continue;
            }
            assert_eq!(ty(eg, a), ty(eg, b), "ill-typed equality");
            if !s.published.contains(&b) {
                for n in reachable(eg, b) {
                    if s.published.insert(n) {
                        publish.push((s.id, n));
                        s.room = s.room.saturating_sub(1);
                    }
                }
            }
            equalities.push((s.id, a, b));
            s.remaining -= 1;
        }
    }
    if equalities.is_empty() {
        return false;
    }
    checked(eg.update(|mut db| {
        for row in publish {
            db.add("Publish", row)?;
        }
        Ok(())
    }));
    saturate(eg, "publish");
    let changed = checked(eg.update(|mut db| {
        let mut changed = false;
        for (id, a, b) in equalities {
            let x = db
                .lookup("member", (id, a))?
                .unwrap_or_else(|| unreachable!("missing source class"));
            let y = db
                .lookup("member", (id, b))?
                .unwrap_or_else(|| unreachable!("missing candidate class"));
            if x != y {
                db.add("Admit", (id, a, b))?;
                changed = true;
            } else {
                let i = (id - searches[0].id) as usize;
                searches[i].remaining += 1;
            }
        }
        Ok(changed)
    }));
    saturate(eg, "publish");
    changed
}
