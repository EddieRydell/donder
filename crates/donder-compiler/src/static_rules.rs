//! Essential static equalities. Delay unions until the end of the group so
//! substitutions traverse the original acyclic enodes, never an arbitrary
//! representative of a cyclic equivalence class.
mod share;
#[cfg(test)]
mod tests;
use crate::graph::{Graph, Node};
use donder_ir::{Binder, Domain, ExprId, Literal, Op, Term, Type};
use donder_values::{Kind, Primitive, Scalar};
use egg::Id;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
enum Binding {
    Argument(Id),
    Rename(Binder),
    // Substitute in the caller query, retain a lexical slot on remap.
    Caller(Id, Binder),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Placement {
    Substitute,
    Lexical,
    Both,
}

fn delayed(op: &Op) -> bool {
    matches!(
        op,
        Op::Clip(..) | Op::Tabulate(..) | Op::Lambda(_) | Op::Scan(..) | Op::Layer | Op::Mix
    )
}

struct Applications<'a> {
    pixels: i32,
    graph: &'a mut Graph,
    origins: &'a mut BTreeMap<Id, (ExprId, Type)>,
    free: BTreeMap<Id, Vec<Binder>>,
    heads: BTreeMap<Id, Id>,
    reductions: BTreeMap<Id, bool>,
    equations: Vec<(Id, Id, &'static str)>,
}

impl Applications<'_> {
    fn term(&self, id: Id) -> &Term<Id> {
        let Node::Semantic(t) = &self.graph[id].nodes[0] else {
            unreachable!("semantic group")
        };
        t
    }

    // Before unions there is one acyclic term at each id. Share subtrees
    // untouched by substitution, especially a closed signal passed through
    // several operators. Re-entering its binders would freshen an entire show.
    fn free(&mut self, id: Id) -> &[Binder] {
        if !self.free.contains_key(&id) {
            let term = self.term(id);
            let mut vars = Vec::new();
            if let Op::Var(x) = term.op {
                vars.push(x);
            }
            let binders = match term.op {
                Op::Lambda(x) | Op::Let(x) | Op::CaseOpt(x) | Op::Tabulate(_, x) => [Some(x), None],
                Op::Fold(_, x, y) | Op::Scan(_, x, y) => [Some(x), Some(y)],
                _ => [None, None],
            };
            let children = term.children.clone();
            if let Some((last, prefix)) = children.split_last() {
                vars.extend(
                    self.free(*last)
                        .iter()
                        .copied()
                        .filter(|x| !binders.contains(&Some(*x))),
                );
                for child in prefix {
                    vars.extend_from_slice(self.free(*child))
                }
            }
            vars.sort_unstable();
            vars.dedup();
            self.free.insert(id, vars);
        }
        &self.free[&id]
    }

    fn substitute(
        &mut self,
        id: Id,
        env: &BTreeMap<Binder, Binding>,
        memo: &mut BTreeMap<Id, Id>,
    ) -> Id {
        self.substitute_reads(id, env, memo, &BTreeMap::new(), false)
    }

    // These read occurrences have a proved value even under nested lexical
    // binders. All other cached substitutions belong to the current scope.
    fn substitute_reads(
        &mut self,
        id: Id,
        env: &BTreeMap<Binder, Binding>,
        memo: &mut BTreeMap<Id, Id>,
        reads: &BTreeMap<Id, Id>,
        indexed_scan: bool,
    ) -> Id {
        if let Some(&cached) = reads.get(&id).or_else(|| memo.get(&id)) {
            return cached;
        }
        if reads.is_empty() && !self.free(id).iter().any(|x| env.contains_key(x)) {
            return id;
        }
        let mut term = self.term(id).clone();
        if let Op::Var(x) = term.op {
            match env.get(&x) {
                Some(Binding::Argument(argument) | Binding::Caller(argument, _)) => {
                    return *argument;
                }
                Some(Binding::Rename(fresh)) => term.op = Op::Var(*fresh),
                None => return id,
            }
        }
        // At(scan(...), j) evaluates its scan at the caller query.
        // Every other delayed producer must use the captured value.
        // A shared subterm can occur on both sides of the boundary.
        let split = || env.values().any(|b| matches!(b, Binding::Caller(..)));
        if !indexed_scan && delayed(&term.op) && split() {
            let mut inner = env.clone();
            for binding in inner.values_mut() {
                if let Binding::Caller(_, local) = *binding {
                    *binding = Binding::Rename(local);
                }
            }
            let result = self.substitute(id, &inner, &mut BTreeMap::new());
            memo.insert(id, result);
            return result;
        }
        let (op, renamed) = term.op.freshen();
        if let Some((last, prefix)) = term.children.split_last_mut() {
            for (index, child) in prefix.iter_mut().enumerate() {
                *child = if index == 0
                    && op == Op::At
                    && split()
                    && matches!(self.term(*child).op, Op::Scan(..))
                {
                    self.substitute_reads(*child, env, &mut BTreeMap::new(), reads, true)
                } else {
                    self.substitute_reads(*child, env, memo, reads, false)
                };
            }
            if renamed.is_empty() {
                *last = self.substitute_reads(*last, env, memo, reads, false);
            } else {
                let mut inner = env.clone();
                for (old, new) in renamed {
                    inner.insert(old, Binding::Rename(new));
                }
                *last = self.substitute_reads(*last, &inner, &mut BTreeMap::new(), reads, false);
            }
        }
        // Product beta: projections of the supplied argument pack reduce
        // in the same witnessed substitution. Strict fields that cross a
        // query boundary are variables bound in the caller (see application).
        if let Op::Project(i) = op
            && self.term(term.children[0]).op == Op::Tuple
        {
            let item = self.term(term.children[0]).children[i];
            memo.insert(id, item);
            return item;
        }
        term.op = op;
        let result = self.graph.add(Node::Semantic(term));
        let source = self.origins[&id].clone();
        self.origins.entry(result).or_insert(source);
        memo.insert(id, result);
        result
    }

    fn bind(&mut self, body: Id, x: Binder, arg: Id) -> Id {
        self.substitute(
            body,
            &BTreeMap::from([(x, Binding::Argument(arg))]),
            &mut BTreeMap::new(),
        )
    }

