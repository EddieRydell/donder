//! Ordered iteration. Guarded bodies return options. The only updates to
//! the carried state occur in the selected Keep arm.
use super::*;
use syntax::{Around, Binary, Boundary, Reducer as R, Reduction, Scan};

fn table_item(t: &Type, sum: bool) -> bool {
    match t {
        &INT | &FLOAT | &COLOR => true,
        &BOOL => !sum,
        Type::Product(ts) => ts.iter().all(|t| table_item(t, sum)),
        _ => false,
    }
}

impl Checker<'_> {
    fn input_signal(&mut self, name: &Name) -> Result<E> {
        self.input(name)
            .ok_or_else(|| error(name.span, "Expected an operator input"))
    }

    // Compute the in-range test on the signed offset itself, before
    // addition can wrap. For mirroring split offset into legs of n-1
    // pixels instead of forming a potentially overflowing 2*(n-1).
    fn neighbor(&mut self, around: &Around, offset: E) -> Result<Option<E>> {
        let signal = self.input_signal(&around.input)?;
        let n = self.node(Op::Observe(Observation::Count), [])?;
        let here = self.node(Op::Observe(Observation::Index), [])?;
        let zero = self.int(0)?;
        let one = self.int(1)?;
        let width = self.prim(P::Sub, [n, one])?;
        let (position, valid) = match around.boundary {
            Boundary::Skip | Boundary::Extended => {
                let lo = self.prim(P::Neg, [here])?;
                let hi = self.prim(P::Sub, [width, here])?;
                let clamped = self.prim(P::Clamp, [offset, lo, hi])?;
                let position = self.prim(P::Add, [here, clamped])?;
                let valid = if around.boundary == Boundary::Skip {
                    Some(self.prim(P::Equal, [offset, clamped])?)
                } else {
                    None
                };
                (position, valid)
            }
            Boundary::Mirrored => {
                // On a singleton fixture both integer operations yield
                // zero, so both branches name its only pixel.
                let q = self.prim(P::FloorDiv, [offset, width])?;
                let r = self.prim(P::Rem, [offset, width])?;
                let remaining = self.prim(P::Sub, [width, r])?;
                let before = self.prim(P::Less, [here, remaining])?;
                let direct = self.prim(P::Add, [here, r])?;
                let extra = self.prim(P::Sub, [here, remaining])?;
                let across = self.prim(P::Sub, [width, extra])?;
                let value = self.node(Op::If, [before, direct, across])?;
                let two = self.int(2)?;
                let parity = self.prim(P::Rem, [q, two])?;
                let even = self.prim(P::Equal, [parity, zero])?;
                let reflected = self.prim(P::Sub, [width, value])?;
                (self.node(Op::If, [even, value, reflected])?, None)
            }
        };
        if let Some(name) = &around.neighbor {
            let light = self.sample_input(signal, position)?;
            self.bind(name, light)?;
        }
        Ok(valid)
    }

    pub(super) fn reduce(&mut self, r: &Reduction, span: Span) -> Result<E> {
        let mut bound = |expr: &Expr| {
            let value = self.expr(expr, Some(&INT))?;
            self.convert(value, &INT, expr.span)
        };
        let lo = bound(&r.lo)?;
        let mut hi = bound(&r.hi)?;
        if r.inclusive {
            let one = self.int(1)?;
            hi = self.prim(P::Add, [hi, one])?;
        }
        if matches!(r.op, R::Table | R::TableSum) {
            return self.table(r, lo, hi);
        }
        let (index, i) = self.variable(INT)?;
        self.facts.get_mut(&i).unwrap().index = true;
        let outer = self.scope.locals.clone();
        self.bind(&r.index, i)?;
        let valid = if let Some(a) = &r.around {
            if a.neighbor.as_ref().is_some_and(|n| n.text == r.index.text) {
                return Err(error(
                    r.index.span,
                    "Use distinct names for the offset and its neighbor",
                ));
            }
            self.neighbor(a, i)?
        } else {
            None
        };
        let body = self.block(&r.body, Exit::Reduction, None);
        self.scope.locals = outer;
        let mut body = body?;
        let Type::Opt(item) = self.ty(body).clone() else {
            unreachable!("reduction body")
        };
        if let Some(valid) = valid {
            let skip = self.node(Op::Skip(*item.clone()), [])?;
            body = self.node(Op::If, [valid, body, skip])?;
        }
        if r.around.is_some() && matches!(*item, Type::Product(_)) {
            return Err(error(span, "A neighborhood must reduce to one value"));
        }

        let (x, value) = self.variable(*item.clone())?;
        let (seed, a, old, update, default) = match r.op {
            R::Sum | R::All | R::Any | R::Max if r.op != R::Max || *item == COLOR => {
                let seed = match r.op {
                    R::Any | R::All => self.boolean(r.op == R::All)?,
                    _ => self.zero(&item)?,
                };
                let (a, old) = self.variable(self.ty(seed).clone())?;
                let update = match r.op {
                    R::Sum => self.binary(Binary::Add, old, value, span)?,
                    R::All => self.binary(Binary::And, old, value, span)?,
                    R::Any => self.binary(Binary::Or, old, value, span)?,
                    _ => self.prim(P::Max, [old, value])?,
                };
                (seed, a, old, update, None)
            }
            R::First | R::Last | R::Max | R::Min => {
                let (fallback, ty) = if matches!(r.op, R::First | R::Last) {
                    if let Some(b) = &r.otherwise {
                        let e = self.block(b, Exit::Value, Some(&item))?;
                        let t = operators::common(&item, self.ty(e), b.span)?;
                        (self.convert(e, &t, b.span)?, t)
                    } else if *item == COLOR {
                        (self.zero(&COLOR)?, COLOR)
                    } else {
                        return Err(error(
                            span,
                            "A first or last reduction needs an else value unless it produces a color",
                        ));
                    }
                } else {
                    let ty = *item.clone();
                    (self.empty_extremum(&ty, span)?, ty)
                };
                let incoming = self.convert(value, &ty, r.body.span)?;
                let next = self.node(Op::Keep, [incoming])?;
                let seed = self.node(Op::Skip(ty.clone()), [])?;
                let (a, old) = self.variable(self.ty(seed).clone())?;
                let update = if r.op == R::Last {
                    next
                } else {
                    let (p, prior) = self.variable(ty.clone())?;
                    let keep = if r.op == R::First {
                        old
                    } else {
                        let winner = self.extremum(r.op, prior, incoming, span)?;
                        self.node(Op::Keep, [winner])?
                    };
                    self.node(Op::CaseOpt(p), [old, next, keep])?
                };
                (seed, a, old, update, Some((fallback, ty)))
            }
            _ => unreachable!("table handled separately"),
        };
        let step = self.node(Op::CaseOpt(x), [body, old, update])?;
        let folded = self.node(Op::Fold(Domain::Range, a, index), [lo, hi, seed, step])?;
        let value = if let Some((fallback, ty)) = default {
            let (p, v) = self.variable(ty)?;
            self.node(Op::CaseOpt(p), [folded, fallback, v])?
        } else {
            folded
        };
        self.facts.get_mut(&value).unwrap().reduction = true;
        Ok(value)
    }

    fn empty_extremum(&mut self, t: &Type, span: Span) -> Result<E> {
        match t {
            &FLOAT => self.scalar(Scalar::Float(Number::MISSING)),
            &INT => self.int(0),
            Type::Product(fields) if matches!(fields.first(), Some(&INT | &FLOAT)) => {
                let mut values = vec![self.empty_extremum(&fields[0], span)?];
                for t in &fields[1..] {
                    values.push(self.zero(t)?)
                }
                self.node(Op::Tuple, values)
            }
            _ => Err(error(
                span,
                "Expected a number or a tuple with a numeric first item",
            )),
        }
    }

    fn extremum(&mut self, op: R, old: E, new: E, span: Span) -> Result<E> {
        if matches!(self.ty(old), Type::Product(_)) {
            let x = self.project(old, 0)?;
            let y = self.project(new, 0)?;
            let better = self.binary(
                if op == R::Max {
                    Binary::Greater
                } else {
                    Binary::Less
                },
                y,
                x,
                span,
            )?;
            self.node(Op::If, [better, new, old])
        } else {
            self.prim(if op == R::Max { P::Max } else { P::Min }, [old, new])
        }
    }

    fn table(&mut self, r: &Reduction, lo: E, hi: E) -> Result<E> {
        if r.around.is_some() {
            return Err(error(r.body.span, "A table cannot read a neighborhood"));
        }
        self.require(lo, Requirement::TableInput, r.lo.span)?;
        self.require(hi, Requirement::TableInput, r.hi.span)?;
        let sum = r.op == R::TableSum;
        let zero = self.int(0)?;
        let one = self.int(1)?;
        let (index, i) = self.variable(INT)?;
        let local = if sum { i } else { self.prim(P::Add, [lo, i])? };
        let outer = self.scope.locals.clone();
        self.bind(&r.index, local)?;
        let body = self.block(&r.body, Exit::Value, None);
        self.scope.locals = outer;
        let body = body?;
        self.require(body, Requirement::TableInput, r.body.span)?;
        let ty = self.ty(body).clone();
        if !table_item(&ty, sum) {
            return Err(error(
                r.body.span,
                "A table needs numbers, colors or tuples of them. Only plain tables can contain booleans.",
            ));
        }
        let nonempty = self.prim(P::Less, [lo, hi])?;
        let difference = self.prim(P::Sub, [hi, lo])?;
        let length = self.node(Op::If, [nonempty, difference, zero])?;
        let (field, count) = if sum {
            let seed = self.zero(&ty)?;
            let (a, old) = self.variable(ty)?;
            let update = self.binary(Binary::Add, old, body, r.body.span)?;
            let field = self.node(Op::Scan(Domain::Range, a, index), [lo, hi, seed, update])?;
            (field, self.prim(P::Add, [length, one])?)
        } else {
            (
                self.node(Op::Tabulate(Domain::Range, index), [zero, length, body])?,
                length,
            )
        };
        self.node(Op::Tuple, [field, count])
    }

    // The contribution may attenuate or select the current sample but
    // cannot inject an arbitrary color into the recurrence.
    fn contribution(&self, value: E, light: E) -> bool {
        let mut seen = BTreeSet::new();
        let mut pending = vec![value];
        while let Some(id) = pending.pop() {
            let id = self.origin(id);
            if id == light
                || !seen.insert(id)
                || self.facts[&id].constant == Some(Scalar::Color(Color::BLACK))
            {
                continue;
            }
            let t = self.b.term(id).expect("local expression");
            let c = &t.children;
            match t.op {
                Op::Prim(P::Mul) if self.ty(c[1]) == &FLOAT => pending.push(c[0]),
                Op::If => pending.extend([c[1], c[2]]),
                _ => return false,
            }
        }
        true
    }

    pub(super) fn scan(&mut self, s: &Scan, _span: Span) -> Result<E> {
        let signal = self.input_signal(&s.input)?;
        let d = self.expr(&s.decay, Some(&FLOAT))?;
        let decay = self.convert(d, &FLOAT, s.decay.span)?;
        self.uniform(decay, s.decay.span)?;
        let zero = self.int(0)?;
        let one = self.int(1)?;
        let n = self.node(Op::Observe(Observation::Count), [])?;
        let here = self.node(Op::Observe(Observation::Index), [])?;
        let (index, i) = self.variable(INT)?;
        let (position, ordinal) = if s.backward {
            let last = self.prim(P::Sub, [n, one])?;
            (self.prim(P::Sub, [last, i])?, self.prim(P::Sub, [n, here])?)
        } else {
            (i, self.prim(P::Add, [here, one])?)
        };
        let light = self.node(Op::At, [signal, position])?;
        self.facts.get_mut(&light).unwrap().light = true;
        let contribution = if let Some((name, b)) = &s.contribution {
            let outer = self.scope.locals.clone();
            self.bind(name, light)?;
            let e = self.block(b, Exit::Value, Some(&COLOR));
            self.scope.locals = outer;
            let v = e?;
            let f = &self.facts[&v];
            if f.pixel || f.signal || f.index || f.reduction || !self.contribution(v, light) {
                return Err(error(
                    b.span,
                    "Use the scan sample, black or a scaled sample. Conditions and scales can only depend on the sample, time and parameters.",
                ));
            }
            v
        } else {
            light
        };
        let seed = self.zero(&COLOR)?;
        let (a, old) = self.variable(COLOR)?;
        let decayed = self.prim(P::Mul, [old, decay])?;
        let update = self.prim(P::Add, [decayed, contribution])?;
        let states = self.node(Op::Scan(Domain::Range, a, index), [zero, n, seed, update])?;
        let result = self.node(Op::At, [states, ordinal, seed])?;
        let f = self.facts.get_mut(&result).unwrap();
        f.light = false;
        f.signal = true;
        f.reduction = true;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use crate::check;
    use donder_ir::{Builder, Op, Pixel, Show};
    use donder_values::{Color, Number, Tick};

    // Interleave a singleton fixture with a four-pixel one. The ramp
    // makes an off-by-one or an unintended cross-fixture read visible.
    fn render(body: &str) -> Vec<[f32; 3]> {
        let script = check(&format!(
            "enum Choice {{ A, B }}
             effect Ramp {{ sample {{ rgb(pixel.index + 1,0,0) }} }}
             operator Test {{ input source; sample {{ {body} }} }}"
        ))
        .unwrap();
        let mut b = Builder::new(
            [(0, 0), (1, 0), (0, 1), (0, 2), (0, 3)]
                .map(|(fixture, local)| Pixel {
                    fixture,
                    local,
                    strand: 0,
                    along: local,
                    position: [Number::ZERO; 3],
                })
                .to_vec(),
        )
        .unwrap();
        let funcs = b.import(&script.ir).unwrap();
        let mut args = vec![];
        for d in script.definitions {
            let tuple = b.add(Op::Tuple, args).unwrap();
            args = vec![b.add(Op::Apply, [funcs[d.root], tuple]).unwrap()];
        }
        let show = Show {
            duration: Tick(1_000_000),
            rate: 50.try_into().unwrap(),
            outputs: vec![],
            routes: vec![],
            always: vec![],
            transitions: vec![],
        };
        let root = b.add(Op::Show(show), args).unwrap();
        let p = b.finish(root).unwrap();
        (0..5)
            .map(|pixel| {
                let Color(rgb) = donder_reference::observe(&p, &[], Tick(0), pixel).unwrap();
                rgb.map(|x| x.get().unwrap())
            })
            .collect()
    }

    #[test]
    fn ordered_aggregates_and_table_origins() {
        let values = render(
            "
            let table_data = table for i in -2..=1 { (i, i+5) };
            let prefix = table sum for i in 2..5 { i };
            let (best,k) = max for i in -2..3 { guard i != 0; (-abs(i),i) };
            let first_hit = first for i in 0..4 { guard i >= 1; i } else { 9 };
            let last_hit = last for i in 0..4 { guard i >= 1; i } else { 9 };
            rgb(table_data[0].1+best, prefix[pixel.index]+k, last_hit-first_hit)
        ",
        );
        assert_eq!(
            values,
            vec![
                [2., -1., 2.],
                [2., -1., 2.],
                [2., 1., 2.],
                [2., 4., 2.],
                [2., 8., 2.]
            ]
        );
        assert_eq!(
            render(
                "
            let any_hit = any for i in 0..=2147483647 { true };
            let all_hit = all for i in 1..0 { false };
            let empty = min for i in 2..2 { 1.0 };
            rgb(float(any_hit), float(all_hit), value_or(empty, 7))
        "
            ),
            vec![[0., 1., 7.]; 5]
        );
    }
    #[test]
    fn guards_skip_only_the_selected_iteration() {
        let values = render(
            "
            let total = sum for i in 0..5 {
                if i < 3 { guard i != 1; i } else { guard i == 4; i }
            };
            let last_hit = last for i in 0..5 {
                let mode: Choice = if i < 3 { A } else { B };
                match mode {
                    A => { guard i == 0; i },
                    B => { guard i == 3; i },
                }
            } else { -1 };
            let no_hit = first for i in 0..5 {
                if i == 0 { guard false; i } else { guard false; i }
            } else { -1 };
            rgb(total,last_hit,no_hit)
        ",
        );
        assert_eq!(values, vec![[6., 3., -1.]; 5]);
    }

    #[test]
    fn neighborhoods_and_unused_neighbors() {
        let values = render(
            "
            let n = sum for i in -1..=1 around source { 1 };
            let a = sum for i in -1..=1 around extended source as c { c };
            let b = sum for i in -1..=1 around mirrored source as c { c };
            rgb(n,intensity(a),intensity(b))
        ",
        );
        assert_eq!(
            values,
            vec![
                [2., 4., 5.],
                [1., 3., 3.],
                [3., 6., 6.],
                [3., 9., 9.],
                [2., 11., 10.]
            ]
        );
    }
    #[test]
    fn signed_extreme_offsets_reflect_without_wrapping_the_coordinate() {
        let values = render(
            "
            let a = sum for i in -2147483648..-2147483647 around mirrored source as c { c };
            let b = sum for i in 2147483646..2147483647 around mirrored source as c { c };
            let e = sum for i in 2147483646..2147483647 around extended source as c { c };
            rgb(intensity(a),intensity(b),intensity(e))
        ",
        );
        assert_eq!(
            values,
            vec![
                [3., 1., 4.],
                [1., 1., 1.],
                [2., 2., 4.],
                [1., 3., 4.],
                [2., 4., 4.]
            ]
        );
    }

    #[test]
    fn directional_scans_read_after_update() {
        let values = render(
            "
            let left = scan forward source decay 0.5 as light { light * 2 };
            let right = scan backward source decay 0.5;
            rgb(intensity(left),intensity(right),0)
        ",
        );
        assert_eq!(
            values,
            vec![
                [2., 3.25, 0.],
                [2., 1., 0.],
                [5., 4.5, 0.],
                [8.5, 5., 0.],
                [12.25, 4., 0.]
            ]
        );
    }

    #[test]
    fn invalid_table_and_scan_dependencies() {
        for expr in [
            "table for i in 0..4 { pixel.index }",
            "table for i in 0..4 { source }",
            "table for i in 0..4 { guard i > 0; i }",
            "table for i in 0..4 { sum for j in 0..i { j } }",
            "scan forward source decay pixel.fraction",
            "scan backward source decay 1 as light { light + light }",
            "scan forward source decay 0 as light { light * pixel.x }",
        ] {
            let source =
                format!("operator Test {{ input source; sample {{ let bad = {expr}; #000000 }} }}");
            assert!(check(&source).is_err(), "{expr}");
        }
    }
}
