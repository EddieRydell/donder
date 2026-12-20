#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TextSpan {
    pub start: usize,
    pub end: usize,
}
impl TextSpan {
    pub fn to(self, end: Self) -> Self {
        Self {
            start: self.start,
            end: end.end,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub span: TextSpan,
    pub message: String,
    /// Text that replaces `span` to fix the error, when one spelling is right.
    pub fix: Option<String>,
}

impl Diagnostic {
    pub fn new(span: TextSpan, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
            fix: None,
        }
    }

    pub fn with_fix(mut self, replacement: impl Into<String>) -> Self {
        self.fix = Some(replacement.into());
        self
    }
}
