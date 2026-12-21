use super::{
    Argument, Arm, Around, Binary, Block, Boundary, Decl, Declaration, Diagnostic, Document, Expr,
    Kind, Mode, Name, Parameter, Pattern, Reducer, Reduction, Scan, Span, Statement, Token,
    TokenKind, Type, Unary, Variant, lex,
};

type Parsed<T> = Result<T, ()>;

pub fn parse(source: &str) -> Document {
    let stream = lex(source, Mode::Script);
    let mut parser = Parser {
        source,
        tokens: stream.tokens,
        at: 0,
        diagnostics: stream.diagnostics,
    };
    let mut declarations = vec![];
    while !parser.done() {
        let before = parser.at;
        if let Ok(decl) = parser.declaration() {
            declarations.push(decl)
        } else {
            if parser.at == before {
                parser.at += 1
            }
            parser.synchronize(&[]);
        }
    }
    parser.diagnostics.sort_by_key(|d| d.span);
    Document {
        declarations,
        diagnostics: parser.diagnostics,
    }
}

struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    at: usize,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Parser<'a> {
    fn done(&self) -> bool {
        self.at >= self.tokens.len()
    }
    fn ahead(&self, n: usize) -> &'a str {
        self.tokens
            .get(self.at + n)
            .map_or("", |t| t.text(self.source))
    }
    fn word(&self) -> &'a str {
        self.ahead(0)
    }
    fn current(&self) -> Span {
        self.tokens.get(self.at).map_or(
            Span {
                start: self.source.len(),
                end: self.source.len(),
            },
            |t| t.span,
        )
    }
    fn start(&self) -> usize {
        self.current().start
    }
    fn span(&self, start: usize) -> Span {
        let end = if self.at > 0 {
            self.tokens[self.at - 1].span.end.max(start)
        } else {
            start
        };
        Span { start, end }
    }
    fn eat(&mut self, word: &str) -> bool {
        if self.word() != word {
            return false;
        }
        self.at += 1;
        true
    }
    fn fail(&mut self, msg: impl Into<String>) {
        self.diagnostics.push(Diagnostic {
            message: msg.into(),
            span: self.current(),
            fix: None,
        })
    }
    fn expect(&mut self, s: &str) -> Parsed<()> {
        if self.eat(s) {
            return Ok(());
        }
        let pos = self.start();
        self.diagnostics.push(Diagnostic {
            message: format!("Expected '{s}'"),
            span: Span {
                start: pos,
                end: pos,
            },
            fix: Some(s.into()),
        });
        Err(())
    }
    fn depth(&mut self, depth: usize) -> Parsed<()> {
        if depth <= 128 {
            return Ok(());
        }
        self.fail("Maximum nesting depth of 128 exceeded");
        Err(())
    }
    fn at_declaration(&self) -> bool {
        matches!(self.word(), "effect" | "operator" | "fn" | "enum")
    }
    // Leave the boundary token to its owning production.
    fn synchronize(&mut self, stops: &[&str]) {
        while !(self.done() || self.at_declaration() || stops.contains(&self.word())) {
            self.at += 1;
        }
    }
    fn name(&mut self) -> Parsed<Name> {
        if !matches!(
            self.tokens.get(self.at).map(|t| &t.kind),
            Some(TokenKind::Word)
        ) {
            self.fail("Expected a name");
            return Err(());
        }
        let name = Name {
            text: self.word().into(),
            span: self.current(),
        };
        self.at += 1;
        Ok(name)
    }
    fn description(&mut self) -> Option<String> {
        if let TokenKind::Text(s) = &self.tokens.get(self.at)?.kind {
            self.at += 1;
            return Some(s.clone());
        }
        None
    }
    fn list<T>(
        &mut self,
        end: &str,
        mut item: impl FnMut(&mut Self) -> Parsed<T>,
    ) -> Parsed<Vec<T>> {
        let mut items = vec![];
        while !self.eat(end) {
            items.push(item(self)?);
            if self.eat(end) {
                break;
            }
            self.expect(",")?;
        }
        Ok(items)
    }
    fn declaration(&mut self) -> Parsed<Declaration> {
        let start = self.start();
        let keyword = self.word();
        if !self.at_declaration() {
            self.fail("Expected an effect, operator, function or enum declaration");
            return Err(());
        }
        self.at += 1;
        let name = self.name()?;
        let description = if keyword == "enum" {
            None
        } else {
            self.description()
        };
        let kind = match keyword {
            "enum" => Decl::Enum(self.variants(1)?),
            "fn" => {
                self.expect("(")?;
                let args = self.list(")", |p| {
                    let name = p.name()?;
                    p.expect(":")?;
                    Ok(Argument { name, ty: p.ty(1)? })
                })?;
                self.expect("->")?;
                let result = self.ty(1)?;
                Decl::Function {
                    args,
                    result,
                    body: self.block(1)?,
                }
            }
            _ => {
                self.expect("{")?;
                let operator = keyword == "operator";
                let mut inputs = vec![];
                let mut params = vec![];
                while matches!(self.word(), "param" | "input") {
                    let member = if self.eat("input") {
                        if !operator {
                            self.fail("Only operators declare inputs")
                        }
                        self.name().map(|v| inputs.push(v))
                    } else {
                        self.at += 1;
                        self.param(1).map(|v| params.push(v))
                    };
                    if member.is_err() || self.expect(";").is_err() {
                        self.synchronize(&[";", "}", "param", "input", "sample"]);
                        self.eat(";");
                    }
                }
                self.expect("sample")?;
                let body = self.block(1)?;
                self.expect("}")?;
                Decl::Sample {
                    operator,
                    inputs,
                    params,
                    body,
                }
            }
        };
        Ok(Declaration {
            name,
            description,
            kind,
            span: self.span(start),
        })
    }
    fn variants(&mut self, depth: usize) -> Parsed<Vec<Variant>> {
        self.expect("{")?;
        if self.word() == "}" {
            self.fail("An enum needs an option")
        }
        self.list("}", |p| {
            let name = p.name()?;
            let fields = if p.eat("{") {
                if p.word() == "}" {
                    p.fail("Expected an option field")
                }
                p.list("}", |p| p.param(depth + 1))?
            } else {
                vec![]
            };
            Ok(Variant { name, fields })
        })
    }
    fn ty(&mut self, depth: usize) -> Parsed<Type> {
        self.depth(depth)?;
        if self.eat("(") {
            let elements = self.list(")", |p| p.ty(depth + 1))?;
            if elements.len() < 2 {
                self.fail("Tuple types need at least two items");
                return Err(());
            }
            Ok(Type::Tuple(elements))
        } else if self.eat("array") {
            self.expect("<")?;
            let item = self.ty(depth + 1)?;
            self.expect(">")?;
            Ok(Type::Array(Box::new(item)))
        } else if self.eat("enum") {
            Ok(Type::Enum(self.variants(depth + 1)?))
        } else {
            self.name().map(Type::Named)
        }
    }
    fn param(&mut self, depth: usize) -> Parsed<Parameter> {
        let name = self.name()?;
        self.expect(":")?;
        let ty = self.ty(depth)?;
        let range = if self.eat("in") {
            let lo = self.expr(depth)?;
            self.expect("..")?;
            let hi = self.expr(depth)?;
            Some((lo, hi))
        } else {
            None
        };
        let default = if self.eat("=") {
            Some(self.expr(depth)?)
        } else {
            None
        };
        let description = self.description();
        Ok(Parameter {
            name,
            ty,
            range,
            default,
            description,
        })
    }
    fn pattern(&mut self, depth: usize) -> Parsed<Pattern> {
        self.depth(depth)?;
        if self.eat("(") {
            let items = self.list(")", |p| p.pattern(depth + 1))?;
            if items.len() < 2 {
                self.fail("Tuple bindings need at least two items");
                return Err(());
            }
            Ok(Pattern::Tuple(items))
        } else {
            self.name().map(Pattern::Name)
        }
    }
    fn statement(&mut self, depth: usize) -> Parsed<Statement> {
        if self.eat("let") {
            let pattern = self.pattern(depth)?;
            let annotation = if self.eat(":") {
                Some(self.ty(depth)?)
            } else {
                None
            };
            self.expect("=")?;
            let value = self.expr(depth)?;
            Ok(Statement::Let {
                pattern,
                annotation,
                value,
            })
        } else {
            self.expect("guard")?;
            let condition = self.expr(depth)?;
            let otherwise = if self.eat("else") {
                Some(self.expr(depth)?)
            } else {
                None
            };
            Ok(Statement::Guard {
                condition,
                otherwise,
            })
        }
    }
    fn block(&mut self, depth: usize) -> Parsed<Block> {
        self.depth(depth)?;
        let start = self.start();
        self.expect("{")?;
        let mut statements = vec![];
        while matches!(self.word(), "let" | "guard") {
            if let Ok(stmt) = self.statement(depth + 1) {
                statements.push(stmt);
                // Missing semicolon can be repaired in place without
                // swallowing the next statement or the final expression.
                let _ = self.expect(";");
            } else {
                self.synchronize(&[";", "}", "let", "guard"]);
                self.eat(";");
            }
        }
        let result = self.expr(depth + 1).unwrap_or_else(|()| {
            let span = self.current();
            self.synchronize(&["}"]);
            Expr {
                kind: Kind::Error,
                span,
            }
        });
        self.expect("}")?;
        Ok(Block {
            statements,
            result: Box::new(result),
            span: self.span(start),
        })
    }

    fn expr(&mut self, depth: usize) -> Parsed<Expr> {
        self.binary(depth, 1)
    }

    fn binary(&mut self, mut depth: usize, min: u8) -> Parsed<Expr> {
        self.depth(depth)?;
        let start = self.start();
        let kind = if self.eat("-") {
            if self.word().trim_start_matches('0') == "2147483648" && self.ahead(1) != "**" {
                self.at += 1;
                Kind::Int(i32::MIN)
            } else {
                Kind::Unary(Unary::Neg, Box::new(self.binary(depth + 1, 6)?))
            }
        } else if self.eat("!") {
            Kind::Unary(Unary::Not, Box::new(self.binary(depth + 1, 6)?))
        } else {
            self.atom(depth)?
        };
        let mut lhs = Expr {
            kind,
            span: self.span(start),
        };
        let mut compared = false;
        loop {
            let kind = if self.eat("[") {
                let index = self.expr(depth + 1)?;
                self.expect("]")?;
                Kind::Index(Box::new(lhs), Box::new(index))
            } else if self.eat(".") {
                if matches!(
                    self.tokens.get(self.at).map(|t| &t.kind),
                    Some(TokenKind::Number)
                ) {
                    let item = self
                        .word()
                        .parse()
                        .map_err(|_| self.fail("Invalid tuple index"))?;
                    self.at += 1;
                    Kind::Project(Box::new(lhs), item)
                } else {
                    Kind::Member(Box::new(lhs), self.name()?)
                }
            } else {
                let Some((op, prec)) = binary(self.word()) else {
                    break;
                };
                if prec < min {
                    break;
                }
                if prec == 3 {
                    if compared {
                        self.fail(
                            "Comparisons cannot chain. Combine comparisons with '&&' or '||'.",
                        );
                        return Err(());
                    }
                    compared = true;
                }
                self.at += 1;
                let right = self.binary(depth + 1, prec + u8::from(op != Binary::Pow))?;
                Kind::Binary(op, Box::new(lhs), Box::new(right))
            };
            depth += 1;
            self.depth(depth)?;
            lhs = Expr {
                kind,
                span: self.span(start),
            };
        }
        Ok(lhs)
    }
    fn atom(&mut self, depth: usize) -> Parsed<Kind> {
        let word = self.word();
        if self.eat("(") {
            let first = self.expr(depth + 1)?;
            if self.eat(")") {
                return Ok(first.kind);
            }
            self.expect(",")?;
            let mut items = self.list(")", |p| p.expr(depth + 1))?;
            if items.is_empty() {
                self.fail("A tuple needs at least two items");
                return Err(());
            }
            items.insert(0, first);
            return Ok(Kind::Tuple(items));
        }
        if self.eat("[") {
            return Ok(Kind::Array(self.list("]", |p| p.expr(depth + 1))?));
        }
        if word == "{" {
            return self.block(depth).map(Kind::Block);
        }
        if self.eat("if") {
            let test = self.expr(depth + 1)?;
            let yes = self.block(depth + 1)?;
            self.expect("else")?;
            let start = self.start();
            let kind = if self.word() == "if" {
                self.depth(depth + 1)?;
                self.atom(depth + 1)?
            } else {
                Kind::Block(self.block(depth + 1)?)
            };
            let no = Expr {
                span: self.span(start),
                kind,
            };
            return Ok(Kind::If(Box::new(test), yes, Box::new(no)));
        }
        if self.eat("match") {
            let value = self.expr(depth + 1)?;
            self.expect("{")?;
            let arms = self.list("}", |p| {
                let option = p.name()?;
                let fields = if p.eat("{") {
                    p.list("}", Self::name)?
                } else {
                    vec![]
                };
                p.expect("=>")?;
                Ok(Arm {
                    option,
                    fields,
                    value: p.expr(depth + 1)?,
                })
            })?;
            return Ok(Kind::Match(Box::new(value), arms));
        }
        if word == "scan" && matches!(self.ahead(1), "forward" | "backward") {
            self.at += 1;
            let backward = self.word() == "backward";
            self.at += 1;
            let input = self.name()?;
            self.expect("decay")?;
            let decay = self.expr(depth + 1)?;
            let contribution = if self.eat("as") {
                Some((self.name()?, self.block(depth + 1)?))
            } else {
                None
            };
            return Ok(Kind::Scan(Box::new(Scan {
                backward,
                input,
                decay,
                contribution,
            })));
        }
        if self.ahead(1) == "for" || word == "table" && self.ahead(1) == "sum" {
            return self.reduction(depth);
        }
        let result = match self.tokens.get(self.at).map(|t| &t.kind) {
            Some(TokenKind::Number) if word.contains('.') => {
                let value = word
                    .parse::<f32>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| self.fail("Float is outside the finite range"))?;
                Kind::Float(value)
            }
            Some(TokenKind::Number) => Kind::Int(
                word.parse()
                    .map_err(|_| self.fail("Integer is outside the signed 32-bit range"))?,
            ),
            Some(TokenKind::Text(text)) => Kind::Text(text.clone()),
            Some(TokenKind::Color(rgb)) => Kind::Color(*rgb),
            Some(TokenKind::Word) if matches!(word, "true" | "false") => Kind::Bool(word == "true"),
            Some(TokenKind::Word)
                if !self.at_declaration()
                    && !matches!(word, "guard" | "let" | "else" | "in" | "for") =>
            {
                let name = self.name()?;
                return if self.eat("(") {
                    Ok(Kind::Call(name, self.list(")", |p| p.expr(depth + 1))?))
                } else {
                    Ok(Kind::Name(name))
                };
            }
            _ => {
                self.fail("Expected an expression");
                return Err(());
            }
        };
        self.at += 1;
        Ok(result)
    }
    fn reduction(&mut self, depth: usize) -> Parsed<Kind> {
        let op = match self.word() {
            "sum" => Reducer::Sum,
            "max" => Reducer::Max,
            "min" => Reducer::Min,
            "any" => Reducer::Any,
            "all" => Reducer::All,
            "first" => Reducer::First,
            "last" => Reducer::Last,
            "table" if self.ahead(1) == "sum" => {
                self.at += 1;
                Reducer::TableSum
            }
            "table" => Reducer::Table,
            _ => {
                self.fail("Unknown reduction");
                return Err(());
            }
        };
        self.at += 1;
        self.expect("for")?;
        let index = self.name()?;
        self.expect("in")?;
        let lo = self.expr(depth + 1)?;
        let inclusive = self.eat("..=");
        if !inclusive {
            self.expect("..")?
        }
        let hi = self.expr(depth + 1)?;
        let around = if self.eat("around") {
            let boundary = if self.eat("extended") {
                Boundary::Extended
            } else if self.eat("mirrored") {
                Boundary::Mirrored
            } else {
                Boundary::Skip
            };
            let input = self.name()?;
            let neighbor = if self.eat("as") {
                Some(self.name()?)
            } else {
                None
            };
            Some(Around {
                boundary,
                input,
                neighbor,
            })
        } else {
            None
        };
        let body = self.block(depth + 1)?;
        let otherwise = if matches!(op, Reducer::First | Reducer::Last)
            && self.word() == "else"
            && self.ahead(1) == "{"
        {
            self.at += 1;
            Some(self.block(depth + 1)?)
        } else {
            None
        };
        Ok(Kind::Reduce(Box::new(Reduction {
            op,
            index,
            lo,
            hi,
            inclusive,
            around,
            body,
            otherwise,
        })))
    }
}

fn binary(text: &str) -> Option<(Binary, u8)> {
    Some(match text {
        "||" => (Binary::Or, 1),
        "&&" => (Binary::And, 2),
        "==" => (Binary::Equal, 3),
        "!=" => (Binary::NotEqual, 3),
        "<" => (Binary::Less, 3),
        ">" => (Binary::Greater, 3),
        "<=" => (Binary::LessEqual, 3),
        ">=" => (Binary::GreaterEqual, 3),
        "+" => (Binary::Add, 4),
        "-" => (Binary::Sub, 4),
        "*" => (Binary::Mul, 5),
        "/" => (Binary::Div, 5),
        "//" => (Binary::FloorDiv, 5),
        "%" => (Binary::Rem, 5),
        "**" => (Binary::Pow, 7),
        _ => return None,
    })
}
