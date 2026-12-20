#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Keyword {
    Effect,
    Operator,
    Fn,
    Let,
    Guard,
    If,
    Else,
    For,
    In,
    Match,
    True,
    False,
    /// Data only, like `From` and `None`.
    Import,
    From,
    None,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LexMode {
    /// Effects, operators and functions: `--` comments.
    Script,
    /// Data documents: no comments; durations, paths and the data keywords.
    Data,
}
impl Keyword {
    pub fn text(self) -> &'static str {
        match self {
            Self::Effect => "effect",
            Self::Operator => "operator",
            Self::Fn => "fn",
            Self::Let => "let",
            Self::Guard => "guard",
            Self::If => "if",
            Self::Else => "else",
            Self::For => "for",
            Self::In => "in",
            Self::Match => "match",
            Self::True => "true",
            Self::False => "false",
            Self::Import => "import",
            Self::From => "from",
            Self::None => "none",
        }
    }
}
impl LexMode {
    /// The words this mode reserves. Data documents reserve only their own,
    /// so fields may be named `effect`, `input` or `in`.
    fn keywords(self) -> &'static [Keyword] {
        match self {
            Self::Script => &[
                Keyword::Effect,
                Keyword::Operator,
                Keyword::Fn,
                Keyword::Let,
                Keyword::Guard,
                Keyword::If,
                Keyword::Else,
                Keyword::For,
                Keyword::In,
                Keyword::Match,
                Keyword::True,
                Keyword::False,
            ],
            Self::Data => &[
                Keyword::Import,
                Keyword::From,
                Keyword::None,
                Keyword::True,
                Keyword::False,
            ],
        }
    }
}

pub fn keyword(text: &str, mode: LexMode) -> Option<Keyword> {
    mode.keywords()
        .iter()
        .copied()
        .find(|keyword| keyword.text() == text)
}
