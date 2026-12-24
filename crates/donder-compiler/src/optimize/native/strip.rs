//! Additional strip implementations of the selected terms. Schedule
//! range proofs to convergence before committing to a guard.
use super::{Term, checked, normalize_all, saturate, traverse};
use egglog::prelude::*;

pub(crate) fn alternatives(eg: &mut EGraph, roots: &[Term]) -> Vec<Vec<Term>> {
    checked(eg.update(|mut db| {
        for &root in roots {
            db.add("StripRoot", (root,))?;
        }
        Ok(())
    }));
    saturate(eg, "reach");
    saturate(eg, "strip");
    saturate(eg, "pack");
    saturate(eg, "guards");
    saturate(eg, "hypotheses");
    loop {
        saturate(eg, "ranges");
        if !checked(eg.step_rules("minimize")).updated {
            break;
        }
    }
    saturate(eg, "cull");
    saturate(eg, "choose-mask");
    saturate(eg, "variants");
    let mut out: Vec<_> = roots.iter().map(|&r| vec![r]).collect();
    for packed in [false, true] {
        let (positions, targets): (Vec<_>, Vec<_>) = eg.read(|db| {
            roots
                .iter()
                .copied()
                .enumerate()
                .filter(|&(_, r)| checked(db.lookup("variant", (r, packed))).is_some())
                .unzip()
        });
        if positions.is_empty() {
            continue;
        }
        let pass = checked(eg.update(|mut db| db.add("Strip", (packed,))));
        let terms = traverse::apply(eg, "strip-pass", pass, &targets);
        for (i, t) in positions.into_iter().zip(normalize_all(eg, &terms, true)) {
            if !out[i].contains(&t) {
                if packed {
                    out[i].push(t)
                } else {
                    out[i].insert(0, t)
                }
            }
        }
    }
    out
}
