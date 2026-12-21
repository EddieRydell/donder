use donder_frontend::{
    analyze,
    syntax::{self as sx, Decl, Diagnostic, Name, Span, Token},
};
use donder_model::data::Target;
use donder_project_io::analysis;
use lsp_types::{Position, Range, TextDocumentContentChangeEvent};
use std::collections::BTreeMap;

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub(crate) enum Role {
    Declaration(Target),
    Member(Target),
    Alias,
    Function,
    Enum,
    Variant,
    Parameter,
    Input,
    Local,
}
impl Role {
    pub(crate) fn symbol_kind(self) -> u8 {
        match self {
            Self::Alias => 3,
            Self::Function => 12,
            Self::Enum => 10,
            Self::Variant => 22,
            Self::Declaration(_) => 5,
            Self::Member(_) => 8,
            Self::Local => 13,
            Self::Input | Self::Parameter => 7,
        }
    }
    pub(crate) fn token(self) -> &'static str {
        match self {
            Self::Alias => "namespace",
            Self::Function => "function",
            Self::Enum | Self::Declaration(_) => "type",
            Self::Variant => "enumMember",
            Self::Member(_) => "property",
            Self::Parameter | Self::Input => "parameter",
            Self::Local => "variable",
        }
    }
}

pub(crate) struct Symbol {
    pub name: Name,
    pub role: Role,
    pub extent: Span,
    pub owner: Option<Span>,
    pub detail: String,
    pub description: String,
    pub parameters: Vec<String>,
    pub resource: Option<Target>,
}

pub(crate) struct Buffer {
    pub text: String,
    pub version: Option<i32>,
    lines: Lines,
    pub tokens: Vec<Token>,
    pub data: Option<analysis::Source>,
    pub symbols: BTreeMap<Span, Symbol>,
    pub names: BTreeMap<String, Vec<Span>>,
    pub local: BTreeMap<Span, Span>,
    pub types: BTreeMap<Span, String>,
    pub diagnostics: Vec<Diagnostic>,
    pub deferred: bool,
}

struct Lines(Vec<usize>);
impl Lines {
    fn new(text: &str) -> Self {
        Self(
            std::iter::once(0)
                .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                .collect(),
        )
    }
    fn byte(&self, text: &str, p: Position) -> Option<usize> {
        let start = *self.0.get(p.line as usize)?;
        let mut units = 0;
        for (i, ch) in text[start..].char_indices() {
            if units == p.character {
                return Some(start + i);
            }
            if ch == '\r' || ch == '\n' || units > p.character {
                return None;
            }
            units += ch.len_utf16() as u32;
        }
        (units == p.character).then_some(text.len())
    }
    fn position(&self, text: &str, at: usize) -> Position {
        let line = self.0.partition_point(|&i| i <= at) - 1;
        Position::new(
            line as u32,
            text[self.0[line]..at].encode_utf16().count() as u32,
        )
    }
}

