//! Transient source information for language services. Source spans live only
//! in this inspection result and never in an editable model or save operation.
use crate::{
    codec::{self, FieldType, Role},
    data::{self, Kind, Value},
};
use donder_frontend::syntax::{Diagnostic, Name, Span, Token};
use donder_model::data::Target;
use std::collections::BTreeMap;

pub fn valid_name(name: &str) -> bool {
    crate::session::valid_name(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Object(Target),
    Layout,
    Local(Target),
    Control,
    Layer,
    Root,
    Port,
}
/// Classify a source path before binding it to document identities.
pub(crate) fn scope(kind: Target, path: &[String]) -> Option<Scope> {
    use Target as T;
    Some(match (kind, path) {
        (T::Fixture, [_]) => Scope::Layout,
        (T::Control, [_, _] | [_, _, _]) => Scope::Control,
        (T::Layer | T::Clip | T::Marks | T::Node, [_]) => Scope::Local(kind),
        (T::NodeInput, [n]) if n == "root" => Scope::Root,
        (T::Node, [s, _]) if s == "layers" => Scope::Layer,
        (T::NodeInput, [_, _]) => Scope::Port,
        (T::Node | T::NodeInput | T::Layer | T::Clip | T::Marks | T::Fixture | T::Control, _) => {
            return None;
        }
        (_, [_] | [_, _]) => Scope::Object(kind),
        _ => return None,
    })
}

#[derive(Debug)]
pub struct Import {
    pub alias: Name,
    pub paths: Vec<Name>,
}
#[derive(Debug)]
pub struct Symbol {
    pub name: Name,
    pub extent: Span,
    pub kind: Target,
    pub owner: Option<Span>,
}
#[derive(Debug)]
pub struct Reference {
    pub parts: Vec<Name>,
    pub owner: Span,
    pub scope: Scope,
}
#[derive(Debug)]
pub struct Argument {
    pub name: Name,
    /// Direct application or a binding to an existing clip or node.
    pub function: Span,
    pub owner: Span,
    pub resources: Vec<Vec<Name>>,
}
#[derive(Debug, Default)]
pub struct Source {
    pub imports: Vec<Import>,
    pub symbols: Vec<Symbol>,
    pub references: Vec<Reference>,
    pub parameters: Vec<Argument>,
    /// Named clips and nodes point at the signature used by their bindings.
    pub functions: BTreeMap<Span, Span>,
    pub diagnostics: Vec<Diagnostic>,
    pub tokens: Vec<Token>,
}

/// Defer an unopened, single large sequence body. Only its header can
/// participate in other documents' definition lookups.
pub fn header(source: &str) -> Option<Source> {
    let index = data::deferred(source)?;
    let head = index.span.start + source[index.span.start..index.span.end].find('{')?;
    let mut out = Source {
        tokens: donder_frontend::syntax::lex(&source[..head], donder_frontend::syntax::Mode::Data)
            .tokens,
        ..Source::default()
    };
    out.imports(index.imports);
    out.symbols.push(Symbol {
        name: Name {
            text: index.name,
            span: out.tokens.last()?.span,
        },
        extent: index.span,
        kind: Target::Sequence,
        owner: None,
    });
    Some(out)
}
pub fn inspect(source: &str) -> Source {
    let (doc, diagnostics, tokens) = data::recover(source);
    let mut out = Source {
        diagnostics,
        tokens,
        ..Source::default()
    };
    out.imports(doc.imports);
    if let Err(issue) = codec::check_format(&doc.declarations) {
        out.diagnostics.push(issue)
    }
    for decl in doc.declarations {
        let Kind::Record(ref kind, _) = decl.value.kind else {
            continue;
        };
        let Some(shape) = codec::SCHEMA
            .iter()
            .find(|s| matches!(s.role, Role::Declaration(_)) && s.name == kind)
        else {
            out.issue(decl.span, format!("Unknown declaration '{kind}'"));
            continue;
        };
        let Role::Declaration(target) = shape.role else {
            continue;
        };
        let span = out.within(decl.span)[1].span;
        out.symbols.push(Symbol {
            name: Name {
                text: decl.name,
                span,
            },
            extent: decl.span,
            kind: target,
            owner: None,
        });
        out.visit(span, &decl.value, FieldType::Record(shape));
    }
    out
}
/// Formatting is explicit and only offered for a complete parse.
pub fn format(source: &str) -> Option<String> {
    data::parse(source).ok().map(|doc| data::print(&doc))
}

impl Source {
    fn paths(&self, v: &Value, paths: &mut Vec<Vec<Name>>) {
        match &v.kind {
            Kind::List(items) => {
                for item in items {
                    self.paths(item, paths)
                }
            }
            Kind::Ref(parts) => {
                let ts = self.within(v.span);
                paths.push(
                    parts
                        .iter()
                        .enumerate()
                        .map(|(i, text)| Name {
                            text: text.clone(),
                            span: ts[2 * i].span,
                        })
                        .collect(),
                )
            }
            _ => (),
        }
    }
    fn application(&mut self, owner: Span, tag: &str, fields: &[(String, Value)]) {
        fn field<'a>(items: &'a [(String, Value)], name: &str) -> Option<&'a Value> {
            items.iter().find(|(k, _)| k == name).map(|(_, v)| v)
        }
        let find = |name| field(fields, name);
        let parameter = |value: &Value, function: Span| {
            if let Kind::Ref(parts) = &value.kind
                && parts.len() == 1
            {
                Some(Argument {
                    name: Name {
                        text: parts[0].clone(),
                        span: value.span,
                    },
                    function,
                    owner,
                    resources: vec![],
                })
            } else {
                None
            }
        };
        match tag {
            "Clip" => {
                let Some(Value {
                    kind: Kind::Record(_, content),
                    ..
                }) = find("content")
                else {
                    return;
                };
                let Some(effect) = field(content, "effect") else {
                    return;
                };
                if let Some(name) = find("name") {
                    self.functions.insert(name.span, effect.span);
                }
                if let Some(Value {
                    kind: Kind::Record(_, placement),
                    ..
                }) = find("placement")
                    && let Some(Value {
                        kind: Kind::List(played),
                        ..
                    }) = field(placement, "values")
                {
                    for v in played {
                        if let Kind::Record(_, fields) = &v.kind
                            && let Some(arg) =
                                field(fields, "param").and_then(|v| parameter(v, effect.span))
                        {
                            self.parameters.push(arg)
                        }
                    }
                }
            }
            "OperatorNode" => {
                if let (Some(name), Some(op)) = (find("name"), find("operator")) {
                    self.functions.insert(name.span, op.span);
                }
            }
            "ClipParam" | "NodeParam" => {
                if let Some(caller) = find("clip").or_else(|| find("node"))
                    && let Some(arg) = find("param").and_then(|v| parameter(v, caller.span))
                {
                    self.parameters.push(arg)
                }
            }
            _ => (),
        }
    }
    fn issue(&mut self, span: Span, message: String) {
        self.diagnostics.push(Diagnostic {
            span,
            message,
            fix: None,
        })
    }
    fn within(&self, s: Span) -> &[Token] {
        let first = self.tokens.partition_point(|t| t.span.start < s.start);
        let last = self.tokens.partition_point(|t| t.span.start < s.end);
        &self.tokens[first..last]
    }
    fn imports(&mut self, imports: Vec<data::Import>) {
        for i in imports {
            let ts = self.within(i.span);
            let alias = Name {
                text: i.alias,
                span: ts[1].span,
            };
            let paths = i
                .paths
                .into_iter()
                .enumerate()
                .map(|(n, text)| Name {
                    text,
                    span: ts[3 + 2 * n].span,
                })
                .collect();
            self.imports.push(Import { alias, paths });
        }
    }
    fn reference(&mut self, owner: Span, v: &Value, kind: Target) {
        let Kind::Ref(path) = &v.kind else { return };
        let Some(scope) = scope(kind, path) else {
            self.issue(v.span, format!("Invalid {kind:?} reference"));
            return;
        };
        let ts = self.within(v.span);
        let parts = path
            .iter()
            .enumerate()
            .map(|(i, text)| Name {
                text: text.clone(),
                span: ts[2 * i].span,
            })
            .collect();
        self.references.push(Reference {
            parts,
            owner,
            scope,
        })
    }
    fn visit(&mut self, owner: Span, v: &Value, ty: FieldType) {
        use FieldType as F;
        match (&v.kind, ty) {
            (Kind::None, F::Optional(_)) => (),
            (_, F::Optional(sub)) => self.visit(owner, v, *sub),
            (Kind::List(items), F::List(item)) => {
                for x in items {
                    self.visit(owner, x, *item)
                }
            }
            (Kind::Tuple(items), F::Tuple(fields)) if items.len() == fields.len() => {
                for (x, f) in items.iter().zip(fields) {
                    self.visit(owner, x, *f)
                }
            }
            (Kind::Ref(_), F::Reference(kind)) => self.reference(owner, v, kind),
            (Kind::Ref(_), F::Choice(items)) if items.contains(&F::Name) => {
                self.reference(owner, v, Target::Fixture)
            }
            (Kind::Tuple(items), F::Choice(alternatives)) => {
                if let Some(ty) = alternatives
                    .iter()
                    .find(|t| matches!(t,F::Tuple(fields) if fields.len()==items.len()))
                {
                    self.visit(owner, v, *ty)
                } else {
                    self.issue(v.span, format!("Expected {ty}"))
                }
            }
            (Kind::Record(tag, _), F::Choice(items)) => {
                if let Some(t) = items
                    .iter()
                    .find(|t| matches!(t,F::Record(r) if r.name==tag))
                {
                    self.visit(owner, v, *t)
                } else {
                    self.issue(v.span, format!("Expected {ty}"))
                }
            }
            (Kind::Record(tag, fields), F::Record(record)) => {
                let Some(shape) = record.variants.iter().find(|x| x.name == tag) else {
                    self.issue(v.span, format!("Expected {}", record.name));
                    return;
                };
                if let Err(d) = codec::validate(v, fields, shape.fields) {
                    self.diagnostics.push(d)
                }
                self.application(owner, tag, fields);
                for (name, value) in fields {
                    if name == "name"
                        && let Kind::Ref(parts) = &value.kind
                        && parts.len() == 1
                    {
                        let kind = match tag.as_str() {
                            "Fixture" | "Group" => Target::Fixture,
                            "Button" | "Axis" => Target::Control,
                            "MarkCollection" => Target::Marks,
                            "Layer" => Target::Layer,
                            "Clip" => Target::Clip,
                            "OperatorNode" => Target::Node,
                            _ => continue,
                        };
                        self.symbols.push(Symbol {
                            name: Name {
                                text: parts[0].clone(),
                                span: value.span,
                            },
                            extent: v.span,
                            kind,
                            owner: Some(owner),
                        });
                    }
                    if tag == "Layout"
                        && name == "root"
                        && let Kind::List(items) = &value.kind
                    {
                        for x in items {
                            self.reference(owner, x, Target::Fixture)
                        }
                    }
                    if tag == "Slice" && name == "fixture" {
                        self.reference(owner, value, Target::Fixture)
                    }
                    if let Kind::Map(args) = &value.kind
                        && name == "params"
                        && let Some((_, func)) = fields
                            .iter()
                            .find(|(k, _)| matches!(k.as_str(), "effect" | "operator"))
                    {
                        for (key, item) in args {
                            let at = self
                                .tokens
                                .partition_point(|t| t.span.start < item.span.start);
                            let span = self.tokens[at - 2].span;
                            let mut resources = vec![];
                            self.paths(item, &mut resources);
                            self.parameters.push(Argument {
                                owner,
                                resources,
                                name: Name {
                                    text: key.clone(),
                                    span,
                                },
                                function: func.span,
                            });
                        }
                    }
                    if let Some(field) = shape.fields.iter().find(|f| f.name == name) {
                        self.visit(owner, value, field.ty)
                    }
                }
            }
            (Kind::Integer(_), F::Integer | F::Float)
            | (Kind::Float(_), F::Float)
            | (Kind::Bool(_), F::Bool)
            | (Kind::Color(_), F::Color)
            | (Kind::Text(_), F::String)
            | (Kind::Duration(_), F::Duration)
            | (Kind::Distance(_), F::Distance)
            | (Kind::Path(_), F::Path)
            | (Kind::Map(_), F::Params) => (),
            (Kind::Float(x), F::Integer) if x.fract() == 0. => (),
            (Kind::Ref(names), F::Name) if names.len() == 1 => (),
            _ => self.issue(v.span, format!("Expected {ty}")),
        }
    }
}
