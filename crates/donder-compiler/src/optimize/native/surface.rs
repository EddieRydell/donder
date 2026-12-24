//! Checked expression identifiers are local to the frontend. Keep just
//! the mapping to freshly inserted egglog values for the duration of import.
use super::{Datum, Name, Term, checked, code, signature, vector};
use donder_language::{
    SignalPixel,
    surface::{
        CheckedDefinition,
        expressions::{Node, Op},
    },
};
use egglog::prelude::*;

pub(crate) fn lower(eg: &mut EGraph, env: i64, def: &CheckedDefinition) -> Term {
    let body = def.body();
    let g = body.graph;
    checked(eg.update(|mut db| {
        signature(&mut db, env, g.params())?;
        let empty = db.add("Absent", egglog::RawValues(vec![]))?;
        let mut values = Vec::with_capacity(g.nodes().len());
        let mut indices = Vec::new();
        for n in g.nodes() {
            let get = |x: Node| values[x.index()];
            let t = match *g.op(n) {
                Op::Call { body, .. } => get(body),
                Op::Constant(ref c) => db.add("Const", (db.base_to_value(Datum(c.clone())),))?,
                Op::Param(i) => db.add("Param", (env, i64::from(i)))?,
                Op::ParamIntegral(i) => db.add("Integral", (env, i64::from(i)))?,
                Op::Context(k) => db.add("Context", (code(k),))?,
                Op::Unary(k, a) => db.add("Unary", (code(k), get(a)))?,
                Op::Binary(k, a, b) => db.add("Binary", (code(k), get(a), get(b)))?,
                Op::Ternary(k, a, b, c) => db.add("Ternary", (code(k), get(a), get(b), get(c)))?,
                Op::Quaternary(k, a, b, c, d) => {
                    db.add("Quaternary", (code(k), get(a), get(b), get(c), get(d)))?
                }
                Op::Select(c, a, b) => db.add("Choose", (get(c), get(a), get(b)))?,
                Op::Switch { index, ref arms } => {
                    let xs = vector(&mut db, arms.iter().copied().map(get));
                    db.add("Switch", (get(index), xs))?
                }
                Op::Items(ref items) => {
                    let xs = vector(&mut db, items.iter().copied().map(get));
                    db.add("Items", (xs,))?
                }
                Op::LoopIndex(id) => {
                    let r = g.loop_(id);
                    let j = db.add(
                        "Index",
                        (
                            env,
                            id.index() as i64,
                            get(r.start),
                            get(r.end),
                            false,
                            i64::from(u32::MAX),
                        ),
                    )?;
                    debug_assert_eq!(indices.len(), id.index());
                    indices.push(j);
                    j
                }
                Op::Reduce(id) => {
                    let r = g.loop_(id);
                    db.add(
                        "Fold",
                        (
                            code(r.reducer),
                            indices[id.index()],
                            get(r.body),
                            r.filter.map_or(empty, get),
                            r.default.map_or(empty, get),
                        ),
                    )?
                }
                Op::Read { input, pixel } => {
                    let (mode, i) = match pixel {
                        SignalPixel::Current => (Name::Current, empty),
                        SignalPixel::Local(i) => (Name::Local, get(i)),
                        SignalPixel::Shifted(i, edges) => (edges.into(), get(i)),
                    };
                    db.add("Read", (env, i64::from(input), code(mode), i))?
                }
                Op::Neighbor => db.add("Neighbor", (env,))?,
                Op::Scan {
                    input,
                    direction,
                    decay,
                    contribution,
                } => db.add(
                    "Scan",
                    (
                        env,
                        i64::from(input),
                        code(direction),
                        get(decay),
                        get(contribution),
                    ),
                )?,
            };
            values.push(t);
        }
        Ok(values[body.root.index()])
    }))
}