impl Buffer {
    pub(crate) fn byte(&self, p: Position) -> Option<usize> {
        self.lines.byte(&self.text, p)
    }
    pub(crate) fn range(&self, s: Span) -> Range {
        Range::new(
            self.lines.position(&self.text, s.start),
            self.lines.position(&self.text, s.end),
        )
    }
    pub(crate) fn token(&self, at: usize) -> Option<(usize, &Token)> {
        let i = self.tokens.partition_point(|t| t.span.end < at);
        let t = self.tokens.get(i)?;
        let j = if t.span.end == at
            && self
                .tokens
                .get(i + 1)
                .is_some_and(|next| next.span.start == at && next.kind == sx::TokenKind::Word)
        {
            i + 1
        } else {
            i
        };
        let token = &self.tokens[j];
        (token.span.start <= at).then_some((j, token))
    }
    pub(crate) fn word(&self, i: usize) -> &str {
        self.tokens.get(i).map_or("", |t| t.text(&self.text))
    }
    pub(crate) fn changes(&self, changes: Vec<TextDocumentContentChangeEvent>) -> Option<String> {
        let mut text = self.text.clone();
        for edit in changes {
            if let Some(range) = edit.range {
                let lines = Lines::new(&text);
                let start = lines.byte(&text, range.start)?;
                let end = lines.byte(&text, range.end)?;
                let removed = text.get(start..end)?;
                if edit
                    .range_length
                    .is_some_and(|n| n as usize != removed.encode_utf16().count())
                {
                    return None;
                }
                text.replace_range(start..end, &edit.text);
            } else {
                text = edit.text
            }
        }
        Some(text)
    }
    pub(crate) fn new(text: String, version: Option<i32>, data: bool, lazy: bool) -> Self {
        let mut out = Self {
            text,
            version,
            lines: Lines(vec![]),
            tokens: vec![],
            data: None,
            symbols: BTreeMap::new(),
            names: BTreeMap::new(),
            local: BTreeMap::new(),
            types: BTreeMap::new(),
            diagnostics: vec![],
            deferred: false,
        };
        if data {
            let mut facts = if lazy && let Some(head) = analysis::header(&out.text) {
                out.deferred = true;
                head
            } else {
                analysis::inspect(&out.text)
            };
            out.tokens = std::mem::take(&mut facts.tokens);
            out.diagnostics = std::mem::take(&mut facts.diagnostics);
            for i in &facts.imports {
                out.symbol(&i.alias, Role::Alias, i.alias.span, None, "import".into());
            }
            for s in &facts.symbols {
                let role = if s.owner.is_some() {
                    Role::Member(s.kind)
                } else {
                    Role::Declaration(s.kind)
                };
                out.symbol(&s.name, role, s.extent, s.owner, format!("{:?}", s.kind));
            }
            out.data = Some(facts);
        } else {
            out.script()
        }
        for (&span, symbol) in &out.symbols {
            let entries = out.names.entry(symbol.name.text.clone()).or_default();
            if data
                && entries.iter().any(|s| {
                    let other = &out.symbols[s];
                    other.owner == symbol.owner
                        && (other.role == symbol.role
                            || matches!(
                                (symbol.role, other.role),
                                (Role::Declaration(_), Role::Declaration(_))
                            ))
                })
            {
                out.diagnostics.push(Diagnostic {
                    span,
                    message: format!("Duplicate name '{}'", symbol.name.text),
                    fix: None,
                });
            }
            entries.push(span);
        }
        out.lines = Lines::new(&out.text);
        out
    }
    fn symbol(
        &mut self,
        name: &Name,
        role: Role,
        extent: Span,
        owner: Option<Span>,
        detail: String,
    ) {
        self.symbols.insert(
            name.span,
            Symbol {
                name: name.clone(),
                role,
                extent,
                owner,
                detail,
                description: String::new(),
                parameters: vec![],
                resource: None,
            },
        );
    }
    fn variants(&mut self, variants: &[sx::Variant], owner: Span) {
        for v in variants {
            self.symbol(
                &v.name,
                Role::Variant,
                v.name.span,
                Some(owner),
                "enum variant".into(),
            );
            for f in &v.fields {
                self.symbol(
                    &f.name,
                    Role::Parameter,
                    f.name.span,
                    Some(v.name.span),
                    ty(&f.ty),
                );
            }
        }
    }
    fn script(&mut self) {
        let parsed = sx::parse(&self.text);
        let checked = analyze(&parsed);
        self.tokens = sx::lex(&self.text, sx::Mode::Script).tokens;
        self.local = checked.references;
        self.types = checked.types;
        self.diagnostics = checked.diagnostics;
        for d in parsed.declarations {
            let parent = d.name.span;
            let mut params = vec![];
            let (role, detail) = match d.kind {
                Decl::Function { args, result, .. } => {
                    for arg in args {
                        let t = ty(&arg.ty);
                        params.push(format!("{}: {t}", arg.name.text));
                        self.symbol(&arg.name, Role::Parameter, arg.name.span, Some(parent), t);
                    }
                    (
                        Role::Function,
                        format!("{}({}) -> {}", d.name.text, params.join(", "), ty(&result)),
                    )
                }
                Decl::Sample {
                    operator,
                    inputs,
                    params: ps,
                    ..
                } => {
                    for n in inputs {
                        self.symbol(&n, Role::Input, n.span, Some(parent), "signal".into())
                    }
                    for p in ps {
                        self.symbol(
                            &p.name,
                            Role::Parameter,
                            p.name.span,
                            Some(parent),
                            ty(&p.ty),
                        );
                        let symbol = self.symbols.get_mut(&p.name.span).unwrap();
                        symbol.description = p.description.unwrap_or_default();
                        let mut t = &p.ty;
                        while let sx::Type::Array(inner) = t {
                            t = inner
                        }
                        if let sx::Type::Named(n) = t {
                            symbol.resource = match n.text.as_str() {
                                "gradient" => Some(Target::Gradient),
                                "marks" => Some(Target::Marks),
                                "curve" | "float" | "int" => Some(Target::Curve),
                                _ => None,
                            };
                        }
                        if let sx::Type::Enum(vs) = p.ty {
                            self.variants(&vs, p.name.span)
                        }
                    }
                    let target = if operator {
                        Target::Operator
                    } else {
                        Target::Effect
                    };
                    (
                        Role::Declaration(target),
                        format!("{target:?} {}", d.name.text),
                    )
                }
                Decl::Enum(vs) => {
                    self.variants(&vs, parent);
                    (Role::Enum, format!("enum {}", d.name.text))
                }
            };
            self.symbol(&d.name, role, d.span, None, detail);
            let sym = self.symbols.get_mut(&parent).unwrap();
            sym.parameters = params;
            sym.description = d.description.unwrap_or_default();
        }
        for def in checked.bindings {
            if self.symbols.contains_key(&def) {
                continue;
            }
            let name = Name {
                text: self.text[def.start..def.end].to_owned(),
                span: def,
            };
            let owner = self
                .symbols
                .range(..def)
                .rev()
                .find(|(_, s)| s.owner.is_none() && s.extent.end >= def.end)
                .map(|(&s, _)| s);
            self.symbols.insert(
                def,
                Symbol {
                    name,
                    role: Role::Local,
                    extent: def,
                    owner,
                    detail: self.types.get(&def).cloned().unwrap_or_default(),
                    description: String::new(),
                    parameters: vec![],
                    resource: None,
                },
            );
        }
    }
}

fn ty(t: &sx::Type) -> String {
    match t {
        sx::Type::Named(n) => n.text.clone(),
        sx::Type::Tuple(xs) => format!("({})", xs.iter().map(ty).collect::<Vec<_>>().join(", ")),
        sx::Type::Array(v) => format!("array<{}>", ty(v)),
        sx::Type::Enum(v) => format!(
            "enum {{ {} }}",
            v.iter()
                .map(|x| x.name.text.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}
