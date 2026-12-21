use super::*;

pub(super) fn outline(d: &Buffer) -> Value {
    let mut children: BTreeMap<Option<Span>, Vec<Value>> = BTreeMap::new();
    for (&span, s) in d.symbols.iter().rev() {
        let items = children
            .remove(&Some(span))
            .unwrap_or_default()
            .into_iter()
            .rev()
            .collect::<Vec<_>>();
        children.entry(s.owner).or_default().push(json!({
            "name":s.name.text,"detail":s.detail,"kind":s.role.symbol_kind(),
            "range":d.range(s.extent),"selectionRange":d.range(span),"children":items
        }));
    }
    Value::Array(
        children
            .remove(&None)
            .unwrap_or_default()
            .into_iter()
            .rev()
            .collect(),
    )
}

pub(super) fn tokens(w: &Workspace, uri: &Url, range: Option<Range>) -> Value {
    let d = &w.docs[uri];
    let mut data = Vec::<u32>::new();
    let mut prev = Position::default();
    let mut emit = |s: Span, name: &str, default: bool| {
        let mut r = d.range(s);
        if let Some(visible) = range {
            r.start = r.start.max(visible.start);
            r.end = r.end.min(visible.end);
        }
        if r.start >= r.end || r.start.line != r.end.line {
            return;
        }
        let delta = r.start.line - prev.line;
        let col = if delta == 0 {
            r.start.character - prev.character
        } else {
            r.start.character
        };
        data.extend([
            delta,
            col,
            r.end.character - r.start.character,
            TOKENS.iter().position(|x| *x == name).unwrap() as u32,
            u32::from(default),
        ]);
        prev = r.start;
    };
    let lo = range.and_then(|r| d.byte(r.start)).unwrap_or(0);
    let hi = range.and_then(|r| d.byte(r.end)).unwrap_or(d.text.len());
    let mut i = d.tokens.partition_point(|t| t.span.end <= lo);
    let mut cursor = i.checked_sub(1).map_or(0, |j| d.tokens[j].span.end);
    loop {
        let t = d.tokens.get(i);
        let start = t.map_or(d.text.len(), |t| t.span.start);
        if d.data.is_none() {
            for (at, _) in d.text[cursor..start].match_indices("--") {
                let begin = cursor + at;
                if !d.text[cursor..begin]
                    .rsplit(['\n', '\r'])
                    .next()
                    .unwrap_or("")
                    .contains("--")
                {
                    let end = d.text[begin..start]
                        .find(['\n', '\r'])
                        .map_or(start, |n| begin + n);
                    emit(Span { start: begin, end }, "comment", false)
                }
            }
        }
        let Some(t) = t.filter(|t| t.span.start < hi) else {
            break;
        };
        let name = t.text(&d.text);
        let mut default = false;
        let role = match t.kind {
            TokenKind::Text(_) | TokenKind::Path => "string",
            TokenKind::Number | TokenKind::Color(_) | TokenKind::Meters | TokenKind::Seconds => {
                "number"
            }
            TokenKind::Symbol => "operator",
            TokenKind::Word => {
                if let Some(site) = w.site(uri, t.span)
                    && let Some(s) = w.symbol(&site)
                {
                    s.role.token()
                } else if d.data.is_none() && builtins::lookup(name).is_some() {
                    default = true;
                    "function"
                } else if features::keywords(d).contains(&name) {
                    "keyword"
                } else if d.word(i + 1) == ":" {
                    "property"
                } else if d.word(i + 1) == "(" {
                    "function"
                } else if d.word(i + 1) == "." {
                    "namespace"
                } else if i > 0 && d.word(i - 1) == "." {
                    "property"
                } else if name.starts_with(char::is_uppercase)
                    || matches!(
                        name,
                        "int"
                            | "float"
                            | "color"
                            | "bool"
                            | "text"
                            | "array"
                            | "gradient"
                            | "curve"
                            | "marks"
                            | "image"
                            | "font"
                    )
                {
                    "type"
                } else {
                    default = d.data.is_none() && builtins::context(name).is_some();
                    "variable"
                }
            }
        };
        emit(t.span, role, default);
        cursor = t.span.end;
        i += 1;
    }
    json!({"data":data})
}

