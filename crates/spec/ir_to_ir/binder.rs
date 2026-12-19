//! Binder rules match an entire known scope. An application has one
//! environment, a show has one tuple of declarations. Binding a distinct
//! pattern variable per clip would make matching quadratic in show size.
use crate::ir::{Expr, Module, Sorts};
use egg::{Applier, EGraph, ENodeOrVar, Id, PatternAst, Searcher, Subst, Symbol, Var};
use std::cell::RefCell;

pub(super) fn apply<T>(
    eg: &mut EGraph<Expr, Sorts>,
    root: Id,
    name: &'static str,
    rewrite: impl FnOnce(&mut EGraph<Expr, Sorts>, Id) -> (T, Vec<Id>),
) -> (T, Vec<Id>) {
    let rule = Binder {
        rewrite: RefCell::new(Some(rewrite)),
        result: RefCell::new(None),
    };
    eg.rebuild();
    // Bind the e-class itself. Typed Rust premises inspect its aggregate
    // children, without expanding the declaration tuple into a pattern.
    let mut ast = PatternAst::default();
    ast.add(ENodeOrVar::Var(Var::from_u32(0)));
    let pattern = egg::Pattern::new(ast);
    let matched = pattern
        .search_eclass(eg, eg.find(root))
        .unwrap_or_else(|| unreachable!("missing root"));
    let changed = rule.apply_matches(eg, &[matched], Symbol::from(name));
    eg.rebuild();
    let result = rule
        .result
        .into_inner()
        .unwrap_or_else(|| unreachable!("unmatched binder"));
    (result, changed)
}

/// A scoped RHS can borrow the compiler's memo tables, report a typed
/// error, or return the environment of an open term. Egg owns all unions.
struct Binder<F, T> {
    rewrite: RefCell<Option<F>>,
    result: RefCell<Option<T>>,
}
impl<F, T> Applier<Expr, Sorts> for Binder<F, T>
where
    F: FnOnce(&mut EGraph<Expr, Sorts>, Id) -> (T, Vec<Id>),
{
    fn apply_one(
        &self,
        eg: &mut EGraph<Expr, Sorts>,
        id: Id,
        _: &Subst,
        _: Option<&PatternAst<Expr>>,
        _: Symbol,
    ) -> Vec<Id> {
        let run = self
            .rewrite
            .take()
            .unwrap_or_else(|| unreachable!("one lexical root"));
        let (result, changed) = run(eg, id);
        self.result.replace(Some(result));
        changed
    }
}

impl<'id> Module<'id> {
    pub(crate) fn rewrite<T>(
        &mut self,
        root: Id,
        name: &'static str,
        rhs: impl FnOnce(&mut Self, Id) -> T,
    ) -> T {
        let mut eg = std::mem::take(&mut self.graph);
        let (result, _) = apply(&mut eg, root, name, |eg, root| {
            self.graph = std::mem::take(eg);
            let result = rhs(self, root);
            let changed = self
                .equations
                .drain(..)
                .filter_map(|(a, b)| self.graph.union_trusted(a, b, name).then_some(a))
                .collect();
            *eg = std::mem::take(&mut self.graph);
            (result, changed)
        });
        self.graph = eg;
        result
    }
    pub(crate) fn equate(&mut self, a: Id, b: Id) {
        self.equations.push((a, b));
    }
}
