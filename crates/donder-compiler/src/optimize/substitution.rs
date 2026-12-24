//! Expose the database's simultaneous substitutions to the finite
//! specialization schedule. The pattern ID and live slots come from
//! egglog. Values here are sort keys for deterministic beam ordering.
use super::native::{self, Datum, Term};
use crate::{
    equations::checked,
    lower::{Body, Database},
};
use donder_language::values::Value as Lit;
use egglog::{
    prelude::*,
    sort::{SetContainer, VecContainer},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Scalar {
    Int(i32),
    Float(u32),
}

#[cfg(test)]
impl Scalar {
    pub(crate) fn value(self) -> Lit {
        match self {
            Self::Int(x) => Lit::Int(x),
            Self::Float(b) => Lit::Float(f32::from_bits(b)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Pattern(pub(crate) Vec<(u32, Scalar)>, pub(crate) Term);

impl Pattern {
    pub(crate) fn formals(&self) -> Vec<u32> {
        self.0.iter().map(|&(i, _)| i).collect()
    }
}

pub(crate) const WIDTH: usize = 8;
fn members(eg: &EGraph, p: Term) -> Vec<usize> {
    let mut rows: Vec<_> = eg
        .value_to_container::<SetContainer>(p)
        .unwrap_or_else(|| unreachable!("row set"))
        .data
        .iter()
        .map(|&i| eg.value_to_base::<i64>(i) as usize)
        .collect();
    rows.sort_unstable();
    rows
}

impl Database {
    pub(crate) fn repeats(&mut self, body: Body) -> u128 {
        let r = body.root;
        checked(self.eg.update(|mut db| db.add("Reach", (r, r))));
        native::saturate(&mut self.eg, "reach");
        native::get_set(&self.eg, "static-loops", r)
            .iter()
            .map(|&t| native::read::<i64>(&self.eg, "trips", t) as u128)
            .sum()
    }
    pub(crate) fn specialize(
        &mut self,
        requests: &[(Body, Option<Term>)],
    ) -> Vec<(Body, Option<Vec<usize>>)> {
        let mut result: Vec<_> = requests.iter().map(|&(body, _)| (body, None)).collect();
        let work: Vec<_> = requests
            .iter()
            .enumerate()
            .filter_map(|(i, &(b, p))| p.map(|p| (i, b, p)))
            .collect();
        if work.is_empty() {
            return result;
        }
        checked(self.eg.update(|mut db| {
            let empty = native::vector(&mut db, []);
            for &(_, b, p) in &work {
                db.add("BindPattern", (b.env, p, 0_i64, empty, empty))?;
            }
            Ok(())
        }));
        native::saturate(&mut self.eg, "candidates");
        let passes = self.eg.read(|db| {
            work.iter()
                .map(|&(_, b, p)| {
                    let pass = checked(db.lookup("specialization", (b.env, p)))
                        .unwrap_or_else(|| unreachable!("complete pattern"));
                    (pass, b.root)
                })
                .collect::<Vec<_>>()
        });
        let terms = native::traverse::run(&mut self.eg, "traverse", &passes);
        let roots = native::normalize_all(&mut self.eg, &terms, true);
        checked(self.eg.update(|mut db| {
            for &r in &roots {
                db.add("Reach", (r, r))?;
            }
            Ok(())
        }));
        native::saturate(&mut self.eg, "reach");
        for ((i, b, _), root) in work.into_iter().zip(roots) {
            let keep = members(&self.eg, native::get(&self.eg, "live-slots", root));
            result[i] = (Body { root, ..b }, Some(keep));
        }
        result
    }
    pub(crate) fn patterns<'a>(
        &mut self,
        env: i64,
        rows: impl IntoIterator<Item = impl IntoIterator<Item = &'a Lit>>,
        ticks: &[u128],
        uses: &[usize],
    ) -> Vec<(Pattern, Vec<usize>, bool)> {
        let params = self.params(env);
        let rows: Vec<Vec<_>> = rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .enumerate()
                    .map(|(i, v)| {
                        self.eg
                            .base_to_value(Datum::typed(v.clone(), params[i].ty.clone()))
                    })
                    .collect()
            })
            .collect();
        assert_eq!(rows.len(), uses.len());
        let (batch, new) = checked(self.eg.update(|mut db| {
            let many = uses
                .iter()
                .enumerate()
                .filter(|&(_, count)| *count >= 2)
                .map(|(i, _)| db.base_to_value(i as i64))
                .collect();
            let repeated = db.container_to_value(SetContainer {
                do_rebuild: false,
                data: many,
            });
            let data = rows
                .iter()
                .map(|args| {
                    db.container_to_value(VecContainer {
                        do_rebuild: false,
                        data: args.clone(),
                    })
                })
                .collect();
            let values = db.container_to_value(VecContainer {
                do_rebuild: false,
                data,
            });
            let b = db.add("Family", (env, values, repeated))?;
            if db.lookup("classified", (b,))?.is_some() {
                return Ok((b, false));
            }
            for (i, args) in rows.into_iter().enumerate() {
                for (k, v) in args.into_iter().enumerate() {
                    db.add("ActualSlot", (b, i as i64, k as i64, v))?;
                }
            }
            Ok((b, true))
        }));
        if new {
            for rule in ["eligible", "group-rows", "candidates"] {
                native::saturate(&mut self.eg, rule);
            }
        }
        let mut groups = [Vec::new(), Vec::new(), Vec::new()];
        self.eg.read(|db| {
            checked(db.function_entries("family-rank", |row| {
                let [b, p, users] = *row.inputs else {
                    unreachable!("family")
                };
                if b != batch {
                    return;
                }
                let mut key = Vec::new();
                for &x in &db
                    .value_to_container::<SetContainer>(p)
                    .unwrap_or_else(|| unreachable!("assignment"))
                    .data
                {
                    let i = native::read::<i64>(&self.eg, "formal", x) as u32;
                    let n = match native::read::<Datum>(&self.eg, "actual", x).0.value {
                        Lit::Int(n) => Scalar::Int(n),
                        Lit::Float(f) => Scalar::Float(f.to_bits()),
                        _ => unreachable!("ineligible carrier"),
                    };
                    key.push((i, n));
                }
                key.sort_unstable();
                let rows = members(&self.eg, users);
                let demand = rows.iter().map(|&i| ticks[i]).sum::<u128>();
                let class = db.value_to_base::<i64>(row.output) as usize;
                groups[class].push((
                    std::cmp::Reverse((demand, key.len())),
                    Pattern(key, p),
                    rows,
                ));
            }))
        });
        // Matching and substitution live in egglog. The scheduler controls
        // the width of the search, keeping competing values of one formal
        // together. Any remaining shared slots may be used for full tuples.
        let [mut joint, mut common, mut full] = groups;
        if common.len() > WIDTH {
            common.sort_unstable();
            let mut sets = egglog::util::IndexMap::default();
            for entry in common {
                sets.entry(entry.1.formals())
                    .or_insert_with(Vec::new)
                    .push(entry);
            }
            common = sets.into_values().flatten().take(WIDTH).collect();
        }
        let room = WIDTH - common.len();
        full.retain(|(_, p, _)| !common.iter().any(|(_, q, _)| p == q));
        if full.len() > room {
            full.select_nth_unstable(room);
            full.truncate(room);
        }
        common.extend(full);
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
}
