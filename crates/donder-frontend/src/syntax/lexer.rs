use super::{Diagnostic, Span};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Script,
    Data,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub span: Span,
    pub kind: TokenKind,
}
impl Token {
    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.span.start..self.span.end]
    }
}

/// Retain exact decimal spelling for data fields with physical units.
/// Signs remain separate so the script parser can apply power precedence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Word,
    Number,
    Seconds,
    Meters,
    Text(String),
    Color([u8; 3]),
    Path,
    Symbol,
}
#[derive(Clone, Debug)]
pub struct Lexed {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

struct Lexer<'a> {
    source: &'a str,
    mode: Mode,
    start: usize,
    pos: usize,
    out: Lexed,
}
impl Lexer<'_> {
    fn rest(&self) -> &str {
        &self.source[self.pos..]
    }
    fn text(&self) -> &str {
        &self.source[self.start..self.pos]
    }
    fn span(&self) -> Span {
        Span {
            start: self.start,
            end: self.pos,
        }
    }
    fn take(&mut self) -> Option<char> {
        let ch = self.rest().chars().next()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }
    fn scan(&mut self, test: impl Fn(u8) -> bool) {
        while self.rest().as_bytes().first().is_some_and(|&b| test(b)) {
            self.pos += 1;
        }
    }
    fn diagnostic(&mut self, msg: &str, fix: Option<String>) {
        self.out.diagnostics.push(Diagnostic {
            span: self.span(),
            message: msg.into(),
            fix,
        })
    }
    fn string(&mut self) -> Option<TokenKind> {
        let mut value = String::new();
        while let Some(ch) = self.take() {
            match ch {
                '"' => return Some(TokenKind::Text(value)),
                '\n' | '\r' => {
                    self.pos -= 1;
                    break;
                }
                '\\' => {
                    let start = self.pos - 1;
                    match self.take() {
                        Some('n') => value.push('\n'),
                        Some('t') => value.push('\t'),
                        Some(c @ ('\\' | '"')) => value.push(c),
                        Some('\n' | '\r') => {
                            self.pos -= 1;
                            break;
                        }
                        None => break,
                        Some(_) => self.out.diagnostics.push(Diagnostic {
                            span: Span {
                                start,
                                end: self.pos,
                            },
                            message: "Invalid string escape".into(),
                            fix: None,
                        }),
                    }
                }
                c => value.push(c),
            }
        }
        self.diagnostic("Missing closing quote", Some(format!("{}\"", self.text())));
        None
    }
    fn number(&mut self) -> TokenKind {
        self.scan(|c| c.is_ascii_digit());
        // A dot followed by a tuple projection is never part of its
        // numeric index. This keeps a.1.0 distinct from the decimal 1.0.
        if self.rest().starts_with('.')
            && self
                .rest()
                .as_bytes()
                .get(1)
                .is_some_and(u8::is_ascii_digit)
            && !self
                .out
                .tokens
                .last()
                .is_some_and(|t| t.text(self.source) == ".")
        {
            self.pos += 1;
            self.scan(|c| c.is_ascii_digit());
        }
        if self.mode == Mode::Data {
            if self.rest().starts_with('s') {
                self.pos += 1;
                return TokenKind::Seconds;
            }
            if self.rest().starts_with('m') {
                self.pos += 1;
                return TokenKind::Meters;
            }
        }
        TokenKind::Number
    }
    fn token(&mut self, c: char) -> Option<TokenKind> {
        let data = self.mode == Mode::Data;
        match c {
            c if c.is_whitespace() => return None,
            '-' if self.rest().starts_with('-') => {
                self.pos += 1;
                if data {
                    self.diagnostic("Comments are not allowed in data documents", None)
                }
                let end = self.rest().find(['\n', '\r']).unwrap_or(self.rest().len());
                self.pos += end;
                return None;
            }
            '"' => return self.string(),
            '<' if data => {
                let end = self
                    .rest()
                    .find(['<', '>', '\n', '\r'])
                    .unwrap_or(self.rest().len());
                self.pos += end;
                if self.rest().starts_with('>') {
                    self.pos += 1;
                    return Some(TokenKind::Path);
                }
                self.diagnostic("Expected '>' to close the path", None);
                return None;
            }
            '#' => {
                self.scan(|b| b.is_ascii_alphanumeric() || b == b'_');
                let text = self.text();
                if text.len() != 7 || !text.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) {
                    self.diagnostic("A color needs exactly six hexadecimal digits", None);
                    return None;
                }
                let rgb = std::array::from_fn(|i| {
                    u8::from_str_radix(&text[1 + 2 * i..3 + 2 * i], 16).expect("hex pair")
                });
                if data && text.bytes().any(|b| b.is_ascii_uppercase()) {
                    self.diagnostic(
                        "Use lowercase hexadecimal digits in data",
                        Some(text.to_ascii_lowercase()),
                    );
                }
                return Some(TokenKind::Color(rgb));
            }
            '0'..='9' => return Some(self.number()),
            'a'..='z' | 'A'..='Z' | '_' => {
                self.scan(|b| b.is_ascii_alphanumeric() || b == b'_');
                return Some(TokenKind::Word);
            }
            _ => {}
        }
        if !data {
            let tail = &self.source[self.start..];
            if let Some(op) = [
                "..=", "..", "**", "//", "->", "=>", "==", "!=", "<=", ">=", "&&", "||",
            ]
            .into_iter()
            .find(|op| tail.starts_with(op))
            {
                self.pos = self.start + op.len();
                return Some(TokenKind::Symbol);
            }
        }
        if "{}()[]:;,-.".contains(c) || !data && "+*/%=!<>".contains(c) {
            return Some(TokenKind::Symbol);
        }
        self.diagnostic(&format!("Unexpected character '{c}'"), None);
        None
    }
}
pub fn lex(source: &str, mode: Mode) -> Lexed {
    let mut lexer = Lexer {
        source,
        mode,
        start: 0,
        pos: 0,
        out: Lexed {
            tokens: vec![],
            diagnostics: vec![],
        },
    };
    while let Some(c) = lexer.take() {
        if let Some(kind) = lexer.token(c) {
            lexer.out.tokens.push(Token {
                kind,
                span: lexer.span(),
            });
        }
        lexer.start = lexer.pos;
    }
    lexer.out
}