    fn add(&mut self, source: Id, op: Op, args: impl Into<Box<[Id]>>, ty: Type) -> Id {
        let node = self.graph.add(Node::Semantic(Term {
            op,
            children: args.into(),
        }));
        let origin = self.origins[&source].0;
        let existing = self
            .origins
            .entry(node)
            .or_insert_with(|| (origin, ty.clone()));
        assert_eq!(existing.1, ty, "derived term must preserve its sort");
        node
    }

    fn prim(&mut self, source: Id, p: Primitive, args: impl Into<Box<[Id]>>) -> Id {
        let args = args.into();
        let kinds: Vec<_> = args
            .iter()
            .map(|id| match self.origins[id].1 {
                Type::Scalar(k) => k,
                _ => unreachable!("primitive arguments"),
            })
            .collect();
        let result = p.result(&kinds).expect("well-typed equation");
        self.add(source, Op::Prim(p), args, Type::Scalar(result))
    }

    // A free observation is implicitly bound by its query. Substitution
    // must not move a strict argument under a delayed field or clip.
    fn strict(&self, value: Id) -> bool {
        crate::graph::concrete(&self.origins[&value].1)
            || matches!(self.term(value).op, Op::Fold(..))
                && matches!(&self.origins[&value].1,Type::Field(Domain::Layout,t) if matches!(**t,Type::Scalar(_)))
    }
    fn contains_reduction(&mut self, id: Id) -> bool {
        if let Some(&known) = self.reductions.get(&id) {
            return known;
        }
        let t = self.term(id);
        // A fold behind a field read belongs to the producer. Binding
        // the consumer here would also hide its prefix/scan opportunities.
        let found = match t.op {
            Op::Fold(..) => true,
            Op::At | Op::Tabulate(..) | Op::Scan(..) | Op::Clip(..) | Op::Layer | Op::Mix => false,
            _ => t
                .children
                .clone()
                .iter()
                .any(|&i| self.contains_reduction(i)),
        };
        self.reductions.insert(id, found);
        found
    }
    fn placement(&mut self, x: Binder, body: Id, value: Id) -> Placement {
        if !self.strict(value)
            || matches!(self.term(value).op, Op::Var(_) | Op::Literal(_))
            || !self.free(body).contains(&x)
        {
            return Placement::Substitute;
        }
        // Strict beta can retain a lexical let instead of substituting its
        // right-hand side. A previous reduction is a single value even
        // when a later reduction uses it in both the guard and the step.
        // Preserve that representation across tuple projection and calls.
        let concrete = matches!(self.origins[&value].1, Type::Scalar(_) | Type::Product(_));
        let mut share = concrete && self.contains_reduction(value);
        let mut indexed = false;
        let mut capture = false;
        // A shared node may occur both here and beneath a delayed
        // producer. Only an occurrence of this formal can capture it.
        let mut pending = vec![(body, false)];
        let mut seen = std::collections::BTreeSet::new();
        while let Some((i, in_scan)) = pending.pop() {
            if !seen.insert((i, in_scan)) || !self.free(i).contains(&x) {
                continue;
            }
            let t = self.term(i);
            // An immediately indexed scan uses the caller query in
            // every step. Nested signal producers may still remap it.
            if t.op == Op::At && matches!(self.term(t.children[0]).op, Op::Scan(..)) {
                let field = t.children[0];
                pending.extend(self.term(field).children.iter().map(|&n| (n, true)));
                pending.extend(t.children[1..].iter().map(|&n| (n, in_scan)));
            } else if delayed(&t.op) {
                capture = true;
            } else {
                // A staged prefix has its own lexical scope. A caller
                // let for sharing would leave a free variable in it.
                indexed |= in_scan && t.op == Op::Var(x);
                // App(?x.body, value) = let x = value in body. Keep
                // caller values outside repeated steps, so nested folds
                // don't duplicate a whole argument at every use. A field
                // or function still needs static elimination.
                share |= concrete && matches!(t.op, Op::Fold(..));
                pending.extend(t.children.iter().map(|&n| (n, in_scan)));
            }
        }
        match (indexed, capture) {
            (true, true) => Placement::Both,
            (false, _) if share || capture => Placement::Lexical,
            _ => Placement::Substitute,
        }
    }
    fn application(&mut self, source: Id, x: Binder, body: Id, value: Id) -> Id {
        // Selecting a higher-order value is strict even though invoking
        // the selected function (or sampling a field) is delayed. Float
        // each strict part outside the use, keeping both arms lazy.
        if !self.free(body).contains(&x) {
            return body;
        }
        if !self.strict(value) || self.term(value).op == Op::Tuple {
            let head = self.head(value);
            let Term { op, children: c } = self.term(head).clone();
            match op {
                Op::If => {
                    let left = self.application(source, x, body, c[1]);
                    let right = self.application(source, x, body, c[2]);
                    return self.add(
                        source,
                        Op::If,
                        [c[0], left, right],
                        self.origins[&source].1.clone(),
                    );
                }
                Op::Let(y) => {
                    let result = self.application(source, x, body, c[1]);
                    return self.application(source, y, result, c[0]);
                }
                Op::Tuple | Op::Variant(..) | Op::Keep => {
                    // A mixed product can hold both strict scalar arguments
                    // and a delayed producer. Bind the fields independently.
                    let mut args = Vec::new();
                    let mut formals = Vec::new();
                    for &v in &c {
                        if matches!(self.term(v).op, Op::Literal(_) | Op::Var(_))
                            || matches!(self.term(v).op, Op::Variant(..))
                                && self.term(v).children.is_empty()
                        {
                            args.push(v);
                            continue;
                        }
                        let (Op::Let(y), _) = Op::Let(x).freshen() else {
                            unreachable!()
                        };
                        formals.push((y, v));
                        args.push(self.add(v, Op::Var(y), [], self.origins[&v].1.clone()));
                    }
                    let pack = self.add(value, op, args, self.origins[&value].1.clone());
                    let mut result = self.bind(body, x, pack);
                    for (y, arg) in formals.into_iter().rev() {
                        result = self.application(source, y, result, arg);
                    }
                    return result;
                }
                _ => return self.bind(body, x, head),
            }
        }
        let placement = self.placement(x, body, value);
        if placement == Placement::Substitute {
            return self.bind(body, x, value);
        }
        let (op, rename) = Op::Let(x).freshen();
        let local = rename[0].1;
        let binding = if placement == Placement::Both {
            Binding::Caller(value, local)
        } else {
            Binding::Rename(local)
        };
        let body = self.substitute(body, &BTreeMap::from([(x, binding)]), &mut BTreeMap::new());
        self.add(source, op, [value, body], self.origins[&source].1.clone())
    }

