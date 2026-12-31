//! Recursive-descent parser. A syntax error abandons its declaration and
//! parsing resumes at the next one, so one source can report several errors.
//! Syntax trees are at most [`MAX_NESTING`] levels deep, so checking and
//! dropping them cannot exhaust the stack.
use super::ast::*;
use super::lexer::{ContextualKeyword, Keyword, TextSpan, Token, TokenKind, lex};
use crate::Diagnostic;
use donder_language::Reducer;
use donder_language::values::Color;
use donder_language::values::Identifier;
use donder_language::{Direction, Edges};

const MAX_NESTING: usize = 128;

pub(crate) fn parse(source: &str) -> Result<Module, Vec<Diagnostic>> {
    let (module, diagnostics) = parse_partial(source);
    if diagnostics.is_empty() {
        Ok(module)
    } else {
        Err(diagnostics)
    }
}

/// Every declaration and function that parses, and the errors of those that
/// do not; the language server analyzes what parsed while one is half-typed.
pub(crate) fn parse_partial(source: &str) -> (Module, Vec<Diagnostic>) {
    let mut parser = Parser {
        source,
        tokens: lex(source),
        position: 0,
        depth: 0,
    };
    let mut declarations = Vec::new();
    let mut functions = Vec::new();
    let mut enums = Vec::new();
    let mut diagnostics = Vec::new();
    while parser.peek().kind != TokenKind::Eof {
        parser.depth = 0;
        let parsed = if parser.at(TokenKind::Keyword(Keyword::Fn)) {
            parser.function().map(|function| functions.push(function))
        } else if parser.at_enum() {
            parser
                .enum_declaration()
                .map(|declaration| enums.push(declaration))
        } else {
            parser
                .declaration()
                .map(|declaration| declarations.push(declaration))
        };
        if let Err(diagnostic) = parsed {
            diagnostics.push(diagnostic);
            parser.recover();
        }
    }
    (
        Module {
            declarations,
            functions,
            enums,
        },
        diagnostics,
    )
}

type Parsed<T> = Result<T, Diagnostic>;

struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    position: usize,
    /// Syntax tree levels open at the current token.
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Token {
        self.tokens[self.position]
    }

    fn peek_at(&self, offset: usize) -> Token {
        self.tokens[(self.position + offset).min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) -> Token {
        let token = self.peek();
        if token.kind != TokenKind::Eof {
            self.position += 1;
        }
        token
    }

    fn previous_span(&self) -> TextSpan {
        self.tokens[self.position.saturating_sub(1)].span
    }

    fn at(&self, kind: TokenKind) -> bool {
        self.peek().kind == kind
    }

    fn eat(&mut self, kind: TokenKind) -> bool {
        let matched = self.at(kind);
        if matched {
            self.advance();
        }
        matched
    }

    fn expect(&mut self, kind: TokenKind, what: &str) -> Parsed<Token> {
        if self.at(kind) {
            Ok(self.advance())
        } else {
            Err(self.unexpected(what))
        }
    }

    fn unexpected(&self, what: &str) -> Diagnostic {
        let token = self.peek();
        match token.kind {
            TokenKind::Error(error) => Diagnostic::new(token.span, error.message()),
            TokenKind::Eof => Diagnostic::new(
                token.span,
                format!("expected {what}, found the end of the source"),
            ),
            TokenKind::SlashSlash => Diagnostic::new(
                token.span,
                format!("expected {what}, found `//`; comments start with `--`, and `//` divides"),
            )
            .with_fix("--"),
            _ => Diagnostic::new(
                token.span,
                format!("expected {what}, found `{}`", self.text(token.span)),
            ),
        }
    }

    /// Open one more syntax tree level at the current token.
    fn nest(&mut self) -> Parsed<()> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(Diagnostic::new(
                self.peek().span,
                format!("syntax nesting exceeds {MAX_NESTING} levels"),
            ));
        }
        Ok(())
    }

    fn text(&self, span: TextSpan) -> &str {
        &self.source[span.start..span.end]
    }

    /// Skip to the next declaration keyword.
    fn recover(&mut self) {
        self.advance();
        while !matches!(
            self.peek().kind,
            TokenKind::Eof | TokenKind::Keyword(Keyword::Effect | Keyword::Operator | Keyword::Fn)
        ) && !self.at_enum()
        {
            self.advance();
        }
    }

    /// `enum Name` at the top level, where `enum` starts a declaration.
    fn at_enum(&self) -> bool {
        let token = self.peek();
        token.kind == TokenKind::Identifier
            && self.text(token.span) == crate::builtins::ENUM_WORD
            && self.peek_at(1).kind == TokenKind::Identifier
    }

    fn enum_declaration(&mut self) -> Parsed<EnumDeclaration> {
        let start = self.advance().span;
        let name = self.name("an enum name")?;
        let description = self.description()?;
        let options = self.enum_options()?;
        Ok(EnumDeclaration {
            name,
            description,
            options,
            span: start.to(self.previous_span()),
        })
    }

    /// `{ Option, Option { field: type = default }, ... }`.
    fn enum_options(&mut self) -> Parsed<Vec<EnumOption>> {
        self.expect(TokenKind::LeftBrace, "`{`")?;
        let mut options = vec![self.enum_option()?];
        while self.eat(TokenKind::Comma) {
            if self.at(TokenKind::RightBrace) {
                break;
            }
            options.push(self.enum_option()?);
        }
        self.expect(TokenKind::RightBrace, "`}`")?;
        Ok(options)
    }

    fn name(&mut self, what: &str) -> Parsed<Name> {
        let token = self.expect(TokenKind::Identifier, what)?;
        Ok(Name {
            name: Identifier::new(self.text(token.span).to_string())
                .unwrap_or_else(|_| unreachable!("identifier tokens are valid identifiers")),
            span: token.span,
        })
    }

    fn declaration(&mut self) -> Parsed<Declaration> {
        let start = self.peek().span;
        let kind = match self.peek().kind {
            TokenKind::Keyword(Keyword::Effect) => DeclarationKind::Effect,
            TokenKind::Keyword(Keyword::Operator) => DeclarationKind::Operator,
            _ => return Err(self.unexpected("`effect`, `operator`, `fn` or `enum`")),
        };
        self.advance();
        let name = self.name("a declaration name")?;
        let description = self.description()?;
        self.expect(TokenKind::LeftBrace, "`{`")?;
        let mut params = Vec::new();
        let mut inputs = Vec::new();
        let mut sample = None;
        // Member words are reserved only where a member starts.
        loop {
            let token = self.peek();
            match (token.kind, self.word(token)) {
                (TokenKind::RightBrace, _) => break,
                (_, Some(ContextualKeyword::Param)) => {
                    self.advance();
                    params.push(self.param()?);
                }
                (_, Some(ContextualKeyword::Input)) => {
                    self.advance();
                    inputs.push(self.name("an input name")?);
                    self.expect(TokenKind::Semicolon, "`;`")?;
                }
                (_, Some(ContextualKeyword::Sample)) => {
                    let keyword = self.advance();
                    if sample.is_some() {
                        return Err(Diagnostic::new(
                            keyword.span,
                            "a declaration has one `sample` block",
                        ));
                    }
                    sample = Some(self.block()?);
                }
                _ => return Err(self.unexpected("`param`, `input`, `sample` or `}`")),
            }
        }
        let end = self.advance().span;
        Ok(Declaration {
            kind,
            name,
            description,
            params,
            inputs,
            sample,
            span: start.to(end),
        })
    }

    fn function(&mut self) -> Parsed<Function> {
        let start = self.expect(TokenKind::Keyword(Keyword::Fn), "`fn`")?.span;
        let name = self.name("a function name")?;
        let description = self.description()?;
        self.expect(TokenKind::LeftParen, "`(`")?;
        let mut args = Vec::new();
        while !self.at(TokenKind::RightParen) {
            let arg = self.name("an argument name")?;
            self.expect(TokenKind::Colon, "`:` and a type")?;
            args.push((arg, self.type_expr()?));
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RightParen, "`)`")?;
        self.expect(TokenKind::Arrow, "`->` and the result type")?;
        let result = self.type_expr()?;
        let body = self.block()?;
        Ok(Function {
            name,
            description,
            args,
            result,
            span: start.to(body.span),
            body,
        })
    }

    fn param(&mut self) -> Parsed<Param> {
        let param = self.member("a parameter name")?;
        self.expect(TokenKind::Semicolon, "`;`")?;
        Ok(param)
    }

    /// A parameter or an enum option's field, without its terminator: a name,
    /// type, optional range, default and description.
    fn member(&mut self, what: &str) -> Parsed<Param> {
        let name = self.name(what)?;
        self.expect(TokenKind::Colon, "`:` and a type")?;
        let ty = self.type_expr()?;
        let range = if self.eat(TokenKind::Keyword(Keyword::In)) {
            let min = self.literal()?;
            self.expect(TokenKind::DotDot, "`..`")?;
            Some((min, self.literal()?))
        } else {
            None
        };
        let default = if self.eat(TokenKind::Equals) {
            Some(self.literal()?)
        } else {
            None
        };
        let description = self.description()?;
        Ok(Param {
            name,
            ty,
            range,
            default,
            description,
        })
    }

    /// An optional description string: `effect Pulse "Swells and fades." {`.
    fn description(&mut self) -> Parsed<Option<String>> {
        if !self.at(TokenKind::String) {
            return Ok(None);
        }
        let token = self.advance();
        crate::data::literal::string(self.text(token.span))
            .map(Some)
            .map_err(|message| Diagnostic::new(token.span, message))
    }

    fn type_expr(&mut self) -> Parsed<TypeExpr> {
        if self.at(TokenKind::LeftParen) {
            let start = self.advance().span;
            self.nest()?;
            let mut items = vec![self.type_expr()?];
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RightParen) {
                    break;
                }
                items.push(self.type_expr()?);
            }
            self.depth -= 1;
            let end = self.expect(TokenKind::RightParen, "`)`")?.span;
            if items.len() < 2 {
                return Err(Diagnostic::new(
                    start.to(end),
                    "a tuple type has at least two items, like `(float, float)`",
                ));
            }
            return Ok(TypeExpr {
                kind: TypeKind::Tuple(items),
                span: start.to(end),
            });
        }
        let name = self.name("a type")?;
        let kind = match name.name.as_str() {
            crate::builtins::ENUM_WORD => TypeKind::Enum(self.enum_options()?),
            crate::builtins::ARRAY_WORD => {
                self.expect(TokenKind::Less, "`<`")?;
                self.nest()?;
                let item = self.type_expr()?;
                self.depth -= 1;
                self.expect(TokenKind::Greater, "`>`")?;
                TypeKind::Array(Box::new(item))
            }
            _ => TypeKind::Named(name.name),
        };
        Ok(TypeExpr {
            kind,
            span: name.span.to(self.previous_span()),
        })
    }

    /// An enum option and its fields, if it has any: `Name` or
    /// `Name { field: type [in min..max] = default, ... }`.
    fn enum_option(&mut self) -> Parsed<EnumOption> {
        let name = self.name("an enum option")?;
        let mut fields = Vec::new();
        if self.eat(TokenKind::LeftBrace) {
            self.nest()?;
            loop {
                if self.at(TokenKind::RightBrace) {
                    break;
                }
                fields.push(self.member("a field name")?);
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.depth -= 1;
            self.expect(TokenKind::RightBrace, "`}`")?;
        }
        Ok(EnumOption { name, fields })
    }

    /// A declaration literal: a number, possibly negative, a bool, a color or
    /// an enum option.
    fn literal(&mut self) -> Parsed<Literal> {
        let start = self.peek().span;
        let negative = self.eat(TokenKind::Minus);
        let token = self.peek();
        let kind = match token.kind {
            TokenKind::Integer | TokenKind::Float => {
                let number = self.number(token)?;
                match (number, negative) {
                    (LiteralKind::Int(value), true) => LiteralKind::Int(-value),
                    (LiteralKind::Float(value), true) => LiteralKind::Float(-value),
                    (number, false) => number,
                    _ => unreachable!(),
                }
            }
            TokenKind::Keyword(Keyword::True) if !negative => LiteralKind::Bool(true),
            TokenKind::Keyword(Keyword::False) if !negative => LiteralKind::Bool(false),
            TokenKind::Color if !negative => self.color(token)?,
            TokenKind::String if !negative => self.string(token)?,
            TokenKind::Identifier if !negative => LiteralKind::Name(
                Identifier::new(self.text(token.span).to_string())
                    .unwrap_or_else(|_| unreachable!("identifier tokens are valid identifiers")),
            ),
            _ => return Err(self.unexpected("a literal")),
        };
        self.advance();
        Ok(Literal {
            kind,
            span: start.to(token.span),
        })
    }

    fn number(&self, token: Token) -> Parsed<LiteralKind> {
        let text = self.text(token.span);
        let invalid = || Diagnostic::new(token.span, format!("invalid number `{text}`"));
        Ok(match token.kind {
            TokenKind::Integer => LiteralKind::Int(text.parse().map_err(|_| invalid())?),
            _ => match text.parse::<f32>() {
                Ok(value) if value.is_finite() => LiteralKind::Float(value),
                _ => return Err(Diagnostic::new(token.span, "float literal is out of range")),
            },
        })
    }

    fn string(&self, token: Token) -> Parsed<LiteralKind> {
        crate::data::literal::string(self.text(token.span))
            .map(LiteralKind::String)
            .map_err(|message| Diagnostic::new(token.span, message))
    }

    fn color(&self, token: Token) -> Parsed<LiteralKind> {
        Color::from_hex(self.text(token.span))
            .map(LiteralKind::Color)
            .ok_or_else(|| Diagnostic::new(token.span, "invalid color literal"))
    }

    fn block(&mut self) -> Parsed<Block> {
        let start = self.expect(TokenKind::LeftBrace, "`{`")?.span;
        self.nest()?;
        let mut statements = Vec::new();
        loop {
            match self.peek().kind {
                TokenKind::Keyword(Keyword::Let) => {
                    self.advance();
                    let pattern = self.pattern()?;
                    let ty = if self.eat(TokenKind::Colon) {
                        Some(self.type_expr()?)
                    } else {
                        None
                    };
                    self.expect(TokenKind::Equals, "`=`")?;
                    let value = self.expression()?;
                    self.expect(TokenKind::Semicolon, "`;`")?;
                    statements.push(Statement::Let { pattern, ty, value });
                }
                TokenKind::Keyword(Keyword::Guard) => {
                    let keyword = self.advance().span;
                    let condition = self.expression()?;
                    let otherwise = if self.eat(TokenKind::Keyword(Keyword::Else)) {
                        Some(self.expression()?)
                    } else {
                        None
                    };
                    let end = self.expect(TokenKind::Semicolon, "`;`")?.span;
                    statements.push(Statement::Guard {
                        condition,
                        otherwise,
                        span: keyword.to(end),
                    });
                }
                _ => break,
            }
        }
        if self.at(TokenKind::RightBrace) {
            return Err(Diagnostic::new(
                self.peek().span,
                "a block ends with the expression it produces",
            ));
        }
        let result = self.expression()?;
        let end = self.expect(TokenKind::RightBrace, "`}` after the block's result")?;
        self.depth -= 1;
        Ok(Block {
            statements,
            result: Box::new(result),
            span: start.to(end.span),
        })
    }

    /// A `let` pattern: `name`, `_` or `(pattern, pattern, ...)`.
    fn pattern(&mut self) -> Parsed<Pattern> {
        if !self.at(TokenKind::LeftParen) {
            let name = self.name("a binding name or `(`")?;
            return Ok(if name.name.as_str() == WILDCARD {
                Pattern::Ignore
            } else {
                Pattern::Name(name)
            });
        }
        let start = self.advance().span;
        self.nest()?;
        let mut items = vec![self.pattern()?];
        while self.eat(TokenKind::Comma) {
            if self.at(TokenKind::RightParen) {
                break;
            }
            items.push(self.pattern()?);
        }
        self.depth -= 1;
        let end = self.expect(TokenKind::RightParen, "`)`")?.span;
        if items.len() < 2 {
            return Err(Diagnostic::new(
                start.to(end),
                "a tuple pattern has at least two items, like `(x, y)`",
            ));
        }
        Ok(Pattern::Tuple(items, start.to(end)))
    }

    fn expression(&mut self) -> Parsed<Expr> {
        self.nest()?;
        let expr = self.binary(OR)?;
        self.depth -= 1;
        Ok(expr)
    }

    /// Operators binding at least as tightly as `min`, by precedence climbing.
    /// The left operand deepens with every operator of a chain.
    fn binary(&mut self, min: u8) -> Parsed<Expr> {
        let depth = self.depth;
        let mut left = self.unary()?;
        let mut compared = false;
        while let Some((op, precedence)) = binary_op(self.peek().kind) {
            if precedence < min {
                break;
            }
            if precedence == COMPARISON {
                if compared {
                    return Err(Diagnostic::new(
                        self.peek().span,
                        "comparisons do not chain; combine them with `&&`",
                    ));
                }
                compared = true;
            }
            self.advance();
            self.nest()?;
            let right = self.binary(precedence + 1)?;
            let span = left.span.to(right.span);
            left = Expr {
                kind: ExprKind::Binary(op, Box::new(left), Box::new(right)),
                span,
            };
        }
        self.depth = depth;
        Ok(left)
    }

    fn unary(&mut self) -> Parsed<Expr> {
        let op = match self.peek().kind {
            TokenKind::Minus => UnaryOp::Negate,
            TokenKind::Bang => UnaryOp::Not,
            _ => return self.power(),
        };
        let start = self.advance().span;
        self.nest()?;
        let operand = self.unary()?;
        self.depth -= 1;
        let span = start.to(operand.span);
        Ok(Expr {
            kind: ExprKind::Unary(op, Box::new(operand)),
            span,
        })
    }

    /// `base ** exponent`, binding tighter than a sign before the base and
    /// grouping to the right: `-x ** 2` is `-(x ** 2)`.
    fn power(&mut self) -> Parsed<Expr> {
        let base = self.postfix()?;
        if !self.eat(TokenKind::StarStar) {
            return Ok(base);
        }
        self.nest()?;
        let exponent = self.unary()?;
        self.depth -= 1;
        let span = base.span.to(exponent.span);
        Ok(Expr {
            kind: ExprKind::Binary(BinaryOp::Power, Box::new(base), Box::new(exponent)),
            span,
        })
    }

    fn postfix(&mut self) -> Parsed<Expr> {
        let depth = self.depth;
        let mut expr = self.primary()?;
        loop {
            if matches!(self.peek().kind, TokenKind::LeftBracket | TokenKind::Dot) {
                self.nest()?;
            }
            if self.eat(TokenKind::LeftBracket) {
                let index = self.expression()?;
                let end = self.expect(TokenKind::RightBracket, "`]`")?.span;
                let span = expr.span.to(end);
                expr = Expr {
                    kind: ExprKind::Index(Box::new(expr), Box::new(index)),
                    span,
                };
            } else if self.eat(TokenKind::Dot) {
                let token = self.peek();
                match token.kind {
                    // `pair.0`, or `nested.0.1`, which lexes as one float.
                    TokenKind::Integer | TokenKind::Float => {
                        self.advance();
                        let text = self.text(token.span);
                        let mut offset = token.span.start;
                        for part in text.split('.') {
                            let span = TextSpan {
                                start: offset,
                                end: offset + part.len(),
                            };
                            offset = span.end + 1;
                            let index = part.parse::<usize>().map_err(|_| {
                                Diagnostic::new(span, format!("invalid item number `{part}`"))
                            })?;
                            let whole = expr.span.to(span);
                            expr = Expr {
                                kind: ExprKind::Item(Box::new(expr), index, span),
                                span: whole,
                            };
                        }
                    }
                    _ => {
                        let member = self.name("a field name or an item number")?;
                        let span = expr.span.to(member.span);
                        expr = Expr {
                            kind: ExprKind::Field(Box::new(expr), member),
                            span,
                        };
                    }
                }
            } else {
                self.depth = depth;
                return Ok(expr);
            }
        }
    }

    fn arguments(&mut self) -> Parsed<(Vec<Expr>, TextSpan)> {
        self.expect(TokenKind::LeftParen, "`(`")?;
        let mut args = Vec::new();
        if !self.at(TokenKind::RightParen) {
            args.push(self.expression()?);
            while self.eat(TokenKind::Comma) {
                args.push(self.expression()?);
            }
        }
        let end = self.expect(TokenKind::RightParen, "`)`")?.span;
        Ok((args, end))
    }

    fn primary(&mut self) -> Parsed<Expr> {
        let token = self.peek();
        let literal = |kind| {
            Ok(Expr {
                kind: ExprKind::Literal(kind),
                span: token.span,
            })
        };
        match token.kind {
            TokenKind::Integer | TokenKind::Float => {
                self.advance();
                literal(self.number(token)?)
            }
            TokenKind::Color => {
                self.advance();
                literal(self.color(token)?)
            }
            TokenKind::String => {
                self.advance();
                literal(self.string(token)?)
            }
            TokenKind::Keyword(Keyword::True) => {
                self.advance();
                literal(LiteralKind::Bool(true))
            }
            TokenKind::Keyword(Keyword::False) => {
                self.advance();
                literal(LiteralKind::Bool(false))
            }
            TokenKind::LeftParen => {
                self.advance();
                let inner = self.expression()?;
                if !self.at(TokenKind::Comma) {
                    let end = self.expect(TokenKind::RightParen, "`)`")?.span;
                    return Ok(Expr {
                        kind: inner.kind,
                        span: token.span.to(end),
                    });
                }
                let mut items = vec![inner];
                while self.eat(TokenKind::Comma) {
                    if self.at(TokenKind::RightParen) {
                        break;
                    }
                    items.push(self.expression()?);
                }
                let end = self.expect(TokenKind::RightParen, "`)`")?.span;
                Ok(Expr {
                    kind: ExprKind::Tuple(items),
                    span: token.span.to(end),
                })
            }
            TokenKind::LeftBracket => {
                self.advance();
                let mut items = vec![self.expression()?];
                while self.eat(TokenKind::Comma) {
                    if self.at(TokenKind::RightBracket) {
                        break;
                    }
                    items.push(self.expression()?);
                }
                let end = self.expect(TokenKind::RightBracket, "`]`")?.span;
                Ok(Expr {
                    kind: ExprKind::Array(items),
                    span: token.span.to(end),
                })
            }
            TokenKind::LeftBrace => {
                let block = self.block()?;
                let span = block.span;
                Ok(Expr {
                    kind: ExprKind::Block(block),
                    span,
                })
            }
            TokenKind::Keyword(Keyword::If) => self.if_expression(),
            TokenKind::Keyword(Keyword::Match) => self.match_expression(),
            TokenKind::Identifier
                if self.peek_at(1).kind == TokenKind::Keyword(Keyword::For)
                    || self.at_table_sum() =>
            {
                self.reduction()
            }
            TokenKind::Identifier if self.at_scan() => self.scan(),
            TokenKind::Identifier => {
                let name = self.name("a name")?;
                if self.at(TokenKind::LeftParen) {
                    let (args, end) = self.arguments()?;
                    let span = name.span.to(end);
                    Ok(Expr {
                        kind: ExprKind::Call(name, args),
                        span,
                    })
                } else {
                    Ok(Expr {
                        kind: ExprKind::Name(name.name),
                        span: name.span,
                    })
                }
            }
            _ => Err(self.unexpected("an expression")),
        }
    }

    fn if_expression(&mut self) -> Parsed<Expr> {
        let start = self.expect(TokenKind::Keyword(Keyword::If), "`if`")?.span;
        let condition = self.expression()?;
        let then = self.block()?;
        if !self.eat(TokenKind::Keyword(Keyword::Else)) {
            return Err(Diagnostic::new(
                then.span,
                "an `if` expression needs an `else`; use `guard` to continue only when a condition holds",
            ));
        }
        let otherwise = if self.at(TokenKind::Keyword(Keyword::If)) {
            self.nest()?;
            let chained = self.if_expression()?;
            self.depth -= 1;
            chained
        } else {
            let block = self.block()?;
            let span = block.span;
            Expr {
                kind: ExprKind::Block(block),
                span,
            }
        };
        let span = start.to(otherwise.span);
        Ok(Expr {
            kind: ExprKind::If(Box::new(condition), then, Box::new(otherwise)),
            span,
        })
    }

    /// `match value { Option { field, ... } => result, ... }`.
    fn match_expression(&mut self) -> Parsed<Expr> {
        let start = self.advance().span;
        let value = self.expression()?;
        self.expect(TokenKind::LeftBrace, "`{` and the match's arms")?;
        self.nest()?;
        let mut arms = Vec::new();
        loop {
            if self.at(TokenKind::RightBrace) {
                break;
            }
            let option = self.name("an enum option or `_`")?;
            let pattern = option.span;
            let option = (option.name.as_str() != WILDCARD).then_some(option);
            let mut fields = Vec::new();
            if option.is_some() && self.eat(TokenKind::LeftBrace) {
                loop {
                    if self.at(TokenKind::RightBrace) {
                        break;
                    }
                    fields.push(self.name("a field name")?);
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(TokenKind::RightBrace, "`}`")?;
            }
            self.expect(TokenKind::FatArrow, "`=>` and the arm's value")?;
            let result = self.expression()?;
            arms.push(Arm {
                option,
                pattern,
                fields,
                result,
            });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.depth -= 1;
        let end = self
            .expect(TokenKind::RightBrace, "`}` after the match's arms")?
            .span;
        Ok(Expr {
            kind: ExprKind::Match(Box::new(Match { value, arms })),
            span: start.to(end),
        })
    }

    /// `table sum for`, the one reducer of two words.
    fn at_table_sum(&self) -> bool {
        let (first, second) = (self.peek(), self.peek_at(1));
        first.kind == TokenKind::Identifier
            && self.text(first.span) == "table"
            && second.kind == TokenKind::Identifier
            && self.text(second.span) == "sum"
            && self.peek_at(2).kind == TokenKind::Keyword(Keyword::For)
    }

    fn reduction(&mut self) -> Parsed<Expr> {
        let table_sum = self.at_table_sum();
        let mut name = self.name("a reducer")?;
        let reducer = if table_sum {
            let sum = self.name("`sum`")?;
            name.span = name.span.to(sum.span);
            Some(Reducer::RunningSum)
        } else {
            Reducer::from_name(name.name.as_str())
        };
        let Some(reducer) = reducer else {
            return Err(Diagnostic::new(
                name.span,
                format!(
                    "`{}` is not a reducer; use max, min, sum, any, all, first, last, table or table sum",
                    name.name.as_str()
                ),
            ));
        };
        self.expect(TokenKind::Keyword(Keyword::For), "`for`")?;
        let index = self.name("an index name")?;
        self.expect(TokenKind::Keyword(Keyword::In), "`in`")?;
        let start = self.binary(ADDITIVE)?;
        let inclusive = match self.peek().kind {
            TokenKind::DotDot => false,
            TokenKind::DotDotEqual => true,
            _ => return Err(self.unexpected("`..` or `..=`")),
        };
        self.advance();
        let end = self.binary(ADDITIVE)?;
        let around = if self.at_word(ContextualKeyword::Around) {
            Some(self.around()?)
        } else {
            None
        };
        let body = self.block()?;
        // Only `first` and `last` take a default, so `guard all for .. {..}
        // else value;` keeps its `else` for the guard.
        let defaults = matches!(reducer, Reducer::First | Reducer::Last);
        let numeric = matches!(reducer, Reducer::Max | Reducer::Min | Reducer::Sum);
        if numeric && self.at(TokenKind::Keyword(Keyword::Else)) {
            return Err(Diagnostic::new(
                self.peek().span,
                format!(
                    "`{}` has no `else`; only `first` and `last` do",
                    name.name.as_str()
                ),
            ));
        }
        let otherwise = if defaults && self.eat(TokenKind::Keyword(Keyword::Else)) {
            Some(self.block()?)
        } else {
            None
        };
        let span = name.span.to(self.previous_span());
        Ok(Expr {
            kind: ExprKind::Reduce(Box::new(Reduction {
                reducer,
                index,
                start,
                end,
                inclusive,
                body,
                otherwise,
                around,
            })),
            span,
        })
    }

    /// `scan forward` or `scan backward` followed by an input name.
    fn at_scan(&self) -> bool {
        let (direction, input) = (self.peek_at(1), self.peek_at(2));
        self.at_word(ContextualKeyword::Scan)
            && matches!(
                self.word(direction),
                Some(ContextualKeyword::Forward | ContextualKeyword::Backward)
            )
            && input.kind == TokenKind::Identifier
    }

    /// `scan (forward | backward) input decay expression [as light { body }]`.
    fn scan(&mut self) -> Parsed<Expr> {
        let start = self.advance().span;
        let token = self.advance();
        let direction = match self.word(token) {
            Some(ContextualKeyword::Forward) => Direction::Forward,
            _ => Direction::Backward,
        };
        let input = self.name("an input name")?;
        if !self.at_word(ContextualKeyword::Decay) {
            return Err(self.unexpected("`decay` and the trail's decay at each pixel"));
        }
        self.advance();
        let decay = self.expression()?;
        let light = if self.at_word(ContextualKeyword::As) {
            self.advance();
            let name = self.name("a name for the input's light")?;
            Some((name, self.block()?))
        } else {
            None
        };
        let span = start.to(self.previous_span());
        Ok(Expr {
            kind: ExprKind::Scan(Box::new(Scan {
                direction,
                input,
                decay,
                light,
            })),
            span,
        })
    }

    /// Whether the current token is the identifier `word`, which is only a
    /// keyword where the grammar expects it.
    fn at_word(&self, word: ContextualKeyword) -> bool {
        self.word(self.peek()) == Some(word)
    }

    /// The contextual keyword `token` spells, if any.
    fn word(&self, token: Token) -> Option<ContextualKeyword> {
        (token.kind == TokenKind::Identifier)
            .then(|| ContextualKeyword::of(self.text(token.span)))
            .flatten()
    }

    /// `around [extended | mirrored] input [as neighbor]`. An edge word is the
    /// input's name when no other name follows it.
    fn around(&mut self) -> Parsed<Around> {
        self.advance();
        let next = self.peek_at(1);
        let named =
            next.kind == TokenKind::Identifier && self.word(next) != Some(ContextualKeyword::As);
        let edges = match self.word(self.peek()) {
            Some(ContextualKeyword::Extended) if named => Edges::Extend,
            Some(ContextualKeyword::Mirrored) if named => Edges::Mirror,
            _ => Edges::Skip,
        };
        if edges != Edges::Skip {
            self.advance();
        }
        let input = self.name("an input name")?;
        let neighbor = if self.at_word(ContextualKeyword::As) {
            self.advance();
            Some(self.name("a neighbor name")?)
        } else {
            None
        };
        Ok(Around {
            edges,
            input,
            neighbor,
        })
    }
}

/// The `match` arm for every option no other arm names.
const WILDCARD: &str = "_";

const OR: u8 = 1;
const COMPARISON: u8 = 3;
const ADDITIVE: u8 = 4;

fn binary_op(kind: TokenKind) -> Option<(BinaryOp, u8)> {
    Some(match kind {
        TokenKind::PipePipe => (BinaryOp::Or, OR),
        TokenKind::AmpAmp => (BinaryOp::And, 2),
        TokenKind::Less => (BinaryOp::Less, COMPARISON),
        TokenKind::LessEqual => (BinaryOp::LessEqual, COMPARISON),
        TokenKind::Greater => (BinaryOp::Greater, COMPARISON),
        TokenKind::GreaterEqual => (BinaryOp::GreaterEqual, COMPARISON),
        TokenKind::EqualEqual => (BinaryOp::Equal, COMPARISON),
        TokenKind::BangEqual => (BinaryOp::NotEqual, COMPARISON),
        TokenKind::Plus => (BinaryOp::Add, ADDITIVE),
        TokenKind::Minus => (BinaryOp::Subtract, ADDITIVE),
        TokenKind::Star => (BinaryOp::Multiply, 5),
        TokenKind::Slash => (BinaryOp::Divide, 5),
        TokenKind::SlashSlash => (BinaryOp::FloorDivide, 5),
        TokenKind::Percent => (BinaryOp::Remainder, 5),
        _ => return None,
    })
}

/// The declarations that parse, ignoring syntax errors elsewhere.
pub fn partial_declaration_spans(source: &str) -> Vec<DeclarationSpan> {
    spans(parse_partial(source).0.declarations)
}

fn spans(declarations: Vec<Declaration>) -> Vec<DeclarationSpan> {
    declarations
        .into_iter()
        .map(|declaration| DeclarationSpan {
            kind: declaration.kind,
            name_span: declaration.name.span,
            name: declaration.name.name,
            span: declaration.span,
        })
        .collect()
}
