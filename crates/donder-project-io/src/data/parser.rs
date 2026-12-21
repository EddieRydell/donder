use super::{Declaration, Document, Import, Index, Kind, Value};
use donder_frontend::syntax::{Diagnostic, Mode, Span, Token, TokenKind, lex};
use std::collections::BTreeSet;

/// Visit only delimiter bytes in a deferred body. Braces in file paths
/// and quoted strings never indicate a second top-level declaration.
fn outer_body(source: &str) -> Option<Span> {
    let mut bytes = source.bytes().enumerate();
    let mut start = None;
    let mut level = 0usize;
    while let Some((at, b)) = bytes.next() {
        match b {
            b'<' => {
                bytes.find(|&(_, c)| c == b'>')?;
            }
            b'"' => loop {
                match bytes.next()?.1 {
                    b'\\' => {
                        bytes.next()?;
                    }
                    b'"' => break,
                    _ => {}
                }
            },
            b'{' => {
                start.get_or_insert(at);
                level += 1;
            }
            b'}' => {
                level = level.checked_sub(1)?;
                if level == 0 {
                    return source[at + 1..].trim().is_empty().then_some(Span {
                        start: start?,
                        end: at + 1,
                    });
                }
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn deferred(source: &str) -> Option<Index> {
    if source.len() < 64 * 1024 {
        return None;
    }
    let body = outer_body(source)?;
    let mut p = Parser::new(&source[..body.start]);
    let imports = p.imports();
    let start = p.span().start;
    if !p.eat("Sequence") {
        return None;
    }
    let name = p.object().ok()?;
    if !p.done() || !p.diagnostics.is_empty() {
        return None;
    }
    Some(Index {
        imports,
        name,
        span: Span {
            start,
            end: body.end,
        },
    })
}

pub(crate) fn parse(source: &str) -> Result<Document, Vec<Diagnostic>> {
    let (doc, errors, _) = recover(source);
    if errors.is_empty() {
        Ok(doc)
    } else {
        Err(errors)
    }
}

pub(crate) fn recover(source: &str) -> (Document, Vec<Diagnostic>, Vec<Token>) {
    let mut p = Parser::new(source);
    let imports = p.imports();
    let mut declarations = vec![];
    while !p.done() {
        let before = p.at;
        match p.declaration() {
            Ok(d) => declarations.push(d),
            Err(()) => {
                if p.at == before {
                    p.at += 1;
                }
                while !p.done() && !p.at_declaration() {
                    p.at += 1
                }
            }
        }
    }
    p.diagnostics.sort_by_key(|d| d.span);
    (
        Document {
            imports,
            declarations,
        },
        p.diagnostics,
        p.tokens,
    )
}

struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    at: usize,
    diagnostics: Vec<Diagnostic>,
}

type Parsed<T> = Result<T, ()>;

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Self {
        let stream = lex(source, Mode::Data);
        Self {
            source,
            tokens: stream.tokens,
            at: 0,
            diagnostics: stream.diagnostics,
        }
    }
    fn done(&self) -> bool {
        self.at >= self.tokens.len()
    }
    fn token(&self) -> Option<&TokenKind> {
        self.tokens.get(self.at).map(|t| &t.kind)
    }
    fn word(&self) -> &'a str {
        self.tokens.get(self.at).map_or("", |t| t.text(self.source))
    }
    fn span(&self) -> Span {
        self.tokens.get(self.at).map_or(
            Span {
                start: self.source.len(),
                end: self.source.len(),
            },
            |t| t.span,
        )
    }
    fn through(&self, start: usize) -> Span {
        Span {
            start,
            end: self.tokens[self.at - 1].span.end,
        }
    }
    fn issue(&mut self, span: Span, message: impl Into<String>, fix: Option<String>) {
        self.diagnostics.push(Diagnostic {
            span,
            message: message.into(),
            fix,
        })
    }
    fn fail(&mut self, message: impl Into<String>) {
        self.issue(self.span(), message, None)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.word() != s {
            return false;
        }
        self.at += 1;
        true
    }
    fn expect(&mut self, s: &str) -> Parsed<()> {
        if self.eat(s) {
            return Ok(());
        }
        let start = self.span().start;
        self.issue(
            Span { start, end: start },
            format!("Expected '{s}'"),
            Some(s.into()),
        );
        Err(())
    }
    fn at_declaration(&self) -> bool {
        self.word().starts_with(char::is_uppercase)
            && self
                .tokens
                .get(self.at + 1)
                .is_some_and(|t| t.kind == TokenKind::Word)
            && self
                .tokens
                .get(self.at + 2)
                .is_some_and(|t| t.text(self.source) == "{")
    }
    fn name(&mut self) -> Parsed<&'a str> {
        if self.token() != Some(&TokenKind::Word) {
            self.fail("Expected a name");
            return Err(());
        }
        let word = self.word();
        self.at += 1;
        Ok(word)
    }
    fn object(&mut self) -> Parsed<String> {
        let at = self.span();
        let name = self.name()?;
        if matches!(name, "import" | "from" | "none" | "true" | "false")
            || name.bytes().any(|c| c.is_ascii_uppercase())
        {
            self.issue(at, "Expected a non-keyword snake_case name", None);
        }
        Ok(name.into())
    }
    fn path(&mut self) -> Parsed<String> {
        if self.token() != Some(&TokenKind::Path) {
            self.fail("Expected a path in angle brackets");
            return Err(());
        }
        let path = self.word();
        if path.len() == 2 {
            self.fail("Expected a nonempty path")
        }
        self.at += 1;
        Ok(path[1..path.len() - 1].to_owned())
    }
    fn import(&mut self) -> Parsed<Import> {
        let start = self.span().start;
        self.expect("import")?;
        let alias = self.object()?;
        self.expect("from")?;
        let mut paths = vec![self.path()?];
        while self.eat(",") && self.word() != ";" {
            paths.push(self.path()?)
        }
        self.expect(";")?;
        Ok(Import {
            alias,
            paths,
            span: self.through(start),
        })
    }
    fn imports(&mut self) -> Vec<Import> {
        let mut result = vec![];
        while self.word() == "import" {
            match self.import() {
                Ok(i) => result.push(i),
                Err(()) => {
                    while !self.done()
                        && !self.at_declaration()
                        && self.word() != "import"
                        && !self.eat(";")
                    {
                        self.at += 1
                    }
                }
            }
        }
        result
    }
    fn declaration(&mut self) -> Parsed<Declaration> {
        let start = self.span().start;
        if !self.word().starts_with(char::is_uppercase) {
            self.fail("Expected a PascalCase declaration type");
            return Err(());
        }
        let tag = self.name()?;
        let name = self.object()?;
        let fields = self.fields(1)?;
        let span = self.through(start);
        let value = Value {
            span,
            kind: Kind::Record(tag.into(), fields),
        };
        Ok(Declaration { name, value, span })
    }

    // Recover at a sibling, leaving a mismatched closer for its parent.
    fn series<T>(
        &mut self,
        close: &str,
        mut item: impl FnMut(&mut Self) -> Parsed<T>,
    ) -> Parsed<Vec<T>> {
        let mut result = vec![];
        loop {
            if self.eat(close) {
                return Ok(result);
            }
            if self.done() || self.at_declaration() || matches!(self.word(), "]" | "}" | ")") {
                self.expect(close)?;
            }
            match item(self) {
                Ok(v) => result.push(v),
                Err(()) => {
                    while !self.done()
                        && !self.at_declaration()
                        && !matches!(self.word(), "," | ")" | "]" | "}")
                    {
                        self.at += 1
                    }
                }
            }
            if self.eat(close) {
                return Ok(result);
            }
            if !self.done() && !matches!(self.word(), "]" | "}" | ")") {
                let _ = self.expect(",");
            }
        }
    }
    fn fields(&mut self, depth: usize) -> Parsed<Vec<(String, Value)>> {
        self.expect("{")?;
        let mut names = BTreeSet::new();
        self.series("}", |p| {
            let at = p.span();
            let name = p.name()?;
            if !names.insert(name) {
                p.issue(at, format!("Duplicate field '{name}'"), None)
            }
            p.expect(":")?;
            let value = p.value(depth + 1)?;
            Ok((name.into(), value))
        })
    }
    fn value(&mut self, depth: usize) -> Parsed<Value> {
        if depth > 128 {
            self.fail("Value nested more than 128 levels");
            return Err(());
        }
        let start = self.span().start;
        let kind = match self.token() {
            Some(TokenKind::Color(rgb)) => {
                let value = *rgb;
                self.at += 1;
                Kind::Color(value)
            }
            Some(TokenKind::Text(s)) => {
                let value = s.clone();
                self.at += 1;
                Kind::Text(value)
            }
            Some(TokenKind::Path) => Kind::Path(self.path()?),
            Some(TokenKind::Word) => match self.name()? {
                "true" => Kind::Bool(true),
                "false" => Kind::Bool(false),
                "none" => Kind::None,
                name if name.starts_with(char::is_uppercase) => {
                    let fields = if self.word() == "{" {
                        let fields = self.fields(depth)?;
                        if fields.is_empty() {
                            self.issue(
                                self.through(start),
                                "A fieldless variant must be bare",
                                Some(name.into()),
                            )
                        }
                        fields
                    } else {
                        vec![]
                    };
                    Kind::Record(name.into(), fields)
                }
                name => {
                    let mut parts = vec![name.to_owned()];
                    while self.eat(".") {
                        parts.push(self.name()?.into())
                    }
                    Kind::Ref(parts)
                }
            },
            _ => match self.word() {
                "{" => Kind::Map(self.fields(depth)?),
                "[" => {
                    self.at += 1;
                    Kind::List(self.series("]", |p| p.value(depth + 1))?)
                }
                "(" => {
                    self.at += 1;
                    let values = self.series(")", |p| p.value(depth + 1))?;
                    if values.len() < 2 {
                        self.issue(
                            self.through(start),
                            "Tuples require at least two items",
                            None,
                        )
                    }
                    Kind::Tuple(values)
                }
                _ => self.number(start)?,
            },
        };
        Ok(Value {
            kind,
            span: self.through(start),
        })
    }
    fn number(&mut self, start: usize) -> Parsed<Kind> {
        let negative = self.eat("-");
        let word = self.word();
        let sign = if negative { "-" } else { "" };
        let result = match self.token() {
            Some(TokenKind::Number) => {
                let signed = if negative {
                    format!("{sign}{word}")
                } else {
                    word.to_owned()
                };
                decimal(&signed)
            }
            Some(TokenKind::Seconds) if !negative => scaled(word, 9).map(Kind::Duration),
            Some(TokenKind::Meters) => scaled(word, 6).and_then(|n| {
                let value = if negative { -(n as i128) } else { n as i128 };
                i64::try_from(value).ok().map(Kind::Distance)
            }),
            _ => {
                self.fail("Expected a data value");
                return Err(());
            }
        };
        self.at += 1;
        result.ok_or_else(|| {
            self.issue(
                self.through(start),
                "Number outside its range or unit precision",
                None,
            )
        })
    }
}

fn decimal(word: &str) -> Option<Kind> {
    if let Ok(v) = word.parse::<i64>() {
        return Some(Kind::Integer(v));
    }
    let value = word.parse::<f32>().ok().filter(|v| v.is_finite())?;
    if let Some((whole, fraction)) = word.split_once('.')
        && fraction.trim_end_matches('0').is_empty()
        && let Ok(i) = whole.parse::<i64>()
        && value as i128 != i as i128
    {
        return Some(Kind::Integer(i));
    }
    Some(Kind::Float(value))
}

// Parse fixed units before any binary floating conversion. Trailing zeros
// do not reduce the largest representable physical value.
fn scaled(token: &str, places: u32) -> Option<u64> {
    let raw = &token[..token.len() - 1];
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    let digits = fraction.trim_end_matches('0');
    let shift = places.checked_sub(digits.len().try_into().ok()?)?;
    let magnitude = whole.parse::<u64>().ok()?.checked_mul(10u64.pow(places))?;
    if digits.is_empty() {
        Some(magnitude)
    } else {
        magnitude.checked_add(digits.parse::<u64>().ok()? * 10u64.pow(shift))
    }
}