    // Product indices clamp componentwise. Demand no component of the
    // tabulated body if even one range is empty.
    fn index(
        &mut self,
        id: Id,
        d: &Domain,
        binder: Binder,
        bounds: &[Id],
        index: Id,
        guards: &mut Vec<Id>,
    ) -> Option<Id> {
        match d {
            Domain::Range => {
                let (lo, hi) = (bounds[0], bounds[1]);
                guards.push(self.prim(id, Primitive::Less, [lo, hi]));
                let one = self.add(
                    id,
                    Op::Literal(Literal::Scalar(Scalar::Int(1))),
                    [],
                    Type::Scalar(Kind::Int),
                );
                let last = self.prim(id, Primitive::Sub, [hi, one]);
                Some(self.prim(id, Primitive::Clamp, [index, lo, last]))
            }
            Domain::Product(a, b) => {
                let left = self.add(id, Op::Project(0), [index], a.index_type());
                let right = self.add(id, Op::Project(1), [index], b.index_type());
                let x = self.index(id, a, binder, bounds, left, guards)?;
                let y = self.index(id, b, binder, &bounds[a.bounds()..], right, guards)?;
                Some(self.add(id, Op::Tuple, [x, y], d.index_type()))
            }
            Domain::Queries | Domain::Layout => Some(index),
            Domain::Target(_) | Domain::Fixture => {
                // Membership is itself a checked tabulation read. The mask
                // witness below uses the supplied pixel without rebinding q.
                let boolean = Type::Scalar(Kind::Bool);
                let yes = self.add(
                    id,
                    Op::Literal(Literal::Scalar(Scalar::Bool(true))),
                    [],
                    boolean.clone(),
                );
                let no = self.add(
                    id,
                    Op::Literal(Literal::Scalar(Scalar::Bool(false))),
                    [],
                    boolean.clone(),
                );
                let (op, _) = Op::Tabulate(d.clone(), binder).freshen();
                let mask = self.add(
                    id,
                    op,
                    [yes],
                    Type::Field(d.clone(), Box::new(boolean.clone())),
                );
                guards.push(self.add(id, Op::At, [mask, index, no], boolean));
                Some(index)
            }
        }
    }

    // Fold over A ? B visits each complete row before advancing A.
    // The inner seed is the outer accumulator, including on empty rows.
    fn rows(&mut self, id: Id, op: &Op, c: &[Id]) -> Id {
        let Op::Fold(Domain::Product(left, right), a, i) = op else {
            unreachable!()
        };
        let (outer, _) = Op::Fold(*left.clone(), *a, *i).freshen();
        let (inner, _) = Op::Fold(*right.clone(), *a, *i).freshen();
        let (Op::Fold(_, acc, x), Op::Fold(_, next, y)) = (&outer, &inner) else {
            unreachable!()
        };
        let ty = self.origins[&id].1.clone();
        let seed = self.add(id, Op::Var(*acc), [], ty.clone());
        let vx = self.add(id, Op::Var(*x), [], left.index_type());
        let vy = self.add(id, Op::Var(*y), [], right.index_type());
        let pair = self.add(
            id,
            Op::Tuple,
            [vx, vy],
            Type::Product(vec![left.index_type(), right.index_type()]),
        );
        let env = BTreeMap::from([(*a, Binding::Rename(*next)), (*i, Binding::Argument(pair))]);
        let step = self.substitute(c[c.len() - 1], &env, &mut BTreeMap::new());
        let mut inside = c[left.bounds()..c.len() - 2].to_vec();
        inside.extend([seed, step]);
        let row = self.add(id, inner, inside, ty.clone());
        let mut outside = c[..left.bounds()].to_vec();
        outside.extend([c[c.len() - 2], row]);
        self.add(id, outer, outside, ty)
    }

    fn integer(&mut self, source: Id, n: i32) -> Id {
        self.add(
            source,
            Op::Literal(Literal::Scalar(Scalar::Int(n))),
            [],
            Type::Scalar(Kind::Int),
        )
    }

    // Closed bounds on the actual signed ordinal. Wrapping sums convey
    // no information if either endpoint crosses the signed boundary.
    fn interval(&self, id: Id, pixels: i32, known: &mut BTreeMap<Id, (i32, i32)>) -> (i32, i32) {
        use donder_ir::Observation;
        if let Some(&pair) = known.get(&id) {
            return pair;
        }
        let Term { op, children: c } = self.term(*self.heads.get(&id).unwrap_or(&id));
        let full = (i32::MIN, i32::MAX);
        let result = match op {
            Op::Literal(Literal::Scalar(Scalar::Int(n))) => (*n, *n),
            Op::Observe(Observation::Index) => (0, pixels.saturating_sub(1)),
            Op::Observe(Observation::Count) => (0, pixels),
            Op::If => {
                let a = self.interval(c[1], pixels, known);
                let b = self.interval(c[2], pixels, known);
                (a.0.min(b.0), a.1.max(b.1))
            }
            Op::Prim(p @ (Primitive::Add | Primitive::Sub | Primitive::Min | Primitive::Max)) => {
                let (a, b) = self.interval(c[0], pixels, known);
                let (x, y) = self.interval(c[1], pixels, known);
                match p {
                    Primitive::Add => a.checked_add(x).zip(b.checked_add(y)).unwrap_or(full),
                    Primitive::Sub => a.checked_sub(y).zip(b.checked_sub(x)).unwrap_or(full),
                    Primitive::Min => (a.min(x), b.min(y)),
                    Primitive::Max => (a.max(x), b.max(y)),
                    _ => unreachable!(),
                }
            }
            _ => full,
        };
        known.insert(id, result);
        result
    }

