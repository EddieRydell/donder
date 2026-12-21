use super::*;
pub(super) fn range(p: &Parameter) -> (f32, f32) {
    match p.range {
        Some((S::Float(a), S::Float(b))) => (a.get().unwrap(), b.get().unwrap()),
        Some((S::Int(a), S::Int(b))) => (a as f32, b as f32),
        _ => (0., 1.),
    }
}
pub(super) fn map((lo, hi): (f32, f32), v: f32) -> N {
    N::new(lo + (hi - lo) * v)
}
type Points = Vec<(N, N)>;
/// Place all windows on one normalized axis. Its end points use exactly
/// the clock conversion used for the moving origin at observation time.
fn timeline(windows: Vec<ir::Window>) -> Build<ir::DrivenCurve> {
    let first = windows.first().ok_or_else(invalid)?.start;
    let last = windows.last().ok_or_else(invalid)?;
    let end = last.start.checked_add(last.duration).ok_or_else(invalid)?;
    let duration = Tick(
        end.0
            .checked_sub(first.0)
            .filter(|n| *n > 0)
            .ok_or_else(invalid)?,
    );
    let position = |tick: Tick| tick.seconds_since(first) / duration.seconds();
    let mut points: Points = Vec::new();
    for window in windows {
        let start = position(window.start);
        let end = position(
            window
                .start
                .checked_add(window.duration)
                .ok_or_else(invalid)?,
        );
        let bounds = (
            window.low.get().ok_or_else(invalid)?,
            window.high.get().ok_or_else(invalid)?,
        );
        // A gap holds the preceding value. Equal positions on either side
        // of a jump preserve its left limit and its value at the boundary.
        if let Some(&(x, y)) = points.last()
            && x != N::new(start)
        {
            points.push((N::new(start), y));
        }
        let first_y = window.points.first().ok_or_else(invalid)?.1;
        let last_y = window.points.last().ok_or_else(invalid)?.1;
        let samples = std::iter::once((N::ZERO, first_y))
            .chain(window.points)
            .chain(std::iter::once((N::new(1.), last_y)));
        for (x, y) in samples {
            let t = x.get().ok_or_else(invalid)?;
            let x = if t == 1. {
                end
            } else {
                (start + (end - start) * t).min(end)
            };
            let knot = (N::new(x), map(bounds, y.get().ok_or_else(invalid)?));
            if points.last() != Some(&knot) {
                points.push(knot);
            }
        }
    }
    Ok(ir::DrivenCurve::Timeline {
        start: first,
        duration,
        points,
    })
}
fn normalized(points: &[(f32, f32)]) -> Points {
    points
        .iter()
        .map(|&(x, y)| (N::new(x), N::new(y)))
        .collect()
}
fn lookup<'a>(p: &'a Parameter, overrides: &'a d::Params) -> Build<&'a V> {
    overrides
        .iter()
        .find(|(n, _)| *n == p.name)
        .map(|(_, v)| v)
        .or(p.default.as_ref())
        .ok_or_else(invalid)
}
/// Scoped to one assembly. Intern resolved literals before introducing a
/// fresh binder for a parameter array. Sharing a Tabulate expression only
/// shares its syntax. Each use still evaluates it in its own clip invocation.
#[derive(Default)]
pub(super) struct Constants {
    terms: BTreeMap<ir::Term<E>, E>,
    arrays: BTreeMap<(Type, Vec<E>), E>,
}
impl Constants {
    fn value(&mut self, b: &mut Builder, op: Op, children: impl Into<Box<[E]>>) -> Build<E> {
        debug_assert!(matches!(op, Op::Literal(_) | Op::Variant(..)));
        let key = ir::Term {
            op,
            children: children.into(),
        };
        if let Some(&value) = self.terms.get(&key) {
            return Ok(value);
        }
        let value = b.add(key.op.clone(), key.children.clone())?;
        self.terms.insert(key, value);
        Ok(value)
    }
    pub(super) fn scalar(&mut self, b: &mut Builder, v: S) -> Build<E> {
        self.value(b, Op::Literal(Literal::Scalar(v)), [])
    }
    fn array(&mut self, b: &mut Builder, item: &Type, items: Vec<E>) -> Build<E> {
        // Item type distinguishes empty arrays. Resource IDs include their
        // identity, so two resolved arrays cannot alias distinct assets.
        let key = (item.clone(), items);
        if let Some(&expr) = self.arrays.get(&key) {
            return Ok(expr);
        }
        let index = b.binder(Type::Scalar(K::Int))?;
        let i = b.add(Op::Var(index), [])?;
        let zero = self.scalar(b, S::Int(0))?;
        let count = self.scalar(b, S::Int(key.1.len() as i32))?;
        let mut values = key.1.iter().enumerate().rev();
        let mut select = if let Some((_, &last)) = values.next() {
            last
        } else {
            // Empty fields have no index. Their bodies still carry the element type.
            match item {
                Type::Scalar(K::Int) => zero,
                Type::Scalar(K::Bool) => self.scalar(b, S::Bool(false))?,
                Type::Scalar(K::Color) => self.scalar(b, S::Color(Color::BLACK))?,
                Type::Scalar(K::Float) => self.scalar(b, S::Float(N::ZERO))?,
                Type::Enum(id) => b.add(Op::Variant(*id, 0), [])?,
                Type::Resource(kind) => {
                    let r = b.resource(*kind);
                    b.add(Op::Literal(Literal::Resource(r)), [])?
                }
                _ => return Err(invalid()),
            }
        };
        for (k, &value) in values {
            let at = self.scalar(b, S::Int(k as i32))?;
            let test = b.add(Op::Prim(P::Equal), [i, at])?;
            select = b.add(Op::If, [test, value, select])?;
        }
        let field = b.add(
            Op::Tabulate(ir::Domain::Range, index),
            [zero, count, select],
        )?;
        let expr = b.add(Op::Tuple, [field, count])?;
        self.arrays.insert(key, expr);
        Ok(expr)
    }
}

