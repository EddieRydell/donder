//! Optional scalar sharing. In a strict context C in one query,
//! C[e, e, ...] = let x = e in C[x, x, ...], with x fresh.
//! This is the reverse of capture-free let substitution. Even missing
//! channels are bound verbatim. A lazy arm may reuse a value already
//! demanded outside it but cannot export a binding to either its parent
//! or its sibling. Binder bodies and remapped reads form separate scopes.
use super::{Applications, BTreeMap, Binder, Id, Literal, Op, Scalar, Type};
use crate::graph::Statistics;
use std::collections::BTreeSet;

const RULE: &str = "share-strict-scalar";

// Match on the selected child of statically decided branches. This combines
// exact-literal and selected-arm with the sharing equality, without spending
// the optional growth bound on copies of dead resource-selector arms.
#[derive(Default)]
struct Heads(BTreeMap<Id, (Id, Option<Scalar>)>);
impl Heads {
    fn get(&self, app: &Applications<'_>, id: Id) -> Id {
        let id = app.heads[&id];
        self.0.get(&id).map_or(id, |v| v.0)
    }
    fn analyze(&mut self, app: &Applications<'_>, id: Id) -> (Id, Option<Scalar>) {
        let id = app.heads[&id];
        if let Some(&fact) = self.0.get(&id) {
            return fact;
        }
        let t = app.term(id);
        let fact = match t.op {
            Op::Literal(Literal::Scalar(x)) => (id, Some(x)),
            Op::Prim(p) => {
                let values = t
                    .children
                    .iter()
                    .map(|&i| self.analyze(app, i).1)
                    .collect::<Option<Vec<_>>>();
                (id, values.and_then(|args| crate::graph::exact(p, &args)))
            }
            Op::If => {
                if let Some(Scalar::Bool(test)) = self.analyze(app, t.children[0]).1 {
                    self.analyze(app, t.children[if test { 1 } else { 2 }])
                } else {
                    (id, None)
                }
            }
            _ => (id, None),
        };
        self.0.insert(id, fact);
        fact
    }
}

fn transparent(op: &Op) -> bool {
    matches!(
        op,
        Op::Prim(_) | Op::Observe(_) | Op::If | Op::Tuple | Op::Project(_) | Op::Keep
    )
}

#[derive(Default)]
struct Scope {
    // This memo is only for constructing the right-hand side. All reuse
    // in the object language is represented by explicit Var / Let nodes.
    memo: BTreeMap<Id, Id>,
    bindings: Vec<(Binder, Id)>,
    repeated: BTreeSet<Id>,
}

struct Sharing<'a, 'g> {
    app: &'a mut Applications<'g>,
    heads: &'a Heads,
    template: Binder,
    remaining: usize,
    visits: usize,
}