    // Peel innermost axes first. For a signed range longer than MAX,
    // no nonnegative requested ordinal can need the next row. A zero
    // divisor uses the integer primitive's total zero semantics and the
    // empty-axis guard prevents any step on that product.
    fn coordinates(
        &mut self,
        source: Id,
        domain: &Domain,
        bounds: &[Id],
        ordinal: &mut Id,
        guards: &mut Vec<Id>,
    ) -> Option<Id> {
        match domain {
            Domain::Range => {
                let (lo, hi) = (bounds[0], bounds[1]);
                let zero = self.integer(source, 0);
                let max = self.integer(source, i32::MAX);
                let delta = self.prim(source, Primitive::Sub, [hi, lo]);
                let long = self.prim(source, Primitive::Less, [delta, zero]);
                let len = self.add(source, Op::If, [long, max, delta], Type::Scalar(Kind::Int));
                guards.push(self.prim(source, Primitive::Less, [lo, hi]));
                let local = self.prim(source, Primitive::Rem, [*ordinal, len]);
                *ordinal = self.prim(source, Primitive::FloorDiv, [*ordinal, len]);
                Some(self.prim(source, Primitive::Add, [lo, local]))
            }
            Domain::Product(a, b) => {
                let y = self.coordinates(source, b, &bounds[a.bounds()..], ordinal, guards)?;
                let x = self.coordinates(source, a, bounds, ordinal, guards)?;
                Some(self.add(source, Op::Tuple, [x, y], domain.index_type()))
            }
            Domain::Layout | Domain::Target(_) | Domain::Fixture => {
                // An axis enumerates physical identities, not dense local
                // integers. Preserve the exact order of the physical domain.
                let Op::Scan(_, a, i) = self.term(source).op else {
                    unreachable!()
                };
                let (count, _) = Op::Fold(domain.clone(), a, i).freshen();
                let Op::Fold(_, n, _) = count else {
                    unreachable!()
                };
                let int = Type::Scalar(Kind::Int);
                let zero = self.integer(source, 0);
                let one = self.integer(source, 1);
                let current = self.add(source, Op::Var(n), [], int.clone());
                let next = self.prim(source, Primitive::Add, [current, one]);
                let len = self.add(source, count, [zero, next], int.clone());
                guards.push(self.prim(source, Primitive::Less, [zero, len]));
                let local = self.prim(source, Primitive::Rem, [*ordinal, len]);
                *ordinal = self.prim(source, Primitive::FloorDiv, [*ordinal, len]);
                // A scan of identities supplies the inverse ordinal map
                // once per domain. The sentinel is unreachable inside the
                // guard, including for an empty target.
                let opt = Type::Opt(Box::new(Type::Pixel));
                let none = self.add(source, Op::Skip(Type::Pixel), [], opt.clone());
                let (tab, _) = Op::Scan(domain.clone(), a, i).freshen();
                let Op::Scan(_, _, p) = tab else {
                    unreachable!()
                };
                let pixel = self.add(source, Op::Var(p), [], Type::Pixel);
                let some = self.add(source, Op::Keep, [pixel], opt.clone());
                let map = self.add(
                    source,
                    tab,
                    [none, some],
                    Type::Field(Domain::Range, Box::new(opt.clone())),
                );
                let at = self.prim(source, Primitive::Add, [local, one]);
                let read = self.add(source, Op::At, [map, at, none], opt);
                let (case, _) = Op::CaseOpt(i).freshen();
                let Op::CaseOpt(x) = case else { unreachable!() };
                let value = self.add(source, Op::Var(x), [], Type::Pixel);
                let here = self.add(
                    source,
                    Op::Observe(donder_ir::Observation::Pixel),
                    [],
                    Type::Pixel,
                );
                Some(self.add(source, case, [read, here, value], Type::Pixel))
            }
            Domain::Queries => None,
        }
    }

    fn upper_count(&self, d: &Domain, bounds: &[Id], known: &mut BTreeMap<Id, (i32, i32)>) -> i32 {
        match d {
            Domain::Range => {
                let min = self.interval(bounds[0], self.pixels, known).0;
                let max = self.interval(bounds[1], self.pixels, known).1;
                max.saturating_sub(min).max(0)
            }
            Domain::Product(a, b) => self
                .upper_count(a, bounds, known)
                .saturating_mul(self.upper_count(b, &bounds[a.bounds()..], known)),
            Domain::Layout | Domain::Fixture | Domain::Target(_) => self.pixels,
            Domain::Queries => unreachable!("finite axis"),
        }
    }

    // One request can have an arbitrarily large signed ordinal. The
    // demanded prefix is the fold up to min(hi,lo+max(j,0)), saturating
    // the addition before taking the minimum. Share that one value as a
    // singleton field. Stage extraction must prove frame invariance for
    // every dependency, including j. Never size storage by a trip estimate.
    fn singleton_prefix(&mut self, field: Id, read: Id) -> Id {
        let Term { op, children: c } = self.term(field).clone();
        let Op::Scan(Domain::Range, a, i) = op else {
            unreachable!()
        };
        let args = self.term(read).children.clone();
        let (lo, hi) = (c[0], c[1]);
        let zero = self.integer(field, 0);
        let length = self.prim(field, Primitive::Max, [args[1], zero]);
        let end = self.prim(field, Primitive::Add, [lo, length]);
        let overflow = self.prim(field, Primitive::Less, [end, lo]);
        let minimum = self.prim(field, Primitive::Min, [hi, end]);
        let limit = self.add(
            field,
            Op::If,
            [overflow, hi, minimum],
            Type::Scalar(Kind::Int),
        );
        let state = self.origins[&read].1.clone();
        let (fold, rename) = Op::Fold(Domain::Range, a, i).freshen();
        let env = rename
            .into_iter()
            .map(|(x, y)| (x, Binding::Rename(y)))
            .collect();
        let update = self.substitute(c[3], &env, &mut BTreeMap::new());
        let result = self.add(read, fold, [lo, limit, c[2], update], state.clone());
        let (singleton, _) = op.freshen();
        let Op::Scan(_, x, _) = singleton else {
            unreachable!()
        };
        let same = self.add(field, Op::Var(x), [], state.clone());
        let cell = self.add(
            field,
            singleton,
            [zero, zero, result, same],
            self.origins[&field].1.clone(),
        );
        self.add(read, Op::At, [cell, zero, args[2]], state)
    }

