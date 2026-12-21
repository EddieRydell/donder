use super::*;
use syntax::{Declaration, Kind as K, Type as Source};

pub(super) fn spelling(n: &Name, pascal: bool) -> Result<()> {
    let s = &n.text;
    if builtins::reserved(s)
        || matches!(
            s.as_str(),
            "effect"
                | "operator"
                | "fn"
                | "let"
                | "guard"
                | "if"
                | "else"
                | "for"
                | "in"
                | "match"
                | "true"
                | "false"
                | "enum"
        )
    {
        return Err(error(n.span, format!("'{s}' is reserved")));
    }
    let valid = if pascal {
        s.starts_with(char::is_uppercase) && !s.contains('_')
    } else {
        s.starts_with(char::is_lowercase) && !s.contains(char::is_uppercase)
    };
    if valid {
        return Ok(());
    }
    let mut replacement = String::new();
    let mut capitalize = pascal;
    for ch in s.chars() {
        if ch == '_' && pascal {
            capitalize = true;
            continue;
        }
        if capitalize {
            replacement.push(ch.to_ascii_uppercase());
            capitalize = false
        } else if pascal {
            replacement.push(ch)
        } else {
            if ch.is_ascii_uppercase() && !replacement.is_empty() {
                replacement.push('_')
            }
            replacement.push(ch.to_ascii_lowercase())
        }
    }
    Err(Diagnostic {
        span: n.span,
        message: format!(
            "Expected {} for '{s}'",
            if pascal { "PascalCase" } else { "snake_case" }
        ),
        fix: Some(replacement),
    })
}
fn unique(seen: &mut BTreeSet<String>, n: &Name, pascal: bool) -> Result<()> {
    spelling(n, pascal)?;
    if !seen.insert(n.text.clone()) {
        return Err(error(n.span, format!("Duplicate name '{}'", n.text)));
    }
    Ok(())
}
fn literal(e: &Expr) -> Result<Scalar> {
    Ok(match &e.kind {
        K::Int(x) => Scalar::Int(*x),
        K::Float(x) => Scalar::Float(Number::new(*x)),
        K::Bool(x) => Scalar::Bool(*x),
        K::Color(c) => Scalar::Color(Color(c.map(|v| Number::new(v as f32 / 255.)))),
        K::Unary(syntax::Unary::Neg, v) => P::Neg
            .apply(&[literal(v)?])
            .ok_or_else(|| error(e.span, "Expected a number"))?,
        _ => return Err(error(e.span, "Expected a literal value")),
    })
}
fn as_number(x: Scalar) -> Option<f64> {
    match x {
        Scalar::Int(n) => Some(f64::from(n)),
        Scalar::Float(n) => n.get().map(f64::from),
        _ => None,
    }
}
fn constant(e: &Expr, t: &Type) -> Result<Scalar> {
    let x = literal(e)?;
    if t == &Type::Scalar(x.kind()) {
        return Ok(x);
    }
    match (t, x) {
        (&FLOAT, Scalar::Int(x)) => Ok(Scalar::Float(Number::new(x as f32))),
        (&INT, Scalar::Float(x))
            if x.get().is_some_and(|v| {
                v.fract() == 0.
                    && f64::from(v) >= f64::from(i32::MIN)
                    && f64::from(v) <= f64::from(i32::MAX)
            }) =>
        {
            Ok(Scalar::Int(x.get().unwrap() as i32))
        }
        _ => Err(error(e.span, format!("Expected a literal of type {t:?}"))),
    }
}
impl Checker<'_> {
    pub(super) fn register(&mut self, i: usize, d: &Declaration) -> Result<()> {
        let function = matches!(d.kind, Decl::Function { .. });
        spelling(&d.name, !function)?;
        if function && builtins::lookup(&d.name.text).is_some() {
            return Err(error(d.name.span, "A function cannot replace a builtin"));
        }
        if self.names.insert(d.name.text.clone(), i).is_some() {
            return Err(error(d.name.span, "Duplicate declaration"));
        }
        Ok(())
    }
    pub(super) fn bind(&mut self, n: &Name, e: E) -> Result<()> {
        spelling(n, false)?;
        if let Some(bindings) = &mut self.bound {
            bindings.insert(n.span, e);
        }
        self.scope.locals.insert(n.text.clone(), (n.span, e));
        Ok(())
    }
    pub(super) fn named_enum(&mut self, n: &Name) -> Result<EnumId> {
        let Some(&i) = self.names.get(&n.text) else {
            return Err(error(n.span, format!("Unknown type '{}'", n.text)));
        };
        let d = &self.doc.declarations[i];
        let Decl::Enum(options) = &d.kind else {
            return Err(error(n.span, "Expected an enum name"));
        };
        self.references.insert(n.span, d.name.span);
        if let Some(id) = self.enums.get(&n.text) {
            return Ok(*id);
        }
        if !self.visiting.insert(i) {
            return Err(error(n.span, "Recursive enum"));
        }
        let result = self.enumeration(options, n.span);
        self.visiting.remove(&i);
        let id = result?;
        self.enums.insert(n.text.clone(), id);
        Ok(id)
    }
    fn enumeration(&mut self, options: &[syntax::Variant], span: Span) -> Result<EnumId> {
        let mut names = BTreeSet::new();
        let mut variants = vec![];
        for v in options {
            unique(&mut names, &v.name, true)?;
            let mut fields = vec![];
            let mut seen = BTreeSet::new();
            for p in &v.fields {
                unique(&mut seen, &p.name, false)?;
                fields.push(self.parameter(p, true)?);
            }
            variants.push(Variant {
                name: v.name.clone(),
                fields,
            });
        }
        if variants.iter().all(|v| v.fields.is_empty())
            && let Some((&id, _)) = self.variants.iter().find(|(_, old)| {
                old.iter().all(|v| v.fields.is_empty())
                    && old
                        .iter()
                        .map(|v| &v.name.text)
                        .eq(variants.iter().map(|v| &v.name.text))
            })
        {
            return Ok(id);
        }
        let id = self
            .b
            .enumeration(
                variants
                    .iter()
                    .map(|v| v.fields.iter().map(|f| f.ty.clone()).collect())
                    .collect(),
            )
            .map_err(|_| error(span, "Expected a nonempty enum"))?;
        self.variants.insert(id, variants);
        Ok(id)
    }
    pub(super) fn source_type(&mut self, t: &Source, span: Span, parameter: bool) -> Result<Type> {
        let ty = match t {
            Source::Named(n) => match n.text.as_str() {
                "int" => INT,
                "float" => FLOAT,
                "bool" => BOOL,
                "color" => COLOR,
                "text" => Type::Text,
                "curve" => Type::Resource(ResourceKind::Curve),
                "gradient" => Type::Resource(ResourceKind::Gradient),
                "marks" => Type::Resource(ResourceKind::Marks),
                "image" => Type::Resource(ResourceKind::Image),
                "font" => Type::Resource(ResourceKind::Font),
                _ => Type::Enum(self.named_enum(n)?),
            },
            Source::Tuple(items) if !parameter && items.len() >= 2 => Type::Product(
                items
                    .iter()
                    .map(|item| self.source_type(item, span, false))
                    .collect::<Result<_>>()?,
            ),
            Source::Enum(v) => Type::Enum(self.enumeration(v, span)?),
            Source::Array(t) => {
                let item = self.source_type(t, span, false)?;
                if matches!(
                    item,
                    Type::Text
                        | Type::Product(_)
                        | Type::Resource(ResourceKind::Font | ResourceKind::Image)
                ) {
                    return Err(error(span, "This type cannot be an array item"));
                }
                array(item)
            }
            _ => return Err(error(span, "Invalid type in this declaration")),
        };
        if !parameter
            && let Type::Enum(id) = ty
            && self.variants[&id].iter().any(|v| !v.fields.is_empty())
        {
            return Err(error(span, "Only a parameter can have enum fields"));
        }
        Ok(ty)
    }
    fn parameter(&mut self, p: &syntax::Parameter, field: bool) -> Result<Parameter> {
        let n = &p.name;
        if matches!(n.text.as_str(), "none" | "from" | "import") {
            return Err(error(n.span, "Reserved project word"));
        }
        let ty = self.source_type(&p.ty, n.span, true)?;
        if field
            && (p.default.is_none()
                || !matches!(ty, Type::Scalar(_) | Type::Enum(_))
                || matches!(ty,Type::Enum(id) if self.variants[&id].iter().any(|v|!v.fields.is_empty())))
        {
            return Err(error(
                n.span,
                "Expected a scalar or fieldless enum with a default",
            ));
        }
        let number = match &ty {
            &INT => Some(INT),
            &FLOAT | Type::Resource(ResourceKind::Curve) => Some(FLOAT),
            _ if array_item(&ty) == Some(&Type::Resource(ResourceKind::Curve)) => Some(FLOAT),
            _ => None,
        };
        let range = match (&p.range, number) {
            (Some((a, b)), Some(t)) => {
                let lo = constant(a, &t)?;
                let hi = constant(b, &t)?;
                if as_number(lo) > as_number(hi) {
                    return Err(error(b.span, "Maximum is below the minimum"));
                }
                Some((lo, hi))
            }
            (None, None) => None,
            (Some(_), None) => return Err(error(n.span, "This parameter cannot have a range")),
            _ => {
                return Err(error(
                    n.span,
                    "A numeric parameter requires an inclusive range",
                ));
            }
        };
        let default = if let Some(e) = &p.default {
            Some(match (&ty, &e.kind) {
                (Type::Enum(id), K::Name(v)) => DefaultValue::Option(self.option(*id, v)?),
                (Type::Text, K::Text(s)) if s.chars().count() <= donder_values::TEXT_LIMIT => {
                    DefaultValue::Text(s.clone())
                }
                (Type::Scalar(_), _) => {
                    let x = constant(e, &ty)?;
                    if let Some((lo, hi)) = range
                        && !(as_number(lo)..=as_number(hi)).contains(&as_number(x))
                    {
                        return Err(error(e.span, "Default is outside the declared range"));
                    }
                    DefaultValue::Scalar(x)
                }
                _ => return Err(error(e.span, "Invalid parameter default")),
            })
        } else {
            None
        };
        Ok(Parameter {
            name: n.clone(),
            ty,
            description: p.description.clone(),
            range,
            default,
        })
    }
    pub(super) fn option(&mut self, id: EnumId, n: &Name) -> Result<usize> {
        let variants = &self.variants[&id];
        let i = variants
            .iter()
            .position(|v| v.name.text == n.text)
            .ok_or_else(|| error(n.span, format!("Unknown option '{}'", n.text)))?;
        self.references.insert(n.span, variants[i].name.span);
        Ok(i)
    }
    pub(super) fn helper(&mut self, i: usize, name: &Name) -> Result<Helper> {
        if let Some(h) = self.helpers.get(&i) {
            return Ok(h.clone());
        }
        let d = &self.doc.declarations[i];
        let Decl::Function { args, result, body } = &d.kind else {
            return Err(error(name.span, "Expected a function"));
        };
        if !self.visiting.insert(i) {
            return Err(error(
                name.span,
                format!("Recursive call to '{}'", name.text),
            ));
        }
        let outer = std::mem::take(&mut self.scope);
        let checked = (|| {
            let mut seen = BTreeSet::new();
            let mut arguments = vec![];
            for a in args {
                unique(&mut seen, &a.name, false)?;
                arguments.push(self.source_type(&a.ty, a.name.span, false)?)
            }
            let result = self.source_type(result, d.name.span, false)?;
            let (binder, pack) = self.variable(Type::Product(arguments.clone()))?;
            for (j, arg) in args.iter().enumerate() {
                let value = self.formal(pack, j, true)?;
                self.bind(&arg.name, value)?;
            }
            let value = self.block(body, Exit::Value, Some(&result))?;
            let value = self.convert(value, &result, body.result.span)?;
            let root = self.node(Op::Lambda(binder), [value])?;
            let h = Helper {
                arguments,
                root,
                result: self.facts[&value].clone(),
                obligations: self.scope.obligations.clone(),
            };
            self.roots.push(root);
            self.helpers.insert(i, h.clone());
            Ok(h)
        })();
        self.visiting.remove(&i);
        self.scope = outer;
        checked
    }
    fn formal(&mut self, pack: E, j: usize, helper: bool) -> Result<E> {
        let value = self.project(pack, j)?;
        let f = self.facts.get_mut(&value).unwrap();
        f.parameter = Some(j);
        if helper {
            f.formals.insert(j);
            f.presence_inputs.insert(j);
        }
        Ok(value)
    }
    pub(super) fn sample(&mut self, d: &Declaration) -> Result<Definition> {
        let Decl::Sample {
            operator,
            inputs,
            params,
            body,
        } = &d.kind
        else {
            unreachable!()
        };
        self.scope = Scope::default();
        let mut parameters = vec![];
        let mut seen = BTreeSet::new();
        for p in params {
            unique(&mut seen, &p.name, false)?;
            parameters.push(self.parameter(p, false)?)
        }
        for n in inputs {
            unique(&mut seen, n, false)?;
            if !operator || matches!(n.text.as_str(), "none" | "import" | "from") {
                return Err(error(n.span, "Expected a valid operator input name"));
            }
        }
        let mut types: Vec<_> = parameters.iter().map(|p| p.ty.clone()).collect();
        types.extend(inputs.iter().map(|_| Type::signal()));
        let integrals: Vec<_> = parameters
            .iter()
            .enumerate()
            .filter_map(|(i, p)| (p.ty == FLOAT).then_some(i))
            .collect();
        types.extend(integrals.iter().map(|_| FLOAT));
        let (formal, pack) = self.variable(Type::Product(types))?;
        for (i, p) in parameters.iter().enumerate() {
            self.scope.parameters.insert(p.name.span);
            let e = self.formal(pack, i, false)?;
            self.bind(&p.name, e)?;
        }
        for (i, n) in inputs.iter().enumerate() {
            let e = self.project(pack, parameters.len() + i)?;
            self.scope.inputs.insert(n.text.clone(), (n.span, e));
        }
        for (i, &j) in integrals.iter().enumerate() {
            let e = self.project(pack, parameters.len() + inputs.len() + i)?;
            self.scope
                .integrals
                .insert(parameters[j].name.text.clone(), (j, e));
        }
        let v = self.block(body, Exit::Sample, Some(&COLOR))?;
        let color = self.convert(v, &COLOR, body.result.span)?;
        let domain = Domain::signal();
        let pixel = self.binder(domain.index_type())?;
        let field = self.node(Op::Tabulate(domain, pixel), [color])?;
        let function = self.node(Op::Lambda(formal), [field])?;
        let root = self.roots.len();
        self.roots.push(function);
        Ok(Definition {
            name: d.name.clone(),
            description: d.description.clone(),
            operator: *operator,
            parameters,
            inputs: inputs.clone(),
            root,
            integrals,
            obligations: self.scope.obligations.clone(),
        })
    }
}
