//! Resolve a complete call before inserting any conversions. All the
//! intermediate arithmetic, including each point coordinate, is checked IR.
use super::*;
use builtins::{Builtin, Lowering, Signature, Ty};

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum Fit {
    Exact,
    Widen,
    Floor,
}

fn argument(ty: &Type, wanted: Ty) -> Option<Fit> {
    match (ty, wanted) {
        (t, Ty::Array) if array_item(t).is_some() => Some(Fit::Exact),
        (Type::Product(fields), Ty::Point) if fields.len() >= 2 => {
            fields.iter().try_fold(Fit::Exact, |cost, f| {
                Some(cost.max(argument(f, Ty::Float)?))
            })
        }
        (&INT, Ty::Float) => Some(Fit::Widen),
        (&FLOAT, Ty::Int) => Some(Fit::Floor),
        (t, w) if *t == w.ir()? => Some(Fit::Exact),
        _ => None,
    }
}

impl Checker<'_> {
    pub(super) fn builtin(&mut self, name: &Name, args: Vec<E>) -> Result<E> {
        let Some(b) = builtins::lookup(&name.text) else {
            return Err(error(
                name.span,
                format!("Unknown function `{}`", name.text),
            ));
        };
        if !b.signatures.iter().any(|s| s.accepts_arity(args.len())) {
            let noun = if b
                .signatures
                .iter()
                .all(|s| !s.variadic && s.parameters.len() == 1)
            {
                "argument"
            } else {
                "arguments"
            };
            let expected = b
                .signatures
                .iter()
                .map(|s| {
                    let n = s.parameters.len();
                    if s.variadic {
                        format!("{n} or more")
                    } else {
                        n.to_string()
                    }
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(" or ");
            return Err(error(
                name.span,
                format!(
                    "Expected {expected} {noun} for `{}`, got {}",
                    b.name,
                    args.len()
                ),
            ));
        }
        self.apply_builtin(b, args, name.span)
    }

    fn apply_builtin(&mut self, b: &Builtin, args: Vec<E>, span: Span) -> Result<E> {
        let mut chosen = None;
        for sig in b.signatures.iter().filter(|s| s.accepts_arity(args.len())) {
            let fit = args
                .iter()
                .enumerate()
                .try_fold(Fit::Exact, |cost, (i, &x)| {
                    Some(cost.max(argument(self.ty(x), sig.parameter(i)?.ty)?))
                });
            if let Some(rank) = fit
                && chosen.is_none_or(|(cost, _)| rank < cost)
            {
                chosen = Some((rank, sig));
            }
        }
        if let Some((_, sig)) = chosen {
            return self.lower_builtin(sig, args, span);
        }

        // Lift number operations through tuples, recursively resolving each
        // coordinate. Arrays also use a product in IR but are a single value.
        if b.signatures.iter().all(|s| {
            matches!(
                s.lowering,
                Lowering::Primitive(_)
                    | Lowering::Identity
                    | Lowering::ClampUnit
                    | Lowering::PowInt
                    | Lowering::IsNan
            )
        }) {
            let mut size = None;
            for &arg in &args {
                let ty = self.ty(arg);
                if let Type::Product(fields) = ty
                    && array_item(ty).is_none()
                {
                    let n = fields.len();
                    if size.replace(n).is_some_and(|old| old != n) {
                        return Err(error(
                            span,
                            format!("Tuple lengths must agree in `{}`", b.name),
                        ));
                    }
                }
            }
            if let Some(n) = size {
                let mut result = Vec::with_capacity(n);
                for i in 0..n {
                    let mut operands = Vec::with_capacity(args.len());
                    for &arg in &args {
                        let ty = self.ty(arg);
                        operands.push(
                            if matches!(ty, Type::Product(_)) && array_item(ty).is_none() {
                                self.project(arg, i)?
                            } else {
                                arg
                            },
                        );
                    }
                    result.push(self.apply_builtin(b, operands, span)?);
                }
                return self.node(Op::Tuple, result);
            }
        }
        let signatures = b
            .signatures
            .iter()
            .filter(|s| s.accepts_arity(args.len()))
            .map(|sig| sig.render(b.name))
            .collect::<Vec<_>>()
            .join(" or ");
        Err(error(span, format!("Arguments do not match {signatures}")))
    }

    fn lower_builtin(&mut self, sig: &Signature, mut args: Vec<E>, span: Span) -> Result<E> {
        for (i, x) in args.iter_mut().enumerate() {
            if let Some(ty) = sig.parameter(i).expect("selected arity").ty.ir() {
                *x = self.convert(*x, &ty, span)?;
            }
        }
        match sig.lowering {
            Lowering::Primitive(p) => {
                if sig.variadic {
                    args[1..]
                        .iter()
                        .try_fold(args[0], |x, &y| self.prim(p, [x, y]))
                } else {
                    self.prim(p, args)
                }
            }
            Lowering::Observe(o) => {
                match o {
                    Observation::AudioLevel | Observation::AudioBand | Observation::AudioWave => {
                        self.audio_settings(o, &args, span)?
                    }
                    Observation::MarkText | Observation::ImageColor => {
                        self.uniform(args[1], span)?
                    }
                    Observation::NumberText | Observation::Concat => {
                        for &x in &args {
                            self.uniform(x, span)?;
                        }
                    }
                    _ => {}
                }
                if sig.variadic {
                    args[1..]
                        .iter()
                        .try_fold(args[0], |x, &y| self.node(Op::Observe(o), [x, y]))
                } else {
                    self.node(Op::Observe(o), args)
                }
            }
            Lowering::Identity => Ok(args[0]),
            Lowering::ClampUnit => {
                let lo = self.float(0.)?;
                let hi = self.float(1.)?;
                self.prim(P::Clamp, [args[0], lo, hi])
            }
            Lowering::PowInt => {
                let exponent = self.prim(P::Float, [args[1]])?;
                self.prim(P::Pow, [args[0], exponent])
            }
            Lowering::IsNan => {
                let present = self.prim(P::Present, [args[0]])?;
                self.prim(P::Not, [present])
            }
            Lowering::ArrayLength => self.project(args[0], 1),
            Lowering::Integral => Err(error(span, "integral requires a float parameter name")),
            op @ (Lowering::Length
            | Lowering::Distance
            | Lowering::Dot
            | Lowering::Normalize
            | Lowering::Rotate) => self.point_builtin(op, &args, span),
        }
    }

    fn coordinates(&mut self, point: E, span: Span) -> Result<Vec<E>> {
        let Type::Product(fields) = self.ty(point) else {
            unreachable!("point signature")
        };
        (0..fields.len())
            .map(|i| {
                let x = self.project(point, i)?;
                self.convert(x, &FLOAT, span)
            })
            .collect()
    }

    fn point_builtin(&mut self, op: Lowering, args: &[E], span: Span) -> Result<E> {
        let a = self.coordinates(args[0], span)?;
        if op == Lowering::Rotate {
            let &[x, y] = a.as_slice() else {
                return Err(error(span, "rotate requires a two-dimensional point"));
            };
            let c = self.prim(P::Cos, [args[1]])?;
            let s = self.prim(P::Sin, [args[1]])?;
            let xc = self.prim(P::Mul, [x, c])?;
            let ys = self.prim(P::Mul, [y, s])?;
            let xs = self.prim(P::Mul, [x, s])?;
            let yc = self.prim(P::Mul, [y, c])?;
            let u = self.prim(P::Sub, [xc, ys])?;
            let v = self.prim(P::Add, [xs, yc])?;
            return self.node(Op::Tuple, [u, v]);
        }
        let b = if args.len() == 2 {
            self.coordinates(args[1], span)?
        } else {
            a.clone()
        };
        if a.len() != b.len() {
            return Err(error(span, "Both points must have the same dimension"));
        }
        let mut sum = None;
        for (&x, y) in a.iter().zip(b) {
            let term = if op == Lowering::Distance {
                let delta = self.prim(P::Sub, [x, y])?;
                self.prim(P::Mul, [delta, delta])?
            } else {
                self.prim(P::Mul, [x, y])?
            };
            sum = Some(match sum {
                None => term,
                Some(z) => self.prim(P::Add, [z, term])?,
            });
        }
        let sum = sum.expect("non-empty point");
        if op == Lowering::Dot {
            return Ok(sum);
        }
        let length = self.prim(P::Sqrt, [sum])?;
        if op == Lowering::Normalize {
            let unit = a
                .into_iter()
                .map(|x| self.prim(P::Div, [x, length]))
                .collect::<Result<Vec<_>>>()?;
            self.node(Op::Tuple, unit)
        } else {
            Ok(length)
        }
    }
}