    // at(scan(lo..hi,z,s),j) = at(scan(0..n,z,guarded_s),j).
    // Prove n >= min(max(0,j),len) for every consumer. After the last
    // legal step, repeat the final state. A wrapped lo+k is below lo.
    // Only the reads are equal, never the two complete fields.
    fn prefixes(
        &mut self,
        visited: &std::collections::BTreeSet<Id>,
        pixels: usize,
        pending: &mut Vec<Id>,
    ) {
        let Ok(pixels) = i32::try_from(pixels) else {
            return;
        };
        let mut groups = BTreeMap::<Id, Vec<Id>>::new();
        for &id in visited {
            let term = self.term(id);
            if term.op == Op::At {
                let field = self.heads[&term.children[0]];
                if matches!(self.term(field).op, Op::Scan(..)) {
                    groups.entry(field).or_default().push(id);
                }
            }
        }
        let mut known = BTreeMap::new();
        for (field, reads) in groups {
            let Term { op, children: c } = self.term(field).clone();
            let Op::Scan(ref domain, old_a, old_i) = op else {
                unreachable!()
            };
            let (bounds, parts) = c.split_at(c.len() - 2);
            if bounds.is_empty()
                && matches!(self.term(parts[0]).op, Op::Skip(Type::Pixel))
                && self.term(parts[1]).op == Op::Keep
                && self.term(self.term(parts[1]).children[0]).op == Op::Var(old_i)
            {
                continue;
            }
            let (lo, hi) = (c[0], c[1]);
            let short = matches!((&self.term(lo).op,&self.term(hi).op),(Op::Literal(Literal::Scalar(Scalar::Int(a))), Op::Literal(Literal::Scalar(Scalar::Int(b)))) if b.saturating_sub(*a)<i32::MAX);
            if *domain == Domain::Range && short {
                continue;
            }
            let len = self.upper_count(domain, bounds, &mut known);
            let demand = reads
                .iter()
                .map(|&id| {
                    self.interval(self.term(id).children[1], pixels, &mut known)
                        .1
                })
                .max()
                .unwrap()
                .max(0);
            let n = demand.min(len);
            // Each nonempty cell needs at least one machine word.
            if n as u32 >= u32::MAX / size_of::<u32>() as u32 {
                if *domain == Domain::Range {
                    for read in reads {
                        let rhs = self.singleton_prefix(field, read);
                        self.equations.push((read, rhs, "single-demand-scan"));
                        pending.push(rhs);
                    }
                }
                continue;
            }
            let (fresh, _) = Op::Scan(Domain::Range, old_a, old_i).freshen();
            let Op::Scan(_, a, i) = fresh else {
                unreachable!()
            };
            let state = self.origins[&parts[0]].1.clone();
            let acc = self.add(field, Op::Var(a), [], state.clone());
            let k = self.add(field, Op::Var(i), [], Type::Scalar(Kind::Int));
            let zero = self.integer(field, 0);
            let mut guards = Vec::new();
            let index = if *domain == Domain::Range {
                let index = self.prim(field, Primitive::Add, [lo, k]);
                guards.push(self.prim(field, Primitive::LessEqual, [lo, index]));
                guards.push(self.prim(field, Primitive::Less, [index, hi]));
                index
            } else {
                let mut ordinal = k;
                let Some(index) =
                    self.coordinates(field, domain, bounds, &mut ordinal, &mut guards)
                else {
                    continue;
                };
                guards.push(self.prim(field, Primitive::Equal, [ordinal, zero]));
                index
            };
            let env = BTreeMap::from([
                (old_a, Binding::Rename(a)),
                (old_i, Binding::Argument(index)),
            ]);
            let mut step = self.substitute(parts[1], &env, &mut BTreeMap::new());
            for guard in guards.into_iter().rev() {
                step = self.add(field, Op::If, [guard, step, acc], state.clone());
            }
            let high = self.integer(field, n);
            let table = self.add(
                field,
                fresh,
                [zero, high, parts[0], step],
                self.origins[&field].1.clone(),
            );
            for read in reads {
                let mut args = self.term(read).children.clone();
                args[0] = table;
                let rhs = self.add(read, Op::At, args, state.clone());
                self.equations.push((read, rhs, "bounded-scan-demand"));
                pending.push(rhs);
            }
        }
    }

    // A common dependent domain can be realized in a static enclosing
    // interval. Observe the old row only through the original clamping
    // rule. Additional cells repeat legal endpoints and cannot affect any
    // user read. The lazy outer guard handles an empty domain.
    fn enclose(&mut self, id: Id, field: Id, address: Id, empty: Id) -> Option<Id> {
        let Term { op, children: args } = self.term(field).clone();
        let Op::Fold(_, a, i) = op else {
            return None;
        };
        let (z, s) = (args[args.len() - 2], args[args.len() - 1]);
        let Term {
            op: Op::Tabulate(Domain::Range, x),
            children: seed,
        } = self.term(z).clone()
        else {
            return None;
        };
        let Term {
            op: Op::Tabulate(Domain::Range, y),
            children: step,
        } = self.term(s).clone()
        else {
            return None;
        };
        if seed[..2] != step[..2] {
            return None;
        }
        let (lo, hi) = (seed[0], seed[1]);
        let mut known = BTreeMap::new();
        let lower = self.interval(lo, self.pixels, &mut known).0;
        let upper = self.interval(hi, self.pixels, &mut known).1;
        if lower >= upper {
            return Some(empty);
        }
        if [lo, hi]
            .iter()
            .all(|&n| matches!(self.term(n).op, Op::Literal(_)))
        {
            return None;
        }
        let item = self.origins[&id].1.clone();
        if !matches!(item, Type::Scalar(_)) {
            return None;
        }
        let sort = self.origins[&field].1.clone();
        let left = self.integer(id, lower);
        let right = self.integer(id, upper);
        let mut guards = vec![];
        let at = self.index(id, &Domain::Range, x, &seed, address, &mut guards)?;
        let (fresh, _) = op.freshen();
        let Op::Fold(_, state, k) = fresh else {
            unreachable!()
        };
        let prev = self.add(field, Op::Var(state), [], sort.clone());
        let (view_op, _) = Op::Tabulate(Domain::Range, x).freshen();
        let Op::Tabulate(_, j) = view_op else {
            unreachable!()
        };
        let point = self.add(id, Op::Var(j), [], Type::Scalar(Kind::Int));
        let sample = self.add(id, Op::At, [prev, point, empty], item.clone());
        let view = self.add(field, view_op, [lo, hi, sample], sort.clone());
        let mut children = args[..args.len() - 2].to_vec();
        for (binder, body) in [(x, seed[2]), (y, step[2])] {
            let (tab, _) = Op::Tabulate(Domain::Range, binder).freshen();
            let Op::Tabulate(_, p) = tab else {
                unreachable!()
            };
            let key = self.add(id, Op::Var(p), [], Type::Scalar(Kind::Int));
            let sample = self.index(id, &Domain::Range, binder, &seed, key, &mut guards)?;
            let env = BTreeMap::from([
                (a, Binding::Argument(view)),
                (i, Binding::Rename(k)),
                (binder, Binding::Argument(sample)),
            ]);
            let value = self.substitute(body, &env, &mut BTreeMap::new());
            children.push(self.add(field, tab, [left, right, value], sort.clone()));
        }
        let folded = self.add(field, fresh, children, sort);
        let read = self.add(id, Op::At, [folded, at, empty], item.clone());
        Some(self.add(id, Op::If, [guards[0], read, empty], item))
    }

