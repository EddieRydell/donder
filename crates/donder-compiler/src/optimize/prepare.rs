//! Argument packing at the boundary between fixed evaluation and playback.
//! The database supplies the surviving expressions, values and proofs.
use super::native::{self, Band, Datum, Term};
use crate::compose::application::Bound;
use crate::equations::checked;
use crate::lower::{Body, Database};
use donder_language::{
    ir::{Domain, Param},
    values::Value as Lit,
};
use egglog::{
    prelude::*,
    sort::{SetContainer, VecContainer},
};

impl Database {
    pub(super) fn frames(&mut self, calls: &[Bound]) -> Vec<Term> {
        let rows = calls
            .iter()
            .map(|call| {
                let params = self.params(call.body.env);
                assert_eq!(call.values.len(), params.len());
                params
                    .iter()
                    .zip(&call.values)
                    .map(|(p, v)| self.eg.base_to_value(Datum::typed(v.clone(), p.ty.clone())))
                    .collect()
            })
            .collect::<Vec<_>>();
        checked(self.eg.update(|mut db| {
            rows.into_iter()
                .map(|data| {
                    let xs = db.container_to_value(VecContainer {
                        do_rebuild: false,
                        data,
                    });
                    db.add("Actual", (xs,))
                })
                .collect()
        }))
    }

    fn request(&mut self, table: &str, calls: &[Bound], frames: &[Term]) {
        checked(self.eg.update(|mut db| {
            for (call, &f) in calls.iter().zip(frames) {
                db.add(table, (f, call.body.root))?;
            }
            Ok(())
        }));
        native::saturate(&mut self.eg, "reach");
        native::saturate(&mut self.eg, "evaluate");
    }

    pub(crate) fn observe(&mut self, call: &Bound) -> Term {
        let calls = std::slice::from_ref(call);
        let frames = self.frames(calls);
        self.request("Instance", calls, &frames);
        frames[0]
    }
    pub(crate) fn known(&self, frame: Term, t: Term) -> Option<Lit> {
        let x = checked(self.eg.read(|db| db.lookup("known", (frame, t))))?;
        Some(self.eg.value_to_base::<Datum>(x).0.value)
    }

    // Only selectors and iteration bounds are demanded before a
    // concrete body is known. Settle all simultaneous decisions together.
    pub(crate) fn prepare(&mut self, calls: &mut [Bound]) {
        let frames = self.frames(calls);
        loop {
            self.request("Prepare", calls, &frames);
            native::saturate(&mut self.eg, "controls");
            native::saturate(&mut self.eg, "freeze");
            let (indices, jobs): (Vec<_>, Vec<_>) = self.eg.read(|db| {
                calls
                    .iter()
                    .zip(&frames)
                    .enumerate()
                    .filter_map(|(i, (call, &f))| {
                        let r = call.body.root;
                        checked(db.lookup("fixed-controls", (f, r))).map(|p| (i, (p, r)))
                    })
                    .unzip()
            });
            if jobs.is_empty() {
                break;
            }
            let roots = native::traverse::run(&mut self.eg, "fix-controls", &jobs);
            let mut changed = false;
            for (i, root) in
                indices
                    .into_iter()
                    .zip(native::normalize_all(&mut self.eg, &roots, true))
            {
                changed |= calls[i].body.root != root;
                calls[i].body.root = root;
            }
            if !changed {
                break;
            }
        }
        let mut indices = Vec::new();
        let mut jobs = Vec::new();
        checked(self.eg.update(|mut db| {
            for (i, (call, &f)) in calls.iter().zip(&frames).enumerate() {
                let Body { root, env, .. } = call.body;
                if db.lookup("has-fold", (root,))?.is_none() {
                    continue;
                }
                let p = db.add("Adjust", (f, env))?;
                db.add("AdjustRoot", (p, root))?;
                indices.push(i);
                jobs.push((p, root));
            }
            Ok(())
        }));
        if !jobs.is_empty() {
            for group in ["assumptions", "evaluate", "ranges", "limits"] {
                native::saturate(&mut self.eg, group);
            }
            let (indices, jobs): (Vec<_>, Vec<_>) = self.eg.read(|db| {
                indices
                    .into_iter()
                    .zip(jobs)
                    .filter(|&(_, key)| checked(db.lookup("adjust-root", key)).is_some())
                    .unzip()
            });
            let roots = native::traverse::run(&mut self.eg, "adjust", &jobs);
            for (i, root) in
                indices
                    .into_iter()
                    .zip(native::normalize_all(&mut self.eg, &roots, true))
            {
                calls[i].body.root = root;
            }
        }
    }