impl<'a> Assembly<'a, '_> {
    pub(super) fn points(&mut self, c: &d::InlineCurve, t: Period) -> Build<Points> {
        Ok(match c {
            d::InlineCurve::Curve { points } => normalized(points),
            d::InlineCurve::AudioCurve { .. } => {
                normalized(&self.assets.follow(c, t.start, t.duration)?)
            }
        })
    }
    fn curve(&mut self, v: &V, t: Period, bounds: (f32, f32)) -> Build<Points> {
        let mut points = match v {
            V::Curve(c) => self.points(c, t)?,
            V::CurveRef(l) => match self.project.get(l.id)? {
                D::Curve(c) => normalized(&c.points),
                _ => return Err(invalid()),
            },
            _ => return Err(invalid()),
        };
        for (_, y) in &mut points {
            *y = map(bounds, y.get().ok_or_else(invalid)?)
        }
        Ok(points)
    }
    pub(super) fn apply(
        &mut self,
        site: Site<'a>,
        def: &'a Definition,
        params: &d::Params,
        inputs: Vec<E>,
        period: Period,
    ) -> Build<E> {
        let roots = match self.libraries.entry(Arc::as_ptr(&def.library)) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(self.builder.import(&def.library.ir)?)
            }
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
        };
        let function = roots[def.root];
        let Type::Function(t, _) = self.builder.ty(function)? else {
            return Err(invalid());
        };
        let Type::Product(types) = t.as_ref().clone() else {
            return Err(invalid());
        };
        let mut args = vec![];
        let mut integrals = BTreeMap::new();
        for (i, (p, ty)) in def.parameters.iter().zip(&types).enumerate() {
            let k = (site, p.name.0.as_str());
            let bounds = range(p);
            let v = lookup(p, params)?;
            let driver = if let Some(axis) = self.axes.get(&k) {
                Some(Driver::Axis(*axis))
            } else if let Some(mut w) = self.windows.remove(&k) {
                w.sort_by_key(|item| item.start);
                for item in &mut w {
                    item.low = map(bounds, item.low.get().ok_or_else(invalid)?);
                    item.high = map(bounds, item.high.get().ok_or_else(invalid)?);
                }
                Some(Driver::Timeline(w))
            } else if p.follows_curve(v) {
                Some(Driver::Local(self.curve(v, period, bounds)?))
            } else {
                None
            };
            let mut resource = None;
            let is_curve = *ty == Type::Resource(R::Curve);
            let value = match (driver, self.played.get(&k)) {
                (Some(Driver::Timeline(w)), _) if is_curve => {
                    self.asset(Resource::DrivenCurve(timeline(w)?))?
                }
                (Some(Driver::Axis(axis)), _) if is_curve => {
                    self.asset(Resource::DrivenCurve(ir::DrivenCurve::Axis(axis)))?
                }
                (Some(driver), _) => {
                    let r = self.asset(Resource::Automation(driver))?;
                    resource = Some(r);
                    let value = self.builder.add(Op::Observe(O::Automation), [r])?;
                    self.convert(ty, value)?
                }
                (None, Some(played)) if is_curve => {
                    self.asset(Resource::DrivenCurve(ir::DrivenCurve::Played {
                        pitch_class: matches!(played.from, d::PlayedQuantity::PitchClass),
                        low: map(bounds, played.window.0),
                        high: map(bounds, played.window.1),
                    }))?
                }
                (None, Some(played)) => {
                    let source = match played.from {
                        d::PlayedQuantity::Velocity => O::Velocity,
                        d::PlayedQuantity::PitchClass => O::PitchClass,
                    };
                    let (lo, hi) = played.window;
                    let x = self.builder.add(Op::Observe(source), [])?;
                    let a = self.scalar(S::Float(map(bounds, lo)))?;
                    let b = self.scalar(S::Float(map(bounds, hi)))?;
                    let y = self.builder.add(Op::Prim(P::Mix), [a, b, x])?;
                    self.convert(ty, y)?
                }
                (None, None) => self.literal(def, p, ty, v, period)?,
            };
            if def.integrals.contains(&i) {
                let area = if let Some(r) = resource {
                    self.builder.add(Op::Observe(O::Integral), [r])?
                } else {
                    let time = self.builder.add(Op::Observe(O::Time), [])?;
                    self.builder.add(Op::Prim(P::Mul), [value, time])?
                };
                integrals.insert(i, area);
            }
            args.push(value)
        }
        args.extend(inputs);
        args.extend(def.integrals.iter().map(|i| integrals[i]));
        let pack = self.builder.add(Op::Tuple, args)?;
        Ok(self.builder.add(Op::Apply, [function, pack])?)
    }
    fn convert(&mut self, ty: &Type, x: E) -> Build<E> {
        Ok(match ty {
            Type::Scalar(K::Float) => x,
            Type::Scalar(K::Bool) => {
                let half = self.float(0.5)?;
                self.builder.add(Op::Prim(P::LessEqual), [half, x])?
            }
            Type::Scalar(K::Int) => {
                let rounded = self.builder.add(Op::Prim(P::Round), [x])?;
                self.builder.add(Op::Prim(P::Int), [rounded])?
            }
            Type::Enum(id) => {
                let count = self.builder.variants(*id)?.len();
                let mut value = self.builder.add(Op::Variant(*id, count - 1), [])?;
                for i in (0..count - 1).rev() {
                    let bound = self.float((i + 1) as f32 / count as f32)?;
                    let before = self.builder.add(Op::Prim(P::Less), [x, bound])?;
                    let case = self.builder.add(Op::Variant(*id, i), [])?;
                    value = self.builder.add(Op::If, [before, case, value])?;
                }
                value
            }
            _ => return Err(invalid()),
        })
    }
    fn asset(&mut self, r: Resource) -> Build<E> {
        // Intern immutable samples in their final units. Two readings of
        // the same points can still have different clocks and coordinates.
        match r {
            Resource::Curve(points) => {
                if let Some(&e) = self.curves.get(&points) {
                    return Ok(e);
                }
                let e = self.resource(Resource::Curve(points.clone()))?;
                self.curves.insert(points, e);
                Ok(e)
            }
            Resource::Gradient(space, points) => {
                let key = (space, points);
                if let Some(&e) = self.gradients.get(&key) {
                    return Ok(e);
                }
                let e = self.resource(Resource::Gradient(space, key.1.clone()))?;
                self.gradients.insert(key, e);
                Ok(e)
            }
            r => self.resource(r),
        }
    }
    fn resource(&mut self, r: Resource) -> Build<E> {
        let id = self.builder.asset(r)?;
        Ok(self.builder.add(Op::Literal(Literal::Resource(id)), [])?)
    }
    fn gradient(&mut self, space: &d::GradientSpace, stops: &[(f32, d::Color)]) -> Build<E> {
        let space = match space {
            d::GradientSpace::LinearRgb => ir::Space::LinearRgb,
            d::GradientSpace::Hsv => ir::Space::Hsv,
            d::GradientSpace::Oklab => ir::Space::Oklab,
        };
        self.asset(Resource::Gradient(
            space,
            stops.iter().map(|&(x, c)| (N::new(x), color(c))).collect(),
        ))
    }

    fn literal(
        &mut self,
        def: &Definition,
        p: &Parameter,
        ty: &Type,
        v: &V,
        t: Period,
    ) -> Build<E> {
        match v {
            V::None => {
                let Type::Resource(kind) = ty else {
                    return Err(invalid());
                };
                if *kind == R::Marks {
                    return self.asset(Resource::Marks(vec![]));
                }
                let id = self.builder.resource(*kind);
                Ok(self.builder.add(Op::Literal(Literal::Resource(id)), [])?)
            }
            V::Integer(x) => self.scalar(S::Int(*x)),
            V::Float(x) => self.float(*x),
            V::Bool(x) => self.scalar(S::Bool(*x)),
            V::Color(c) => self.scalar(S::Color(color(*c))),
            V::Text(s) => {
                self.constants
                    .value(&mut self.builder, Op::Literal(Literal::Text(s.clone())), [])
            }
            V::Option(n, fields) => {
                let Type::Enum(id) = ty else {
                    return Err(invalid());
                };
                let (i, case) = def
                    .variants(&p.ty)
                    .and_then(|cases| cases.iter().enumerate().find(|(_, c)| &c.name == n))
                    .ok_or_else(invalid)?;
                let types = self.builder.variants(*id)?[i].clone();
                let values = case
                    .fields
                    .iter()
                    .zip(types)
                    .map(|(child, ty)| self.literal(def, child, &ty, lookup(child, fields)?, t))
                    .collect::<Build<Vec<_>>>()?;
                self.constants
                    .value(&mut self.builder, Op::Variant(*id, i), values)
            }
            V::Array(items) => {
                let mut child = p.clone();
                child.ty = array_item(&p.ty)?.clone();
                let item = array_item(ty)?;
                let values = items
                    .iter()
                    .map(|v| self.literal(def, &child, item, v, t))
                    .collect::<Build<Vec<_>>>()?;
                self.constants.array(&mut self.builder, item, values)
            }
            V::Curve(_) | V::CurveRef(_) => {
                let points = self.curve(v, t, range(p))?;
                self.asset(Resource::Curve(points))
            }
            V::Gradient(g) => self.gradient(&g.space, &g.stops),
            V::GradientRef(l) => match self.project.get(l.id)? {
                D::Gradient(g) => self.gradient(&g.space, &g.stops),
                _ => Err(invalid()),
            },
            V::Marks(link) => {
                let r = *self.marks.get(name(link)?).ok_or_else(invalid)?;
                self.constants
                    .value(&mut self.builder, Op::Literal(Literal::Resource(r)), [])
            }
            V::Font(f) => {
                let k = (f.file.clone(), f.height);
                if let Some(&e) = self.fonts.get(&k) {
                    return Ok(e);
                }
                let prepared = self.assets.font(f)?;
                let e = self.asset(Resource::Font(prepared))?;
                self.fonts.insert(k, e);
                Ok(e)
            }
            V::Image(f) => {
                let k = (f.file.clone(), f.size);
                if let Some(&e) = self.images.get(&k) {
                    return Ok(e);
                }
                let prepared = self.assets.image(f)?;
                let e = self.asset(Resource::Image(prepared))?;
                self.images.insert(k, e);
                Ok(e)
            }
        }
    }
}
fn array_item(ty: &Type) -> Build<&Type> {
    if let Type::Product(parts) = ty
        && let Some(Type::Field(ir::Domain::Range, t)) = parts.first()
    {
        Ok(t)
    } else {
        Err(invalid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arrays_preserve_order_type_and_exact_scalar_identity() {
        let mut b = Builder::new(vec![]).unwrap();
        let mut values = Constants::default();
        let ty = Type::Scalar(K::Float);
        let mut array = |items: &[f32]| {
            let terms = items
                .iter()
                .map(|&x| values.scalar(&mut b, S::Float(N::new(x))).unwrap())
                .collect();
            values.array(&mut b, &ty, terms).unwrap()
        };
        let a = array(&[1., 0.]);
        assert_eq!(a, array(&[1., 0.]));
        assert_ne!(a, array(&[0., 1.]));
        assert_ne!(a, array(&[1., -0.]));
        assert_ne!(a, array(&[1.]));
        let empty = array(&[]);
        assert_eq!(empty, array(&[]));
        assert_ne!(
            empty,
            values.array(&mut b, &Type::Scalar(K::Int), vec![]).unwrap()
        );
        let p = b.term(a).unwrap();
        assert_eq!(p.op, Op::Tuple);
        assert!(matches!(
            b.term(p.children[0]).unwrap().op,
            Op::Tabulate(ir::Domain::Range, _)
        ));
    }

    #[test]
    fn a_resource_selector_shares_only_resolved_handles() {
        let mut b = Builder::new(vec![]).unwrap();
        let mut values = Constants::default();
        let ty = Type::Resource(R::Curve);
        let [x, y] = [0., 1.].map(|v| {
            b.asset(Resource::Curve(vec![(N::ZERO, N::new(v))]))
                .unwrap()
        });
        let mut array = |r| {
            let expr = values
                .value(&mut b, Op::Literal(Literal::Resource(r)), [])
                .unwrap();
            values.array(&mut b, &ty, vec![expr]).unwrap()
        };
        assert_eq!(array(x), array(x));
        assert_ne!(array(x), array(y));
    }
}