    // Close a read over the other coordinates required by its update.
    // When every previous-field read uses the current coordinate or an
    // invariant address, this finite product implements the field recurrence
    // by induction. All projections read the SAME previous product.
    fn field_fold(&mut self, id: Id, field: Id, index: Id, empty: Id) -> Option<Id> {
        let Term { op, children: args } = self.term(field).clone();
        let Op::Fold(_, a, i) = op else { return None };
        let (z, s) = (args[args.len() - 2], args[args.len() - 1]);
        let seed = self.term(z).clone();
        let step = self.term(s).clone();
        let (Op::Tabulate(Domain::Range, _), Op::Tabulate(Domain::Range, j)) = (&seed.op, &step.op)
        else {
            return None;
        };
        if seed.children[..2] != step.children[..2] {
            return None;
        }
        let body = step.children[2];
        let mut pending = vec![body];
        let mut seen = std::collections::BTreeSet::new();
        let mut local = std::collections::BTreeSet::from([a, i, *j]);
        let mut demands = vec![index];
        let mut reads = BTreeMap::new();
        while let Some(n) = pending.pop() {
            if !seen.insert(n) {
                continue;
            }
            let term = self.term(n);
            match term.op {
                Op::Var(x) if x == a => return None,
                Op::At if self.term(term.children[0]).op == Op::Var(a) => {
                    let address = term.children[1];
                    let cell = if self.term(address).op == Op::Var(*j) {
                        None
                    } else {
                        Some(
                            demands
                                .iter()
                                .position(|&k| k == address)
                                .unwrap_or_else(|| {
                                    demands.push(address);
                                    demands.len() - 1
                                }),
                        )
                    };
                    reads.insert(n, cell);
                    continue;
                }
                Op::Let(x) | Op::CaseOpt(x) => {
                    local.insert(x);
                }
                Op::Fold(_, x, y) => {
                    local.extend([x, y]);
                }
                Op::Clip(..)
                | Op::Tabulate(..)
                | Op::Layer
                | Op::Mix
                | Op::Apply
                | Op::Lambda(_)
                | Op::Scan(..) => return None,
                _ => {}
            }
            pending.extend(term.children.iter().copied());
        }
        // A demand moved into the seed cannot use any step-local binder.
        pending.extend(demands.iter().skip(1).copied());
        seen.clear();
        while let Some(n) = pending.pop() {
            if !seen.insert(n) {
                continue;
            }
            let term = self.term(n);
            if matches!(term.op,Op::Var(x) if local.contains(&x)) {
                return None;
            }
            pending.extend(term.children.iter().copied());
        }
        let item = self.origins[&id].1.clone();
        let product = Type::Product(vec![item.clone(); demands.len()]);
        let (fresh, _) = op.freshen();
        let Op::Fold(_, state, k) = fresh else {
            unreachable!()
        };
        let previous = self.add(id, Op::Var(state), [], product.clone());
        let cells: Vec<_> = (0..demands.len())
            .map(|cell| self.add(id, Op::Project(cell), [previous], item.clone()))
            .collect();
        let mut initial = Vec::new();
        let mut updates = Vec::new();
        let mut guards = Vec::new();
        for (cell, address) in demands.into_iter().enumerate() {
            initial.push(self.add(id, Op::At, [z, address, empty], item.clone()));
            let at = self.index(id, &Domain::Range, *j, &seed.children, address, &mut guards)?;
            let env = BTreeMap::from([(i, Binding::Rename(k)), (*j, Binding::Argument(at))]);
            let sites = reads
                .iter()
                .map(|(&n, j)| (n, cells[j.unwrap_or(cell)]))
                .collect();
            updates.push(self.substitute_reads(body, &env, &mut BTreeMap::new(), &sites, false));
        }
        let start = self.add(id, Op::Tuple, initial, product.clone());
        let next = self.add(id, Op::Tuple, updates, product.clone());
        let mut children = args[..args.len() - 2].to_vec();
        children.extend([start, next]);
        let folded = self.add(id, fresh, children, product);
        let value = self.add(id, Op::Project(0), [folded], item.clone());
        Some(self.add(id, Op::If, [guards[0], value, empty], item))
    }