pub(super) fn format(d: &Buffer, options: &Value) -> Value {
    let formatted = if d.data.is_some() {
        analysis::format(&d.text)
    } else {
        script_format(d, options)
    };
    if let Some(new_text) = formatted
        && new_text != d.text
    {
        let range = d.range(Span {
            start: 0,
            end: d.text.len(),
        });
        return json!([{"range":range,"newText":new_text}]);
    }
    json!([])
}

fn script_format(d: &Buffer, options: &Value) -> Option<String> {
    if !donder_frontend::syntax::parse(&d.text)
        .diagnostics
        .is_empty()
    {
        return None;
    }
    let unit = if options["insertSpaces"] == false {
        "\t".to_owned()
    } else {
        " ".repeat(options["tabSize"].as_u64().unwrap_or(2).clamp(1, 16) as usize)
    };
    let mut out = String::new();
    let mut depth = 0usize;
    let mut prev = "";
    let mut cursor = 0;
    let mut unary = false;
    for t in &d.tokens {
        let word = t.text(&d.text);
        let gap = &d.text[cursor..t.span.start];
        if gap.contains("--") {
            for line in gap.split_inclusive('\n') {
                if line.trim().is_empty() {
                    if !out.ends_with('\n') {
                        out.push('\n')
                    }
                    continue;
                }
                if out.ends_with('\n') || out.is_empty() {
                    out.push_str(&unit.repeat(depth))
                } else {
                    out.push(' ')
                }
                out.push_str(line.trim());
                out.push('\n');
            }
        }
        if word == "}" {
            depth = depth.saturating_sub(1)
        }
        let newline = prev == "{"
            || prev == ";"
            || word == "}"
            || gap.contains('\n')
            || prev == "}" && matches!(word, "effect" | "fn" | "operator" | "enum");
        if newline && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n')
        }
        if out.ends_with('\n') {
            if depth == 0
                && prev == "}"
                && matches!(word, "effect" | "fn" | "operator" | "enum")
                && !gap.contains("--")
            {
                out.push('\n')
            }
            out.push_str(&unit.repeat(depth))
        } else if !out.is_empty()
            && !matches!(word, ")" | "]" | "," | ";" | ":" | ".")
            && !matches!(prev, "(" | "[" | "." | "!")
            && !unary
            && !(matches!(word, "(" | "[")
                && prev.ends_with(|ch: char| {
                    ch.is_ascii_alphanumeric() || matches!(ch, ')' | ']' | '_')
                })
                && !features::keywords(d).contains(&prev))
        {
            out.push(' ')
        }
        unary = word == "-"
            && matches!(
                prev,
                "(" | "["
                    | ","
                    | "="
                    | ":"
                    | "{"
                    | "+"
                    | "-"
                    | "*"
                    | "/"
                    | "in"
                    | ".."
                    | "..="
                    | "->"
                    | "=>"
            );
        out.push_str(word);
        if word == "{" {
            depth += 1
        }
        cursor = t.span.end;
        prev = word;
    }
    let tail = d.text[cursor..].trim();
    if !tail.is_empty() {
        if !out.is_empty() {
            out.push('\n')
        }
        out.push_str(tail)
    }
    if !out.is_empty() {
        out.push('\n')
    }
    let formatted = donder_frontend::syntax::lex(&out, donder_frontend::syntax::Mode::Script);
    (formatted.diagnostics.is_empty()
        && formatted
            .tokens
            .iter()
            .map(|t| t.text(&out))
            .eq(d.tokens.iter().map(|t| t.text(&d.text))))
    .then_some(out)
}
