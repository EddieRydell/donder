use super::operators::common;
use super::*;
use syntax::{Kind as K, Pattern, Statement};
impl Checker<'_> {
    fn read(&mut self, n: &Name, hint: Option<&Type>) -> Result<E> {
        if let Some(&(span, value)) = self.scope.locals.get(&n.text) {
            self.references.insert(n.span, span);
            return Ok(value);
        }
        if let Some(signal) = self.input(n) {
            let i = self.node(Op::Observe(Observation::Index), [])?;
            return self.sample_input(signal, i);
        }
        if let Some(c) = builtins::context(&n.text) {
            return match c.value {
                builtins::ContextValue::Observe(o) => self.node(Op::Observe(o), []),
                builtins::ContextValue::Constant(x) => self.scalar(Scalar::Float(x)),
            };
        }
        if let Some(Type::Enum(id)) = hint {
            let option = self.option(*id, n)?;
            return self.variant(*id, option);
        }
        Err(error(n.span, format!("Unknown name '{}'", n.text)))
    }
    pub(super) fn input(&mut self, n: &Name) -> Option<E> {
        if self.scope.locals.contains_key(&n.text) {
            return None;
        }
        let &(span, value) = self.scope.inputs.get(&n.text)?;
        self.references.insert(n.span, span);
        Some(value)
    }
    pub(super) fn sample_input(&mut self, signal: E, i: E) -> Result<E> {
        let value = self.node(Op::At, [signal, i])?;
        self.facts.get_mut(&value).unwrap().signal = true;
        Ok(value)
    }
    fn pattern(&mut self, p: &Pattern, e: E, span: Span) -> Result<()> {
        match p {
            Pattern::Name(n) if n.text == "_" => Ok(()),
            Pattern::Name(n) => self.bind(n, e),
            Pattern::Tuple(items) => {
                if !matches!(self.ty(e),Type::Product(parts) if parts.len()==items.len()&&array_item(self.ty(e)).is_none())
                {
                    return Err(error(span, "Tuple pattern does not match its value"));
                }
                for (i, p) in items.iter().enumerate() {
                    let x = self.project(e, i)?;
                    self.pattern(p, x, span)?
                }
                Ok(())
            }
        }
    }
    fn refine(&mut self, e: &Expr, positive: bool) {
        match &e.kind {
            K::Call(n, args)
                if (positive && n.text == "is_present" || !positive && n.text == "is_nan")
                    && args.len() == 1 =>
            {
                if let Some(&x) = self.expressions.get(&args[0].span) {
                    self.scope.present.insert(self.origin(x));
                }
            }
            K::Unary(syntax::Unary::Not, x) => self.refine(x, !positive),
            K::Binary(syntax::Binary::And, a, b) if positive => {
                self.refine(a, true);
                self.refine(b, true)
            }
            _ => {}
        }
    }
    pub(super) fn block(&mut self, b: &Block, exit: Exit, hint: Option<&Type>) -> Result<E> {
        // Only the tail and explicit exits determine the result type. Keep
        // the checked operands in statement order until that type is known.
        enum Prefix {
            Let(donder_ir::Binder, E),
            Guard(E, Option<E>),
        }
        let locals = self.scope.locals.clone();
        let present = self.scope.present.clone();
        let mut prefix = Vec::with_capacity(b.statements.len());
        for statement in &b.statements {
            match statement {
                Statement::Let {
                    pattern,
                    annotation,
                    value,
                } => {
                    let t = annotation
                        .as_ref()
                        .map(|t| self.source_type(t, value.span, false))
                        .transpose()?;
                    let mut e = self.expr(value, t.as_ref())?;
                    if let Some(ty) = t {
                        e = self.convert(e, &ty, value.span)?
                    }
                    // Destructuring projects one bound product. Check the
                    // complete RHS before a shadowing name enters scope.
                    let (binder, var) = self.variable(self.ty(e).clone())?;
                    self.facts.insert(var, self.alias(e));
                    self.pattern(pattern, var, value.span)?;
                    prefix.push(Prefix::Let(binder, e));
                }
                Statement::Guard {
                    condition,
                    otherwise,
                } => {
                    let c = self.expr(condition, Some(&BOOL))?;
                    self.convert(c, &BOOL, condition.span)?;
                    let alt = match otherwise {
                        Some(x) => Some(self.expr(x, hint)?),
                        None if exit == Exit::Sample => Some(self.zero(&COLOR)?),
                        None if exit == Exit::Reduction => None,
                        None => {
                            return Err(error(condition.span, "This guard requires an else value"));
                        }
                    };
                    prefix.push(Prefix::Guard(c, alt));
                    self.refine(condition, true);
                }
            }
        }
        let mut result = self.tail(&b.result, exit, hint)?;
        let mut t = match self.ty(result) {
            Type::Opt(inner) if exit == Exit::Reduction => *inner.clone(),
            ty => ty.clone(),
        };
        for statement in &prefix {
            if let Prefix::Guard(_, Some(e)) = statement {
                t = common(&t, self.ty(*e), b.span)?
            }
        }
        let ty = if exit == Exit::Reduction {
            Type::Opt(Box::new(t.clone()))
        } else {
            t.clone()
        };
        result = self.convert(result, &ty, b.result.span)?;
        for statement in prefix.into_iter().rev() {
            result = match statement {
                Prefix::Let(binder, rhs) => self.node(Op::Let(binder), [rhs, result])?,
                Prefix::Guard(test, other) => {
                    let alternative = if let Some(e) = other {
                        let y = self.convert(e, &t, b.span)?;
                        if exit == Exit::Reduction {
                            self.node(Op::Keep, [y])?
                        } else {
                            y
                        }
                    } else {
                        self.node(Op::Skip(t.clone()), [])?
                    };
                    self.node(Op::If, [test, result, alternative])?
                }
            };
        }
        self.scope.locals = locals;
        self.scope.present = present;
        Ok(result)
    }
    pub(super) fn expr(&mut self, e: &Expr, hint: Option<&Type>) -> Result<E> {
        self.span = e.span;
        let result = self.expression(e, hint)?;
        self.expressions.insert(e.span, result);
        self.span = e.span;
        Ok(result)
    }
    fn expression(&mut self, e: &Expr, hint: Option<&Type>) -> Result<E> {
        let span = e.span;
        match &e.kind {
            K::Error => Err(error(span, "Expected an expression")),
            K::Name(n) => self.read(n, hint),
            K::Member(base, member) => {
                let K::Name(n) = &base.kind else {
                    return Err(error(span, "Expected a context name"));
                };
                self.read(
                    &Name {
                        text: format!("{}.{}", n.text, member.text),
                        span,
                    },
                    hint,
                )
            }
            K::Int(i) => self.int(*i),
            K::Bool(x) => self.boolean(*x),
            K::Float(x) => self.float(*x),
            K::Color(c) => self.scalar(Scalar::Color(Color(
                c.map(|x| Number::new(x as f32 / 255.)),
            ))),
            K::Text(t) => self.node(Op::Literal(Literal::Text(t.clone())), []),
            K::Block(b) => self.block(b, Exit::Value, hint),
            K::Tuple(items) => {
                let mut operands = vec![];
                for (i, item) in items.iter().enumerate() {
                    let t = if let Some(Type::Product(ts)) = hint {
                        ts.get(i)
                    } else {
                        None
                    };
                    operands.push(self.expr(item, t)?)
                }
                self.node(Op::Tuple, operands)
            }
            K::Array(items) => self.literal_array(items, hint.and_then(array_item), span),
            K::Index(x, j) => self.index(x, j, span),
            K::Project(x, i) => {
                let v = self.expr(x, None)?;
                if array_item(self.ty(v)).is_some() {
                    return Err(error(span, "Index an array with brackets"));
                }
                self.project(v, *i)
                    .map_err(|_| error(span, "Tuple projection out of bounds"))
            }
            K::Call(n, args) => self.call(n, args),
            K::Unary(op, x) => {
                let v = self.expr(x, None)?;
                self.unary(
                    match op {
                        syntax::Unary::Neg => P::Neg,
                        syntax::Unary::Not => P::Not,
                    },
                    v,
                    span,
                )
            }
            K::Binary(op, x, y) => {
                let (a, b) = if matches!(&x.kind,K::Name(n) if n.text.starts_with(char::is_uppercase) && builtins::context(&n.text).is_none())
                {
                    let b = self.expr(y, None)?;
                    let t = self.ty(b).clone();
                    (self.expr(x, Some(&t))?, b)
                } else {
                    let a = self.expr(x, None)?;
                    let t = self.ty(a).clone();
                    let present = self.scope.present.clone();
                    if *op == syntax::Binary::And {
                        self.refine(x, true)
                    }
                    let b = self.expr(y, Some(&t))?;
                    self.scope.present = present;
                    (a, b)
                };
                self.binary(*op, a, b, span)
            }
            K::If(..) | K::Match(..) => self.tail(e, Exit::Value, hint),
            K::Reduce(r) => self.reduce(r, span),
            K::Scan(s) => self.scan(s, span),
        }
    }
    // Only a tail block inherits the exit of the enclosing sample or
    // reduction. A guarded reduction arm returns Skip all the way to its fold.
    fn tail(&mut self, e: &Expr, exit: Exit, hint: Option<&Type>) -> Result<E> {
        let span = e.span;
        let value = match &e.kind {
            K::Block(b) => self.block(b, exit, hint),
            K::If(cond, yes, no) => {
                let c = self.expr(cond, Some(&BOOL))?;
                self.convert(c, &BOOL, cond.span)?;
                let saved = self.scope.present.clone();
                self.refine(cond, true);
                let a = self.block(yes, exit, hint)?;
                self.scope.present = saved.clone();
                self.refine(cond, false);
                let t = self.ty(a).clone();
                let b = self.tail(no, exit, hint.or(Some(&t)))?;
                self.scope.present = saved;
                let ty = common(&t, self.ty(b), span)?;
                let left = self.convert(a, &ty, yes.span)?;
                let right = self.convert(b, &ty, no.span)?;
                self.node(Op::If, [c, left, right])
            }
            K::Match(v, arms) => self.match_value(v, arms, hint, exit),

            _ => {
                let value = self.expr(e, hint)?;
                if exit == Exit::Reduction {
                    self.node(Op::Keep, [value])
                } else {
                    Ok(value)
                }
            }
        }?;
        self.expressions.insert(span, value);
        Ok(value)
    }
    fn call(&mut self, n: &Name, args: &[Expr]) -> Result<E> {
        if builtins::lookup(&n.text)
            .is_some_and(|b| b.signatures[0].lowering == builtins::Lowering::Integral)
        {
            if let [arg] = args
                && let K::Name(x) = &arg.kind
                && let Some(&(j, integral)) = self.scope.integrals.get(&x.text)
                && let Some(&(site, e)) = self.scope.locals.get(&x.text)
                && self.facts[&e].parameter == Some(j)
            {
                self.references.insert(x.span, site);
                return Ok(integral);
            }
            return Err(error(n.span, "integral expects a float parameter"));
        }
        if let Some(&i) = self.names.get(&n.text) {
            let h = self.helper(i, n)?;
            self.references
                .insert(n.span, self.doc.declarations[i].name.span);
            if args.len() != h.arguments.len() {
                return Err(error(
                    n.span,
                    format!("Expected {} arguments", h.arguments.len()),
                ));
            }
            let mut values = vec![];
            for (arg, ty) in args.iter().zip(&h.arguments) {
                let e = self.expr(arg, Some(ty))?;
                values.push(self.convert(e, ty, arg.span)?)
            }
            for obligation in h.obligations {
                let j = obligation.parameter;
                self.require(values[j], obligation.requirement, args[j].span)?;
            }
            let mut f = h.result;
            f.instantiate(&values, &self.facts);
            let tuple = self.node(Op::Tuple, values)?;
            let value = self.node(Op::Apply, [h.root, tuple])?;
            self.facts.insert(value, f);
            return Ok(value);
        }
        let values = args
            .iter()
            .map(|x| self.expr(x, None))
            .collect::<Result<_>>()?;
        self.builtin(n, values)
    }
}

