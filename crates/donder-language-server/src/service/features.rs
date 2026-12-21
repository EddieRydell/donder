use super::*;

const SCRIPT: &[&str] = &[
    "effect",
    "fn",
    "operator",
    "param",
    "input",
    "sample",
    "enum",
    "if",
    "else",
    "match",
    "let",
    "guard",
    "in",
    "for",
    "true",
    "false",
    "around",
    "as",
    "scan",
    "backward",
    "forward",
    "extended",
    "mirrored",
    "table",
    "table_sum",
    "sum",
    "first",
    "last",
    "all",
    "any",
];
const DATA: &[&str] = &["import", "from", "true", "false", "none"];
pub(super) fn keywords(d: &Buffer) -> &'static [&'static str] {
    if d.data.is_some() { DATA } else { SCRIPT }
}
pub(super) fn schema(name: &str) -> impl Iterator<Item = &'static codec::Variant> {
    codec::SCHEMA
        .iter()
        .flat_map(|s| s.variants)
        .filter(move |v| v.name == name)
}
pub(super) fn container(d: &Buffer, at: usize) -> Option<usize> {
    let end = d.tokens.partition_point(|t| t.span.start < at);
    let mut depth = 0;
    for i in (0..end).rev() {
        match d.word(i) {
            "}" | "]" | ")" => depth += 1,
            "{" | "[" | "(" if depth > 0 => depth -= 1,
            "{" | "[" | "(" => return Some(i),
            _ => (),
        }
    }
    None
}
fn fields(d: &Buffer, open: usize) -> Option<&'static [codec::Field]> {
    if d.word(open) != "{" {
        return None;
    }
    let tag = d.word(open.checked_sub(1)?);
    let declaration = open.checked_sub(2).map(|i| d.word(i));
    if let Some(r) = codec::SCHEMA
        .iter()
        .find(|s| matches!(s.role, codec::Role::Declaration(_)) && Some(s.name) == declaration)
    {
        return Some(r.variants[0].fields);
    }
    schema(tag).last().map(|v| v.fields)
}
pub(super) fn complete(w: &Workspace, uri: &Url, at: usize) -> Value {
    let d = &w.docs[uri];
    let mut items = BTreeMap::new();
    let mut add = |name: &str, kind: u8, detail: &str, docs: &str| {
        items.insert(
            name.to_owned(),
            json!({"label":name,"kind":kind,"detail":detail,"documentation":docs}),
        );
    };
    let before = d.text[..at].trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    let prefix = before.strip_suffix('.').and_then(|s| {
        s.rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
    });
    if let Some(prefix) = prefix {
        if d.data.is_some() {
            for file in w.qualified(uri, prefix) {
                if let Some(other) = w.docs.get(&file) {
                    for s in other
                        .symbols
                        .values()
                        .filter(|s| matches!(s.role, Role::Declaration(_)))
                    {
                        add(&s.name.text, 18, &s.detail, &s.description)
                    }
                }
            }
            if prefix == "layers" {
                for s in d
                    .symbols
                    .values()
                    .filter(|s| s.role == Role::Member(donder_model::data::Target::Layer))
                {
                    add(&s.name.text, 18, &s.detail, "")
                }
            }
        } else {
            for c in builtins::CONTEXT {
                if let Some((root, member)) = c.name.split_once('.')
                    && root == prefix
                {
                    add(member, 5, &format!("{:?}", c.kind), c.description)
                }
            }
        }
        return Value::Array(items.into_values().collect());
    }
    for kw in keywords(d) {
        add(kw, 14, "keyword", "")
    }
    if d.data.is_none() {
        for f in builtins::BUILTINS {
            add(f.name, 3, &f.signatures[0].render(f.name), f.description)
        }
        for c in builtins::CONTEXT {
            add(c.name, 6, &format!("{:?}", c.kind), c.description)
        }
        for ty in [
            "int", "float", "bool", "color", "text", "array", "gradient", "curve", "font", "image",
            "marks",
        ] {
            add(ty, 7, "type", "")
        }
    } else {
        for r in codec::SCHEMA {
            for v in r.variants {
                add(v.name, if r.is_enum { 20 } else { 7 }, r.name, "")
            }
        }
        if let Some(open) = container(d, at) {
            if let Some(shape) = fields(d, open) {
                for f in shape {
                    add(f.name, 5, &f.ty.to_string(), "")
                }
            }
            if open >= 2
                && d.word(open - 2) == "params"
                && let Some(s) = d.data.as_ref()
                && let Some(function) = s.references.iter().rev().find(|r| {
                    matches!(
                        r.scope,
                        analysis::Scope::Object(
                            donder_model::data::Target::Effect
                                | donder_model::data::Target::Operator
                        )
                    ) && r.parts[0].span.start < d.tokens[open].span.start
                })
                && let Some(Site(file, owner)) = w.site(uri, function.parts.last().unwrap().span)
            {
                for p in w.docs[&file]
                    .symbols
                    .values()
                    .filter(|p| p.owner == Some(owner) && p.role == Role::Parameter)
                {
                    add(&p.name.text, 5, &p.detail, &p.description)
                }
            }
        }
    }
    for s in d.symbols.values() {
        if let Some(owner) = s.owner
            && let Some(parent) = d.symbols.get(&owner)
            && !matches!(s.role, Role::Member(_))
            && !(parent.extent.start <= at && at <= parent.extent.end)
        {
            continue;
        }
        if s.role == Role::Local && s.name.span.end > at {
            continue;
        }
        add(
            &s.name.text,
            match s.role {
                Role::Function => 3,
                Role::Variant => 20,
                Role::Member(_) => 18,
                _ => 6,
            },
            &s.detail,
            &s.description,
        )
    }
    Value::Array(items.into_values().collect())
}