    // At a fixed query, a signal is a row indexed by the layout.
    // Freeze one whole previous row before starting the next one. A
    // nested clip can change the clock, so this equation excludes it.
    fn signal_fold(&mut self, id: Id, field: Id, point: Id) -> Option<Id> {
        let Term { op, children: c } = self.term(field).clone();
        let Op::Fold(_, a, i) = op else { return None };
        let Type::Field(d, item) = self.origins[&field].1.clone() else {
            return None;
        };
        if d != Domain::signal() || self.pixels == 0 {
            return None;
        }
        let Type::Scalar(kind) = *item else {
            return None;
        };
        let (bounds, parts) = c.split_at(c.len() - 2);
        let mut pending = vec![parts[1]];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(n) = pending.pop() {
            if !seen.insert(n) {
                continue;
            }
            let term = self.term(n);
            if matches!(term.op, Op::Clip(..)) {
                return None;
            }
            pending.extend(term.children.iter().copied());
        }
        let zero = match kind {
            Kind::Color => Scalar::Color(donder_values::Color::BLACK),
            Kind::Bool => Scalar::Bool(false),
            Kind::Float => Scalar::Float(donder_values::Number::ZERO),
            Kind::Int => Scalar::Int(0),
        };
        let empty = self.add(id, Op::Literal(Literal::Scalar(zero)), [], *item.clone());
        let row = Type::Field(Domain::Layout, item.clone());
        let signal = Type::Field(d.clone(), item.clone());
        let query = self.add(
            id,
            Op::Observe(donder_ir::Observation::Query),
            [],
            Type::Query,
        );
        let (fold, _) = op.freshen();
        let Op::Fold(_, prev, k) = fold else {
            unreachable!()
        };
        let view = |this: &mut Self, source: Id| {
            let (tab, _) = Op::Tabulate(d.clone(), i).freshen();
            let Op::Tabulate(_, x) = tab else {
                unreachable!()
            };
            let pair = this.add(id, Op::Var(x), [], d.index_type());
            let pixel = this.add(id, Op::Project(1), [pair], Type::Pixel);
            let read = this.add(id, Op::At, [source, pixel, empty], *item.clone());
            this.add(id, tab, [read], signal.clone())
        };
        let old = self.add(id, Op::Var(prev), [], row.clone());
        let prior = view(self, old);
        let env = BTreeMap::from([(a, Binding::Argument(prior)), (i, Binding::Rename(k))]);
        let update = self.substitute(parts[1], &env, &mut BTreeMap::new());
        let mut args = bounds.to_vec();
        for producer in [parts[0], update] {
            let (tab, _) = Op::Tabulate(Domain::Layout, i).freshen();
            let Op::Tabulate(_, x) = tab else {
                unreachable!()
            };
            let pixel = self.add(id, Op::Var(x), [], Type::Pixel);
            let pair = self.add(id, Op::Tuple, [query, pixel], d.index_type());
            let read = self.add(id, Op::At, [producer, pair], *item.clone());
            args.push(self.add(id, tab, [read], row.clone()));
        }
        let result = self.add(id, fold, args, row.clone());
        if self.origins[&point].1 == d.index_type() {
            let pixel = self.add(id, Op::Project(1), [point], Type::Pixel);
            Some(self.add(id, Op::At, [result, pixel, empty], *item))
        } else {
            let (binding, _) = Op::Let(i).freshen();
            let Op::Let(x) = binding else { unreachable!() };
            let value = self.add(id, Op::Var(x), [], row);
            let f = view(self, value);
            let read = self.add(id, Op::At, [f, point], *item.clone());
            Some(self.add(id, binding, [result, read], *item))
        }
    }