impl Sharing<'_, '_> {
    fn add(&mut self, source: Id, op: Op, children: impl Into<Box<[Id]>>) -> Option<Id> {
        self.remaining = self.remaining.checked_sub(1)?;
        let ty = self.app.origins[&source].1.clone();
        Some(self.app.add(source, op, children, ty))
    }
    fn head(&self, id: Id) -> Id {
        self.heads.get(self.app, id)
    }
    // Separate parents justify looking for a lexical binding. Equal
    // operands of a single primitive already have a dedicated Reuse rule.
    fn duplicates(&mut self, root: Id, available: &BTreeMap<Id, Id>) -> Option<BTreeSet<Id>> {
        let mut parent = BTreeMap::new();
        let mut repeated = BTreeSet::new();
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            self.visits = self.visits.checked_sub(1)?;
            let term = self.app.term(id);
            if !transparent(&term.op) {
                continue;
            }
            for &child in &term.children {
                let child = self.head(child);
                if available.contains_key(&child) {
                    continue;
                }
                match parent.insert(child, id) {
                    None => pending.push(child),
                    Some(other)
                        if other != id && matches!(self.app.origins[&child].1, Type::Scalar(_)) =>
                    {
                        let producer = self.app.term(child);
                        // Literals and leaf loads already cost a single
                        // instruction. A binding would just add overhead.
                        if self.heads.0.get(&child).is_none_or(|f| f.1.is_none())
                            && !producer.children.is_empty()
                            && (transparent(&producer.op) || matches!(producer.op, Op::At))
                        {
                            repeated.insert(child);
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(repeated)
    }
    fn region(&mut self, root: Id, available: &BTreeMap<Id, Id>) -> Option<Id> {
        if let Some(&value) = available.get(&root) {
            return Some(value);
        }
        let repeated = self.duplicates(root, available)?;
        if repeated.is_empty() && available.is_empty() {
            return Some(root);
        }
        let mut scope = Scope {
            memo: available.clone(),
            repeated,
            ..Scope::default()
        };
        let mut result = self.build(root, &mut scope)?;
        for (x, value) in scope.bindings.into_iter().rev() {
            result = self.add(root, Op::Let(x), [value, result])?;
        }
        Some(result)
    }
    fn build(&mut self, id: Id, scope: &mut Scope) -> Option<Id> {
        if let Some(&value) = scope.memo.get(&id) {
            return Some(value);
        }
        self.visits = self.visits.checked_sub(1)?;
        let term = self.app.term(id);
        let mut value = id;
        if transparent(&term.op) {
            let mut term = term.clone();
            let mut changed = false;
            for (i, slot) in term.children.iter_mut().enumerate() {
                let old = self.head(*slot);
                let new = if term.op == Op::If && i > 0 && !scope.repeated.is_empty() {
                    self.region(old, &scope.memo)?
                } else {
                    self.build(old, scope)?
                };
                if new != old {
                    *slot = new;
                    changed = true
                }
            }
            if changed {
                value = self.add(id, term.op, term.children)?;
            }
        }
        if scope.repeated.contains(&id) {
            let (Op::Let(x), _) = Op::Let(self.template).freshen() else {
                unreachable!()
            };
            scope.bindings.push((x, value));
            value = self.add(id, Op::Var(x), [])?;
        }
        scope.memo.insert(id, value);
        Some(value)
    }
}
pub(super) fn apply(
    app: &mut Applications<'_>,
    visited: &BTreeSet<Id>,
    budget: usize,
    stats: &mut Statistics,
) {
    if budget == 0 {
        return;
    }
    let before = app.graph.total_size();
    let mut heads = Heads::default();
    for &id in visited {
        if app.term(id).op == Op::If {
            heads.analyze(app, id);
        }
    }
    // Reserve a third of the optional growth budget for other equalities.
    let mut remaining = budget - budget.div_ceil(3);
    let mut roots = BTreeSet::new();
    for &id in visited {
        let t = app.term(id);
        let x = match t.op {
            Op::Tabulate(_, x)
            | Op::Let(x)
            | Op::CaseOpt(x)
            | Op::Fold(_, _, x)
            | Op::Scan(_, _, x) => x,
            _ => continue,
        };
        let root = heads.get(app, *t.children.last().expect("binder body"));
        if !roots.insert(root) || !crate::graph::concrete(&app.origins[&root].1) {
            continue;
        }
        let mut sharing = Sharing {
            app,
            heads: &heads,
            template: x,
            remaining,
            visits: budget.saturating_mul(8),
        };
        let Some(rhs) = sharing.region(root, &BTreeMap::new()) else {
            stats.limited = true;
            break;
        };
        remaining = sharing.remaining;
        if rhs != root {
            app.equations.push((root, rhs, RULE))
        }
    }
    stats.optional += app.graph.total_size().saturating_sub(before);
}

#[cfg(test)]
mod tests {
    use super::RULE;
    use crate::{Compiler, Rule, Target, support::finish};
    use donder_ir::{Builder, Domain, Literal, Observation, Op, Pixel, Type};
    use donder_runtime::Player;
    use donder_values::{Kind, Number, Primitive as P, Scalar, Tick};

    #[test]
    fn share_only_in_the_selected_arm_of_each_iteration() {
        let mut b = Builder::new(
            (0..17)
                .map(|local| Pixel {
                    fixture: 0,
                    local,
                    strand: 0,
                    along: local,
                    position: [Number::ZERO; 3],
                })
                .collect(),
        )
        .unwrap();
        let [lo, hi] = [0, 3].map(|n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        });
        let seed = b.add(Op::Observe(Observation::Time), []).unwrap();
        let pixel = b.add(Op::Observe(Observation::Fraction), []).unwrap();
        let a = b.binder(Type::Scalar(Kind::Float)).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let prev = b.add(Op::Var(a), []).unwrap();
        let j = b.add(Op::Var(i), []).unwrap();
        let active = b.add(Op::Prim(P::Less), [lo, j]).unwrap();
        let denom = b.add(Op::Prim(P::Float), [j]).unwrap();
        let quotient = b.add(Op::Prim(P::Div), [pixel, denom]).unwrap();
        let q = b.add(Op::Prim(P::Sin), [quotient]).unwrap();
        let x = b.add(Op::Prim(P::Mul), [q, prev]).unwrap();
        let y = b.add(Op::Prim(P::Sub), [q, seed]).unwrap();
        let sum = b.add(Op::Prim(P::Add), [x, y]).unwrap();
        let step = b.add(Op::If, [active, sum, prev]).unwrap();
        let fold = b
            .add(Op::Fold(Domain::Range, a, i), [lo, hi, seed, step])
            .unwrap();
        let color = b.add(Op::Prim(P::Rgb), [fold, seed, pixel]).unwrap();
        let program = finish(b, color);
        let mut compiler = Compiler::default();
        let mut work = None;
        for optional in [false, true] {
            let image = compiler
                .run(&program, Target::DESKTOP, &Rule::DIRECT, optional)
                .unwrap();
            let e = compiler.evidence();
            assert_eq!(e.equalities.iter().any(|&(_, rule)| rule == RULE), optional);
            assert_eq!(
                e.steps.iter().any(|s| s.rule == Rule::Bind.name()),
                optional
            );
            // At j = 0 the quotient is undefined. Its producer must stay
            // after the branch and before the untouched accumulator arm.
            let branch = e
                .steps
                .iter()
                .position(|s| matches!(s.instruction, Some(donder_machine::Instruction::Branch)))
                .unwrap();
            let otherwise = e
                .steps
                .iter()
                .position(|s| matches!(s.instruction, Some(donder_machine::Instruction::Otherwise)))
                .unwrap();
            let divisions = e
                .steps
                .iter()
                .enumerate()
                .filter(|(_, s)| s.source == quotient && s.rule == Rule::Primitive.name())
                .map(|(n, _)| n)
                .collect::<Vec<_>>();
            assert_eq!(divisions.len(), if optional { 1 } else { 2 });
            assert!(divisions.into_iter().all(|n| branch < n && n < otherwise));
            if let Some(direct) = work {
                assert!(e.work < direct)
            }
            work = Some(e.work);
            let mut player = Player::new(image).unwrap();
            for t in [Tick(0), Tick(500_001)] {
                for (p, c) in player.render(t).output.iter().enumerate() {
                    assert_eq!(c, donder_reference::observe(&program, &[], t, p).unwrap());
                }
            }
        }
    }
}
