use super::*;
use syntax::Binary as B;

pub(super) fn common(a: &Type, b: &Type, span: Span) -> Result<Type> {
    if a == b {
        return Ok(a.clone());
    }
    match (a, b) {
        (Type::Opt(x), Type::Opt(y)) => Ok(Type::Opt(Box::new(common(x, y, span)?))),
        (&INT, &FLOAT) | (&FLOAT, &INT) => Ok(FLOAT),
        (Type::Product(x), Type::Product(y)) if x.len() == y.len() => Ok(Type::Product(
            x.iter()
                .zip(y)
                .map(|(s, t)| common(s, t, span))
                .collect::<Result<_>>()?,
        )),
        _ => Err(error(
            span,
            format!("Incompatible branches {a:?} and {b:?}"),
        )),
    }
}
impl Checker<'_> {
    pub(super) fn convert(&mut self, e: E, wanted: &Type, span: Span) -> Result<E> {
        if self.ty(e) == wanted {
            return Ok(e);
        }
        match (self.ty(e), wanted) {
            (Type::Opt(x), Type::Opt(y)) => {
                let (b, v) = self.variable(*x.clone())?;
                let val = self.convert(v, y, span)?;
                let some = self.node(Op::Keep, [val])?;
                let none = self.node(Op::Skip(*y.clone()), [])?;
                self.node(Op::CaseOpt(b), [e, none, some])
            }
            (&INT, &FLOAT) => self.prim(P::Float, [e]),
            (&FLOAT, &INT) => {
                self.require(e, Requirement::Present, span)?;
                let v = self.prim(P::Floor, [e])?;
                self.prim(P::Int, [v])
            }
            (Type::Product(a), Type::Product(b)) if a.len() == b.len() => {
                let mut items = vec![];
                for (i, t) in b.iter().enumerate() {
                    let x = self.project(e, i)?;
                    items.push(self.convert(x, t, span)?)
                }
                self.node(Op::Tuple, items)
            }
            (from, _) => Err(error(span, format!("Expected {wanted:?}, found {from:?}"))),
        }
    }
    pub(super) fn zero(&mut self, t: &Type) -> Result<E> {
        match t {
            Type::Opt(t) => self.node(Op::Skip(*t.clone()), []),
            &INT => self.int(0),
            &FLOAT => self.float(0.),
            &BOOL => self.boolean(false),
            &COLOR => self.scalar(Scalar::Color(Color::BLACK)),
            Type::Text => self.node(Op::Literal(Literal::Text(String::new())), []),
            Type::Product(items) => {
                let values = items
                    .iter()
                    .map(|t| self.zero(t))
                    .collect::<Result<Vec<_>>>()?;
                self.node(Op::Tuple, values)
            }
            Type::Enum(id) => self.variant(*id, 0),
            Type::Resource(kind) => {
                let id = self.b.resource(*kind);
                self.node(Op::Literal(Literal::Resource(id)), [])
            }
            _ => Err(error(self.span, "This type has no default value")),
        }
    }
    pub(super) fn variant(&mut self, id: EnumId, k: usize) -> Result<E> {
        let mut args = vec![];
        for field in self.variants[&id][k].fields.clone() {
            args.push(match field.default {
                Some(DefaultValue::Scalar(v)) => self.scalar(v)?,
                Some(DefaultValue::Option(i)) => {
                    let Type::Enum(tag) = field.ty else {
                        unreachable!()
                    };
                    self.variant(tag, i)?
                }
                _ => return Err(error(field.name.span, "Missing field default")),
            })
        }
        self.node(Op::Variant(id, k), args)
    }
    fn tag(&mut self, e: E, id: EnumId) -> Result<E> {
        let mut result = self.int(0)?;
        for i in 1..self.variants[&id].len() {
            let payload = self.node(Op::Payload(i), [e])?;
            let Type::Opt(t) = self.ty(payload).clone() else {
                unreachable!()
            };
            let b = self.binder(*t)?;
            let v = self.int(i as i32)?;
            result = self.node(Op::CaseOpt(b), [payload, result, v])?;
        }
        Ok(result)
    }
    pub(super) fn unary(&mut self, op: P, e: E, span: Span) -> Result<E> {
        if let Type::Product(items) = self.ty(e) {
            let mut out = vec![];
            for i in 0..items.len() {
                let x = self.project(e, i)?;
                out.push(self.unary(op, x, span)?)
            }
            return self.node(Op::Tuple, out);
        }
        self.prim(op, [e])
            .map_err(|_| error(span, "Invalid unary operand"))
    }
    pub(super) fn binary(&mut self, op: B, mut a: E, mut b: E, span: Span) -> Result<E> {
        if op == B::NotEqual {
            let eq = self.binary(B::Equal, a, b, span)?;
            return self.prim(P::Not, [eq]);
        }
        let (x, y) = (self.ty(a).clone(), self.ty(b).clone());
        let arity = |ty: &Type| {
            if let Type::Product(v) = ty {
                Some(v.len())
            } else {
                None
            }
        };
        let (left, right) = (arity(&x), arity(&y));
        if let Some(n) = left.or(right) {
            if matches!(
                op,
                B::And | B::Or | B::Less | B::Greater | B::LessEqual | B::GreaterEqual
            ) || left.is_some() && right.is_some() && left != right
                || op == B::Equal && left != right
                || array_item(&x).is_some()
                || array_item(&y).is_some()
            {
                return Err(error(span, "Incompatible tuple operation"));
            }
            let mut items = vec![];
            for i in 0..n {
                let u = if left.is_some() {
                    self.project(a, i)?
                } else {
                    a
                };
                let v = if right.is_some() {
                    self.project(b, i)?
                } else {
                    b
                };
                items.push(self.binary(op, u, v, span)?);
            }
            if op == B::Equal {
                let mut all = self.boolean(true)?;
                let no = self.boolean(false)?;
                for x in items {
                    all = self.node(Op::If, [all, x, no])?
                }
                return Ok(all);
            }
            return self.node(Op::Tuple, items);
        }
        if let Type::Enum(id) = x
            && y == x
            && op == B::Equal
        {
            let l = self.tag(a, id)?;
            let r = self.tag(b, id)?;
            return self.prim(P::Equal, [l, r]);
        }
        if matches!(op, B::And | B::Or) {
            self.convert(a, &BOOL, span)?;
            self.convert(b, &BOOL, span)?;
            let literal = self.boolean(op == B::Or)?;
            return self.node(
                Op::If,
                if op == B::Or {
                    [a, literal, b]
                } else {
                    [a, b, literal]
                },
            );
        }
        if x == INT && (y == FLOAT || y == COLOR || matches!(op, B::Div | B::Pow)) {
            a = self.convert(a, &FLOAT, span)?
        }
        if y == INT && (x == FLOAT || x == COLOR || matches!(op, B::Div | B::Pow)) {
            b = self.convert(b, &FLOAT, span)?
        }
        if matches!(op, B::Greater | B::GreaterEqual) || op == B::Mul && y == COLOR && x != COLOR {
            std::mem::swap(&mut a, &mut b)
        }
        let p = match op {
            B::Add => P::Add,
            B::Sub => P::Sub,
            B::Mul => P::Mul,
            B::Div => P::Div,
            B::FloorDiv => P::FloorDiv,
            B::Rem => P::Rem,
            B::Pow => P::Pow,
            B::Equal => P::Equal,
            B::Less | B::Greater => P::Less,
            B::LessEqual | B::GreaterEqual => P::LessEqual,
            _ => unreachable!(),
        };
        self.prim(p, [a, b])
            .map_err(|_| error(span, format!("Cannot apply {op:?} to {x:?} and {y:?}")))
    }
    pub(super) fn require(&mut self, e: E, req: Requirement, span: Span) -> Result<()> {
        let f = &self.facts[&e];
        match req {
            Requirement::TableInput if f.pixel || f.signal || f.index || f.reduction || f.light => {
                return Err(error(
                    span,
                    "A table cannot depend on pixels, inputs or other reductions",
                ));
            }
            Requirement::Uniform if f.pixel || f.signal || f.index || f.light => {
                return Err(error(span, "Expected a value independent of the pixel"));
            }
            Requirement::Present if self.scope.present.contains(&self.origin(e)) => return Ok(()),
            Requirement::Present if f.missing => {
                return Err(error(
                    span,
                    "Possibly missing number. Guard with is_present or use value_or",
                ));
            }
            Requirement::FixedAudioSetting | Requirement::Bands | Requirement::NonNegative => {
                if let Some(v) = f.constant {
                    if req == Requirement::Bands && !matches!(v, Scalar::Int(1..=128)) {
                        return Err(error(span, "Expected 1 to 128 bands"));
                    }
                    if req == Requirement::NonNegative
                        && !matches!(v,Scalar::Float(n) if n.get().is_some_and(|x|x>=0.))
                    {
                        return Err(error(span, "Expected a nonnegative audio time"));
                    }
                } else if let Some(parameter) = f.parameter {
                    self.scope.obligations.push(Obligation {
                        parameter,
                        requirement: req,
                        span,
                    })
                } else {
                    return Err(error(
                        span,
                        "Audio settings must be numbers or fixed parameters",
                    ));
                }
                return Ok(());
            }
            _ => {}
        }
        let inputs = if req == Requirement::Present {
            &f.presence_inputs
        } else {
            &f.formals
        };
        for &parameter in inputs {
            self.scope.obligations.push(Obligation {
                parameter,
                requirement: req.clone(),
                span,
            });
        }
        Ok(())
    }
    pub(super) fn uniform(&mut self, e: E, span: Span) -> Result<()> {
        self.require(e, Requirement::Uniform, span)
    }
    pub(super) fn audio_settings(&mut self, op: Observation, args: &[E], span: Span) -> Result<()> {
        use Requirement::{Bands, FixedAudioSetting as Fixed, NonNegative as Positive};
        let checks: &[(usize, Requirement)] = match op {
            Observation::AudioLevel => &[(1, Fixed), (2, Fixed), (3, Positive), (4, Positive)],
            Observation::AudioBand => &[(1, Bands), (3, Positive), (4, Positive)],
            _ => &[],
        };
        for (i, req) in checks {
            self.require(args[*i], req.clone(), span)?
        }
        Ok(())
    }
}
