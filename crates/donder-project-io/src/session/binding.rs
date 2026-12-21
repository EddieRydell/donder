use super::*;
use crate::{
    codec::{Codec, Context},
    data::{Kind as K, Value as Src},
};
use donder_model::{
    Definition, Domain, Parameter, ResourceKind, Type,
    data::{self as m, Link, MemberRef as M, Name, Params, Value as V},
};
use donder_values::Kind;
pub(super) struct Binding<'a> {
    pub(super) s: &'a ProjectSession,
    pub(super) owner: Id,
    pub(super) assets: Vec<(String, Span)>,
    layout: Option<Id>,
    clipboard: Option<&'a [Import]>,
}
fn src(kind: K) -> Src {
    Src {
        kind,
        span: Span::default(),
    }
}
impl<'a> Binding<'a> {
    pub(super) fn new(s: &'a ProjectSession, owner: Id) -> Self {
        Self {
            s,
            owner,
            assets: vec![],
            layout: s.project.settings().ok().map(|p| p.layout.id),
            clipboard: None,
        }
    }
    pub(super) fn clipboard(s: &'a ProjectSession, owner: Id, imports: &'a [Import]) -> Self {
        Self {
            clipboard: Some(imports),
            ..Self::new(s, owner)
        }
    }
    fn imports(&self) -> &[Import] {
        self.clipboard.unwrap_or_else(|| &self.doc().imports)
    }
    fn doc(&self) -> &Document {
        &self.s.documents[self.s.owners[self.owner.0].doc.0]
    }
    fn top(&self, kind: Target, path: &[String], span: Span) -> Result<Id, Local> {
        let here = self.s.owners[self.owner.0].doc;
        let unknown = || local(span, format!("Unknown {kind:?} '{}'", path.join(".")));
        let (docs, name): (&[DocumentId], _) = match path {
            [name] if self.clipboard.is_none() => (std::slice::from_ref(&here), name),
            [alias, name] => (
                &self
                    .imports()
                    .iter()
                    .find(|i| i.alias == *alias)
                    .ok_or_else(unknown)?
                    .documents,
                name,
            ),
            _ => return Err(unknown()),
        };
        let id = docs
            .iter()
            .flat_map(|doc| &self.s.documents[doc.0].declarations)
            .find(|id| self.s.project.names[*id] == *name)
            .copied()
            .ok_or_else(unknown)?;
        if self.s.owners[id.0].kind != kind {
            return Err(local(
                span,
                format!("Expected {kind:?} at '{}'", path.join(".")),
            ));
        }
        Ok(id)
    }
    fn read_value(
        &mut self,
        d: &Definition,
        t: &Type,
        value: &Src,
        allow_driver: bool,
    ) -> Result<V, Local> {
        let bad = || local(value.span, "Value does not match the parameter type");
        if allow_driver || *t == Type::Resource(ResourceKind::Curve) {
            match &value.kind {
                K::Record(tag, _) if matches!(tag.as_str(), "Curve" | "AudioCurve") => {
                    return m::InlineCurve::read(self, value).map(V::Curve);
                }
                K::Ref(path) => {
                    return self
                        .resolve(Target::Curve, path, value.span)
                        .map(V::CurveRef);
                }
                _ => {}
            }
        }
        if matches!(
            t,
            Type::Resource(ResourceKind::Marks | ResourceKind::Font | ResourceKind::Image)
        ) && matches!(value.kind, K::None)
        {
            return Ok(V::None);
        }
        Ok(match t {
            Type::Scalar(Kind::Int) => {
                V::Integer(i32::try_from(i64::read(self, value)?).map_err(|_| bad())?)
            }
            Type::Scalar(Kind::Float) => V::Float(f32::read(self, value)?),
            Type::Scalar(Kind::Bool) => V::Bool(bool::read(self, value)?),
            Type::Scalar(Kind::Color) => V::Color(m::Color::read(self, value)?),
            Type::Text => V::Text(String::read(self, value)?),
            Type::Resource(ResourceKind::Font) => V::Font(m::Font::read(self, value)?),
            Type::Resource(ResourceKind::Image) => V::Image(m::Image::read(self, value)?),
            Type::Resource(ResourceKind::Gradient) => {
                if let K::Ref(path) = &value.kind {
                    V::GradientRef(self.resolve(Target::Gradient, path, value.span)?)
                } else {
                    V::Gradient(m::GradientStops::read(self, value)?)
                }
            }
            Type::Resource(ResourceKind::Marks) => {
                let K::Ref(path) = &value.kind else {
                    return Err(bad());
                };
                V::Marks(self.resolve(Target::Marks, path, value.span)?)
            }
            Type::Product(parts) => {
                let ([Type::Field(Domain::Range, item), _], K::List(values)) =
                    (parts.as_slice(), &value.kind)
                else {
                    return Err(bad());
                };
                V::Array(
                    values
                        .iter()
                        .map(|v| self.read_value(d, item, v, false))
                        .collect::<Result<_, _>>()?,
                )
            }
            Type::Enum(_) => {
                let K::Record(name, items) = &value.kind else {
                    return Err(bad());
                };
                let variant = d
                    .variants(t)
                    .and_then(|opts| opts.iter().find(|v| v.name == *name))
                    .ok_or_else(|| local(value.span, format!("Unknown option '{name}'")))?;
                if items.len() != variant.fields.len() {
                    return Err(local(
                        value.span,
                        format!("Expected {} fields for '{name}'", variant.fields.len()),
                    ));
                }
                let mut fields = vec![];
                for ((name, v), p) in items.iter().zip(&variant.fields) {
                    if name != &p.name.0 {
                        return Err(local(v.span, format!("Expected field '{}'", p.name.0)));
                    }
                    fields.push((p.name.clone(), self.read_value(d, &p.ty, v, false)?));
                }
                V::Option(name.clone(), fields)
            }
            _ => return Err(bad()),
        })
    }
    fn read_parameter(
        &mut self,
        definition: &Definition,
        p: &Parameter,
        v: &Src,
    ) -> Result<V, Local> {
        self.read_value(definition, &p.ty, v, p.automatable(definition))
    }
    fn write_value(&self, v: &V) -> Result<Src, String> {
        Ok(match v {
            V::Integer(x) => i64::from(*x).write(self)?,
            V::Float(x) => x.write(self)?,
            V::Bool(x) => x.write(self)?,
            V::Color(x) => x.write(self)?,
            V::Text(x) => x.write(self)?,
            V::None => src(K::None),
            V::Image(x) => x.write(self)?,
            V::Font(x) => x.write(self)?,
            V::Curve(x) => x.write(self)?,
            V::Gradient(x) => x.write(self)?,
            V::CurveRef(link) => src(K::Ref(self.spell(Target::Curve, link)?)),
            V::GradientRef(link) => src(K::Ref(self.spell(Target::Gradient, link)?)),
            V::Marks(link) => src(K::Ref(self.spell(Target::Marks, link)?)),
            V::Array(values) => src(K::List(
                values
                    .iter()
                    .map(|x| self.write_value(x))
                    .collect::<Result<_, _>>()?,
            )),
            V::Option(n, items) => src(K::Record(n.clone(), self.entries(items)?)),
        })
    }
    fn entries(&self, params: &Params) -> Result<Vec<(String, Src)>, String> {
        params
            .iter()
            .map(|(k, v)| Ok((k.0.clone(), self.write_value(v)?)))
            .collect()
    }
}
impl Context for Binding<'_> {
    fn resolve(&mut self, kind: Target, path: &[String], span: Span) -> Result<Link, Local> {
        let invalid = || {
            local(
                span,
                format!("Invalid {kind:?} reference '{}'", path.join(".")),
            )
        };
        use crate::analysis::{Scope, scope};
        let (n, prefix) = path.split_last().ok_or_else(invalid)?;
        let (id, member) = match scope(kind, path).ok_or_else(invalid)? {
            Scope::Layout => (self.layout.ok_or_else(invalid)?, Some(M::Name(n.clone()))),
            Scope::Control => (
                self.top(Target::InputDevice, prefix, span)?,
                Some(M::Name(n.clone())),
            ),
            Scope::Local(_) => (self.owner, Some(M::Name(n.clone()))),
            Scope::Root => (self.owner, Some(M::Root)),
            Scope::Layer => (self.owner, Some(M::Layer(n.clone()))),
            Scope::Port => (self.owner, Some(M::Port(path[0].clone(), n.clone()))),
            Scope::Object(target) => (self.top(target, path, span)?, None),
        };
        if kind == Target::Layout {
            self.layout = Some(id)
        }
        Ok(Link { id, member })
    }
    fn spell(&self, kind: Target, link: &Link) -> Result<Vec<String>, String> {
        let id = link.id;
        let invalid = || format!("Invalid {kind:?} reference in {}", self.doc().path);
        let site = self.s.owners.get(id.0).ok_or_else(invalid)?;
        let mut path = vec![];
        if kind == Target::Control || link.member.is_none() {
            if self.clipboard.is_some() || site.doc != self.s.owners[self.owner.0].doc {
                path.push(
                    self.imports()
                        .iter()
                        .find(|i| i.documents.contains(&site.doc))
                        .ok_or_else(invalid)?
                        .alias
                        .clone(),
                )
            }
            path.push(self.s.project.names.get(&id).ok_or_else(invalid)?.clone())
        }
        match &link.member {
            None => {}
            Some(M::Name(n)) => path.push(n.clone()),
            Some(M::Root) => path.push("root".into()),
            Some(M::Layer(n)) => path.extend(["layers".into(), n.clone()]),
            Some(M::Port(n, p)) => path.extend([n.clone(), p.clone()]),
        }
        let mut resolver = Binding::new(self.s, self.owner);
        resolver.clipboard = self.clipboard;
        if resolver.resolve(kind, &path, Span::default()).as_ref() != Ok(link) {
            return Err(invalid());
        }
        Ok(path)
    }
    fn params(&mut self, definition: &Link, value: &Src) -> Result<Params, Local> {
        let d = self
            .s
            .project
            .scripts
            .get(&definition.id)
            .ok_or_else(|| local(value.span, "Unknown script"))?;
        let K::Map(pairs) = &value.kind else {
            return Err(local(value.span, "Expected a parameter map"));
        };
        let mut items = vec![];
        let mut seen = BTreeSet::new();
        for (name, v) in pairs {
            if !seen.insert(name) {
                return Err(local(v.span, format!("Repeated parameter '{name}'")));
            }
            let p = d
                .parameter(name)
                .ok_or_else(|| local(v.span, format!("Unknown parameter '{name}'")))?;
            let x = self.read_parameter(d, p, v)?;
            items.push((Name(name.clone()), x));
        }
        Ok(items)
    }
    fn write_params(&self, params: &Params) -> Result<Src, String> {
        Ok(src(K::Map(self.entries(params)?)))
    }
    fn asset(&mut self, path: &m::Path, span: Span) {
        self.assets.push((path.0.clone(), span))
    }
}