    fn head(&mut self, id: Id) -> Id {
        if let Some(&result) = self.heads.get(&id) {
            return result;
        }
        let Term { op, children: c } = self.term(id).clone();
        // Strict eliminations commute with a let or a lazy choice in
        // their subject. Keep the subject in the original caller query.
        if matches!(
            op,
            Op::Apply | Op::At | Op::Payload(_) | Op::Project(_) | Op::CaseOpt(_) | Op::Observe(_)
        ) && !c.is_empty()
        {
            let subject = self.head(c[0]);
            let Term {
                op: producer,
                children: p,
            } = self.term(subject).clone();
            let ty = self.origins[&id].1.clone();
            let eliminate = |this: &mut Self, arg| {
                let (fresh, renames) = op.freshen();
                let mut args = c.clone();
                args[0] = arg;
                if !renames.is_empty() {
                    let body = args.last_mut().expect("case body");
                    let env = renames
                        .into_iter()
                        .map(|(x, y)| (x, Binding::Rename(y)))
                        .collect();
                    *body = this.substitute(*body, &env, &mut BTreeMap::new());
                }
                this.add(id, fresh, args, ty.clone())
            };
            let lifted = match producer {
                Op::Let(x) => {
                    let body = eliminate(self, p[1]);
                    Some((self.application(id, x, body, p[0]), "eliminate-under-let"))
                }
                Op::CaseOpt(x) => {
                    // Eliminating the selected value commutes with matching
                    // the option. The payload is in scope only in Keep.
                    let (case, renamed) = Op::CaseOpt(x).freshen();
                    let empty = eliminate(self, p[1]);
                    let some = self.substitute(
                        p[2],
                        &BTreeMap::from([(x, Binding::Rename(renamed[0].1))]),
                        &mut BTreeMap::new(),
                    );
                    let body = eliminate(self, some);
                    Some((
                        self.add(id, case, [p[0], empty, body], ty),
                        "eliminate-under-option",
                    ))
                }
                Op::If => {
                    let a = eliminate(self, p[1]);
                    let b = eliminate(self, p[2]);
                    Some((
                        self.add(id, Op::If, [p[0], a, b], ty),
                        "eliminate-selected-arm",
                    ))
                }
                _ => None,
            };
            if let Some((rhs, rule)) = lifted {
                self.equations.push((id, rhs, rule));
                let result = self.head(rhs);
                self.heads.insert(id, result);
                return result;
            }
        }
        let rewrite = match op {
            // The IR typing rule proves parameter/argument agreement. The
            // substitution freshens every intervening lexical binder.
            Op::Apply => {
                let function = self.head(c[0]);
                if let Op::Lambda(x) = self.term(function).op {
                    let body = self.term(function).children[0];
                    Some((
                        self.application(id, x, body, c[1]),
                        if self.term(c[1]).op == Op::Tuple {
                            "static-product-beta"
                        } else {
                            "static-beta"
                        },
                    ))
                } else {
                    None
                }
            }
            Op::Let(x) if self.placement(x, c[1], c[0]) != Placement::Lexical => {
                Some((self.application(id, x, c[1], c[0]), "static-let"))
            }
            Op::Fold(Domain::Product(..), ..) => {
                Some((self.rows(id, &op, &c), "ordered-product-fold"))
            }
            Op::Observe(donder_ir::Observation::TextLength) => {
                let text = self.head(c[0]);
                if let Op::Literal(Literal::Text(s)) = &self.term(text).op {
                    let n = Scalar::Int(s.chars().count() as i32);
                    Some((
                        self.add(
                            id,
                            Op::Literal(Literal::Scalar(n)),
                            [],
                            Type::Scalar(Kind::Int),
                        ),
                        "text-scalar-count",
                    ))
                } else {
                    None
                }
            }
            Op::At => {
                let field = self.head(c[0]);
                let Term {
                    op,
                    children: bounds,
                } = self.term(field).clone();
                if matches!(op, Op::Fold(..)) && c.len() == 2 {
                    self.signal_fold(id, field, c[1])
                        .map(|rhs| (rhs, "signal-fold-at-query"))
                } else if matches!(op, Op::Fold(..)) && c.len() == 3 {
                    self.field_fold(id, field, c[1], c[2])
                        .map(|rhs| (rhs, "field-demand-product"))
                        .or_else(|| {
                            self.enclose(id, field, c[1], c[2])
                                .map(|rhs| (rhs, "enclose-dependent-field"))
                        })
                } else if let Op::Tabulate(d, x) = op
                    && d != Domain::signal()
                {
                    if matches!(d, Domain::Target(_) | Domain::Fixture)
                        && matches!(
                            self.term(bounds[0]).op,
                            Op::Literal(Literal::Scalar(Scalar::Bool(true)))
                        )
                        && matches!(
                            self.term(c[2]).op,
                            Op::Literal(Literal::Scalar(Scalar::Bool(false)))
                        )
                    {
                        self.heads.insert(id, id);
                        return id;
                    }
                    let mut guards = vec![];
                    if let Some(index) = self.index(id, &d, x, &bounds, c[1], &mut guards) {
                        let ty = self.origins[&id].1.clone();
                        let mut result = self.application(id, x, *bounds.last().unwrap(), index);
                        for guard in guards.into_iter().rev() {
                            result = self.add(id, Op::If, [guard, result, c[2]], ty.clone());
                        }
                        Some((result, "inline-tabulation-read"))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            Op::Payload(tag) => {
                let variant = self.head(c[0]);
                if let Op::Variant(_, selected) = self.term(variant).op {
                    let ty = self.origins[&id].1.clone();
                    let Type::Opt(tuple) = ty.clone() else {
                        unreachable!("payload sort")
                    };
                    if selected == tag {
                        let fields = self.term(variant).children.clone();
                        let payload = self.add(id, Op::Tuple, fields, *tuple);
                        Some((self.add(id, Op::Keep, [payload], ty), "selected-payload"))
                    } else {
                        Some((self.add(id, Op::Skip(*tuple), [], ty), "other-payload"))
                    }
                } else {
                    None
                }
            }
            Op::CaseOpt(x) => {
                let option = self.head(c[0]);
                match self.term(option).op {
                    Op::Keep => {
                        let value = self.term(option).children[0];
                        Some((self.application(id, x, c[2], value), "case-keep"))
                    }
                    Op::Skip(_) => Some((c[1], "case-skip")),
                    _ => None,
                }
            }
            Op::Project(i) => {
                let tuple = self.head(c[0]);
                if self.term(tuple).op == Op::Tuple {
                    Some((self.term(tuple).children[i], "tuple-projection"))
                } else {
                    None
                }
            }
            // These consumers sample at the very query at which they
            // evaluate their producer. Expose that demand to the fold rule.
            Op::Show(_) | Op::Clip(..) | Op::Mix
                if c.iter().any(|&n| {
                    matches!(self.term(n).op, Op::Fold(..)) && self.origins[&n].1 == Type::signal()
                }) =>
            {
                let mut args = c;
                for arg in &mut args {
                    if let Op::Fold(_, _, i) = self.term(*arg).op
                        && self.origins[arg].1 == Type::signal()
                    {
                        let (tab, _) = Op::Tabulate(Domain::signal(), i).freshen();
                        let Op::Tabulate(_, x) = tab else {
                            unreachable!()
                        };
                        let point = self.add(id, Op::Var(x), [], Domain::signal().index_type());
                        let read = self.add(id, Op::At, [*arg, point], Type::Scalar(Kind::Color));
                        *arg = self.add(id, tab, [read], Type::signal());
                    }
                }
                Some((
                    self.add(id, op, args, self.origins[&id].1.clone()),
                    "observe-folded-signal",
                ))
            }
            Op::Mix if c.len() == 1 => Some((c[0], "single-wire")),
            _ => None,
        };
        let result = if let Some((rhs, rule)) = rewrite {
            self.equations.push((id, rhs, rule));
            self.head(rhs)
        } else {
            id
        };
        self.heads.insert(id, result);
        result
    }
}

pub(super) fn instantiate(
    graph: &mut Graph,
    origins: &mut BTreeMap<Id, (ExprId, Type)>,
    root: Id,
    pixels: usize,
    stats: &mut crate::graph::Statistics,
    budget: usize,
) {
    let mut app = Applications {
        pixels: pixels.try_into().expect("checked layout"),
        graph,
        origins,
        free: BTreeMap::new(),
        heads: BTreeMap::new(),
        reductions: BTreeMap::new(),
        equations: vec![],
    };
    let mut pending = vec![root];
    let mut visited = std::collections::BTreeSet::new();
    let mut scans = std::collections::BTreeSet::new();
    loop {
        while let Some(id) = pending.pop() {
            let head = app.head(id);
            if visited.insert(head) {
                if app.term(head).op == Op::At {
                    scans.insert(head);
                }
                pending.extend(app.term(head).children.iter().rev().copied());
            }
        }
        app.prefixes(&scans, pixels, &mut pending);
        if pending.is_empty() {
            break;
        }
        scans.clear();
    }
    share::apply(&mut app, &visited, budget, stats);
    for (left, right, reason) in app.equations {
        stats.union(app.graph, left, right, reason);
    }
    app.graph.rebuild();
}