impl Checker<'_> {
    fn index(&mut self, x: &Expr, j: &Expr, span: Span) -> Result<E> {
        let signal = if let K::Name(n) = &x.kind {
            self.input(n)
        } else {
            None
        };
        let mut k = self.expr(j, None)?;
        if let Some(s) = signal {
            let coord = self.convert(k, &INT, j.span)?;
            return self.sample_input(s, coord);
        }
        let object = self.expr(x, None)?;
        let ty = self.ty(object).clone();
        if matches!(
            ty,
            Type::Resource(ResourceKind::Curve | ResourceKind::Gradient)
        ) {
            k = self.convert(k, &FLOAT, j.span)?;
            let o = if ty == Type::Resource(ResourceKind::Curve) {
                Observation::CurveAt
            } else {
                Observation::GradientAt
            };
            return self.node(Op::Observe(o), [object, k]);
        }
        if self.ty(k) == &FLOAT {
            let f = self.prim(P::Floor, [k])?;
            k = self.prim(P::Int, [f])?;
        } else {
            self.convert(k, &INT, j.span)?;
        }
        if ty == Type::Text {
            return self.node(Op::Observe(Observation::TextAt), [object, k]);
        }
        let t = array_item(&ty)
            .ok_or_else(|| error(span, "Expected an array, text, curve, gradient or signal"))?;
        let field = self.project(object, 0)?;
        let empty = self.zero(t)?;
        self.node(Op::At, [field, k, empty])
    }
    fn literal_array(&mut self, items: &[Expr], hint: Option<&Type>, span: Span) -> Result<E> {
        let Some(first) = items.first() else {
            return Err(error(span, "An array literal requires an item"));
        };
        let mut target = hint.cloned();
        if target.is_none()
            && matches!(&first.kind,K::Name(n) if n.text.starts_with(char::is_uppercase)&&builtins::context(&n.text).is_none())
        {
            let names:Vec<_>=self.doc.declarations.iter().filter(|d|matches!(&d.kind,Decl::Enum(v) if items.iter().all(|e|matches!(&e.kind,K::Name(n) if v.iter().any(|case|case.name.text==n.text&&case.fields.is_empty()))))).map(|d|&d.name).collect();
            let [n] = names.as_slice() else {
                return Err(error(
                    span,
                    "Array options must identify exactly one named enum",
                ));
            };
            target = Some(Type::Enum(self.named_enum(n)?))
        }
        let mut values = vec![];
        for e in items {
            let value = self.expr(e, target.as_ref())?;
            let ty = self.ty(value);
            if !matches!(ty, Type::Scalar(_) | Type::Enum(_)) {
                return Err(error(e.span, "Expected a scalar array item"));
            }
            target = Some(if let Some(t) = target {
                common(&t, ty, e.span)?
            } else {
                ty.clone()
            });
            values.push(value)
        }
        let t = target.unwrap();
        let zero = self.int(0)?;
        let count = self.int(items.len() as i32)?;
        let (index, i) = self.variable(INT)?;
        let mut select = self.convert(values.pop().unwrap(), &t, span)?;
        for (k, value) in values.into_iter().enumerate().rev() {
            let at = self.int(k as i32)?;
            let test = self.prim(P::Equal, [i, at])?;
            let arm = self.convert(value, &t, items[k].span)?;
            select = self.node(Op::If, [test, arm, select])?;
        }
        let field = self.node(Op::Tabulate(Domain::Range, index), [zero, count, select])?;
        self.node(Op::Tuple, [field, count])
    }
    fn match_value(
        &mut self,
        v: &Expr,
        arms: &[syntax::Arm],
        hint: Option<&Type>,
        exit: Exit,
    ) -> Result<E> {
        let e = self.expr(v, None)?;
        let Type::Enum(id) = *self.ty(e) else {
            return Err(error(v.span, "Expected an enum to match"));
        };
        let direct = matches!(&v.kind,K::Name(n) if self.scope.locals.get(&n.text).is_some_and(|(span,_)|self.scope.parameters.contains(span)));
        let mut seen = BTreeSet::new();
        let mut cases = vec![];
        let mut otherwise = None;
        let mut result: Option<Type> = None;
        for arm in arms {
            let name = &arm.option;
            let saved = self.scope.locals.clone();
            let case = if name.text == "_" {
                if otherwise.is_some() || !arm.fields.is_empty() {
                    return Err(error(name.span, "Invalid or duplicate wildcard"));
                }
                None
            } else {
                let tag = self.option(id, name)?;
                if !seen.insert(tag) {
                    return Err(error(name.span, "Duplicate match arm"));
                }
                let fields = self.variants[&id][tag].fields.clone();
                let payload = self.node(Op::Payload(tag), [e])?;
                let (binder, tuple) =
                    self.variable(Type::Product(fields.iter().map(|p| p.ty.clone()).collect()))?;
                let mut bindings = BTreeSet::new();
                for field in &arm.fields {
                    if !direct {
                        return Err(error(
                            field.span,
                            "Fields require a match on the original parameter",
                        ));
                    }
                    let i = fields
                        .iter()
                        .position(|f| f.name.text == field.text)
                        .ok_or_else(|| error(field.span, "Unknown option field"))?;
                    if !bindings.insert(i) {
                        return Err(error(field.span, "Duplicate field binding"));
                    }
                    let x = self.project(tuple, i)?;
                    self.bind(field, x)?;
                    self.references.insert(field.span, fields[i].name.span);
                }
                Some((payload, binder))
            };
            let x = self.tail(&arm.value, exit, hint.or(result.as_ref()))?;
            self.scope.locals = saved;
            let ty = self.ty(x);
            result = Some(if let Some(t) = result {
                common(&t, ty, arm.value.span)?
            } else {
                ty.clone()
            });
            if let Some((p, b)) = case {
                cases.push((p, b, x))
            } else {
                otherwise = Some((name.span, x))
            }
        }
        let complete = seen.len() == self.variants[&id].len();
        if let Some((span, _)) = otherwise
            && complete
        {
            return Err(error(span, "Wildcard covers no options"));
        }
        if !complete && otherwise.is_none() {
            return Err(error(v.span, "Missing option in match"));
        }
        let t = result.ok_or_else(|| error(v.span, "Empty match"))?;
        let mut value = if let Some((_, x)) = otherwise {
            self.convert(x, &t, v.span)?
        } else {
            self.zero(&t)?
        };
        for (payload, binder, x) in cases.into_iter().rev() {
            let arm = self.convert(x, &t, v.span)?;
            value = self.node(Op::CaseOpt(binder), [payload, value, arm])?;
        }
        Ok(value)
    }
}