    pub(crate) fn project(&mut self, call: &Bound) -> Bound {
        self.project_all(std::slice::from_ref(call))
            .pop()
            .unwrap_or_else(|| unreachable!("one projection"))
    }

    pub(crate) fn project_all(&mut self, calls: &[Bound]) -> Vec<Bound> {
        let frames = self.frames(calls);
        self.request("Instance", calls, &frames);
        native::saturate(&mut self.eg, "available");
        native::saturate(&mut self.eg, "capture");
        let mut projected = Vec::with_capacity(calls.len());
        let mut jobs = Vec::with_capacity(calls.len());
        for (call, frame) in calls.iter().zip(frames) {
            let (p, dest) = self.pack(call, frame);
            jobs.push((p, call.body.root));
            projected.push(dest);
        }
        let roots = native::traverse::run(&mut self.eg, "project", &jobs);
        let roots = native::normalize_all(&mut self.eg, &roots, true);
        checked(self.eg.update(|mut db| {
            for (call, root) in projected.iter_mut().zip(roots) {
                call.body.root = root;
                db.add("Reach", (root, root))?;
            }
            Ok(())
        }));
        for group in ["reach", "neighborhoods", "taps"] {
            native::saturate(&mut self.eg, group);
        }
        let (indices, roots): (Vec<_>, Vec<_>) = self.eg.read(|db| {
            projected
                .iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    checked(db.lookup("stencil-root", (c.body.root,))).map(|_| (i, c.body.root))
                })
                .unzip()
        });
        if !roots.is_empty() {
            let pass = checked(
                self.eg
                    .update(|mut db| db.add("Stencils", egglog::RawValues(vec![]))),
            );
            for (i, root) in indices.into_iter().zip(native::traverse::apply(
                &mut self.eg,
                "stencils",
                pass,
                &roots,
            )) {
                projected[i].body.root = root;
            }
        }
        projected
    }

    fn pack(&mut self, call: &Bound, frame: Term) -> (Term, Bound) {
        let Body { root, env, inputs } = call.body;
        let mut captures = Vec::new();
        self.eg.read(|db| {
            for inv in [false, true] {
                if let Some(set) = checked(db.lookup("captures", (frame, root, inv))) {
                    let terms = db
                        .value_to_container::<SetContainer>(set)
                        .unwrap_or_else(|| unreachable!("argument set"));
                    for &t in &terms.data {
                        let fact = |name| {
                            checked(db.lookup(name, (frame, t, inv)))
                                .unwrap_or_else(|| unreachable!("prepared argument"))
                        };
                        captures.push((inv, t, fact("prepared"), fact("extent")));
                    }
                }
            }
        });
        let mut values = Vec::new();
        let mut slots = Vec::new();
        let mut dynamic = Vec::new();
        let mut originals = Vec::new();
        let mut inverses = Vec::new();
        for (i, (param, v)) in self.params(env).iter().zip(&call.values).enumerate() {
            if matches!(param.domain, Domain::TIME | Domain::INPUT) {
                dynamic.push(i as i64);
                values.push(v.clone());
                slots.push(param.clone());
            }
        }
        for (inverse, t, v, b) in captures {
            let d = self.eg.value_to_base::<Datum>(v);
            let k = self.eg.value_to_base::<Band>(b).whole();
            let ty = d.0.ty;
            let value = ty
                .bind_value(d.0.value)
                .unwrap_or_else(|| unreachable!("invalid prepared argument"));
            let range = k.is_finite().then_some((k.min, k.max));
            if inverse {
                inverses.push(t);
            } else {
                originals.push(t);
            }
            values.push(value);
            slots.push(Param {
                ty,
                domain: Domain::PARAM,
                range,
            });
        }
        let e = self.convention(slots);
        let p = checked(self.eg.update(|mut db| {
            let mut keys = dynamic
                .into_iter()
                .map(|i| db.add("Param", (env, i)))
                .collect::<Result<Vec<_>, _>>()?;
            keys.extend(originals);
            let xs = native::vector(&mut db, keys);
            let ys = native::vector(&mut db, inverses);
            db.add("Project", (e, xs, ys))
        }));
        (
            p,
            Bound {
                body: Body {
                    root,
                    env: e,
                    inputs,
                },
                values,
            },
        )
    }
}