pub(super) fn hover(w: &Workspace, uri: &Url, at: usize) -> Value {
    let d = &w.docs[uri];
    let Some((idx, t)) = d.token(at) else {
        return Value::Null;
    };
    let name = t.text(&d.text);
    let value = if let Some(site) = w.site(uri, t.span)
        && let Some(s) = w.symbol(&site)
    {
        format!("`{}` {}\n\n{}", s.name.text, s.detail, s.description)
    } else if d.data.is_none()
        && let Some(f) = builtins::lookup(name)
    {
        let sig = f
            .signatures
            .iter()
            .map(|s| format!("`{}`", s.render(name)))
            .collect::<Vec<_>>()
            .join("\n\n");
        format!("{sig}\n\n{}", f.description)
    } else if d.data.is_none()
        && let Some(c) = builtins::context(name).or_else(|| {
            idx.checked_sub(2)
                .filter(|_| d.word(idx - 1) == ".")
                .and_then(|i| builtins::context(&format!("{}.{name}", d.word(i))))
        })
    {
        format!("`{}` {:?}\n\n{}", c.name, c.kind, c.description)
    } else if d.data.is_some()
        && let Some(f) = container(d, at)
            .and_then(|i| fields(d, i))
            .and_then(|fs| fs.iter().find(|f| f.name == name))
    {
        format!("`{}: {}`", name, f.ty)
    } else if let Some(ty) = d.types.get(&t.span) {
        format!("`{ty}`")
    } else {
        return Value::Null;
    };
    json!({"range":d.range(t.span),"contents":{"kind":"markdown","value":value}})
}

pub(super) fn signature(d: &Buffer, at: usize) -> Value {
    let Some(open) = container(d, at) else {
        return Value::Null;
    };
    if open == 0 {
        return Value::Null;
    }
    let mut active = 0;
    let mut depth = 0;
    for t in d.tokens[open + 1..]
        .iter()
        .take_while(|t| t.span.start < at)
    {
        match t.text(&d.text) {
            "[" | "(" | "{" => depth += 1,
            "]" | ")" | "}" => depth -= 1,
            "," if depth == 0 => active += 1,
            _ => (),
        }
    }
    let name = d.word(open - 1);
    let mut signatures = vec![];
    let mut add = |label: &str, params: Vec<String>, desc: &str| {
        let parameters = params
            .iter()
            .map(|p| json!({"label":p}))
            .collect::<Vec<_>>();
        signatures.push(json!({"label":label,"parameters":parameters,"documentation":desc}))
    };
    if d.data.is_some() {
        if let Some(fs) = fields(d, open) {
            let params = fs
                .iter()
                .map(|f| format!("{}: {}", f.name, f.ty))
                .collect::<Vec<_>>();
            add(&format!("{name} {{ {} }}", params.join(", ")), params, "");
        }
    } else if d.word(open) == "(" {
        if let Some(f) = builtins::lookup(name) {
            for sig in f.signatures {
                add(
                    &sig.render(name),
                    sig.parameters
                        .iter()
                        .map(|p| format!("{}: {}", p.name, p.ty))
                        .collect(),
                    f.description,
                )
            }
        } else if let Some(f) = d
            .symbols
            .values()
            .find(|s| s.role == Role::Function && s.name.text == name)
        {
            add(&f.detail, f.parameters.clone(), &f.description)
        }
    }
    if signatures.is_empty() {
        return Value::Null;
    }
    json!({"signatures":signatures,"activeSignature":0,"activeParameter":active})
}
