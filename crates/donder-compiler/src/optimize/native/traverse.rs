//! Schedule monotone rule groups. A directed step can create syntax,
//! so the next group derives its facts before deciding any new redirection.
use super::{Term, analyze, checked};
use egglog::prelude::*;

pub(crate) fn normalize(eg: &mut EGraph, root: Term, optimize: bool) -> Term {
    normalize_all(eg, &[root], optimize)[0]
}
pub(crate) fn normalize_all(eg: &mut EGraph, roots: &[Term], optimize: bool) -> Vec<Term> {
    let p = checked(eg.update(|mut db| db.add("Normal", (optimize,))));
    apply(eg, "normal", p, roots)
}

pub(crate) fn apply(eg: &mut EGraph, rules: &str, p: Term, roots: &[Term]) -> Vec<Term> {
    run(
        eg,
        rules,
        &roots.iter().map(|&t| (p, t)).collect::<Vec<_>>(),
    )
}

/// Process independent roots and substitutions as one relational query.
/// Each key is an egglog pass and the native term in its source scope.
pub(crate) fn run(eg: &mut EGraph, rules: &str, jobs: &[(Term, Term)]) -> Vec<Term> {
    let results = |eg: &EGraph| {
        eg.read(|db| {
            jobs.iter()
                .map(|&key| checked(db.lookup("mapped", key)))
                .collect::<Option<Vec<_>>>()
        })
    };
    if let Some(answers) = results(eg) {
        return answers;
    }
    checked(eg.update(|mut db| {
        for &key in jobs {
            db.add("Visit", key)?;
        }
        Ok(())
    }));
    loop {
        let before = eg.num_tuples();
        super::saturate(eg, "describe");
        super::saturate(eg, rules);
        if let Some(answers) = results(eg) {
            analyze(eg);
            return answers;
        }
        analyze(eg);
        super::saturate(eg, "proofs");
        checked(eg.step_rules("simplify"));
        checked(eg.step_rules("rank"));
        let step = checked(eg.step_rules("redirect"));
        assert!(
            step.updated || eg.num_tuples() > before,
            "directed rules stalled in {:?}",
            jobs.first()
        );
    }
}
