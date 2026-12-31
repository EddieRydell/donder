//! Values, names, control flow, products and indexing.
use super::*;

impl Checker {
    /// A checked block. In `Tail` mode, guards without `else` may skip it.
    pub(super) fn tail_block(&mut self, block: &Block, mode: Mode) -> Checked<Outcome> {
        let depth = self.scopes.len();
        let facts = self.present.len();
        let mut guards = Vec::new();
        let mut failed = false;
        for statement in &block.statements {
            match statement {
                Statement::Let { pattern, ty, value } => {
                    let named = pattern_names(pattern)
                        .into_iter()
                        .filter_map(|name| name_diagnostic(NameKind::Value, name))
                        .collect::<Vec<_>>();
                    if !named.is_empty() {
                        self.diagnostics.extend(named);
                        self.bind_pattern(pattern, None);
                        failed = true;
                        continue;
                    }
                    if let Some(ty) = ty
                        && self.records()
                    {
                        self.names
                            .references
                            .extend(type_reference(ty, &self.enums));
                    }
                    let checked = match ty {
                        Some(ty) => match resolve_shape(ty, &self.enums) {
                            Ok(ty) => self.typed(value, &ty),
                            Err(diagnostic) => {
                                self.diagnostics.push(diagnostic);
                                None
                            }
                        },
                        None => self.item(value),
                    };
                    if !self.bind_pattern(pattern, checked) {
                        failed = true;
                    }
                }
                Statement::Guard {
                    condition,
                    otherwise,
                    span,
                } => {
                    let condition = self.boolean(condition);
                    let otherwise = match otherwise {
                        Some(otherwise) => self.tail(otherwise, mode).map(Some),
                        None if mode == Mode::Value => {
                            self.error(
                                *span,
                                "a guard without `else` can only skip a sample block or a reduction body",
                            );
                            None
                        }
                        None => Some(None),
                    };
                    match (condition, otherwise) {
                        (Some(condition), Some(otherwise)) => {
                            self.assume_presence(condition, true);
                            guards.push((condition, otherwise, *span))
                        }
                        _ => failed = true,
                    }
                }
            }
        }
        let result = if failed {
            None
        } else {
            self.tail(&block.result, mode)
        };
        self.scopes.truncate(depth);
        self.present.truncate(facts);
        let mut result = result?;
        for (condition, otherwise, span) in guards.into_iter().rev() {
            let otherwise = match otherwise {
                Some(otherwise) => otherwise,
                None => Outcome {
                    valid: self.graph.bool(false),
                    value: None,
                },
            };
            result = self.choose(condition, result, otherwise, span)?;
        }
        Some(result)
    }

    pub(super) fn choose(
        &mut self,
        condition: Node,
        yes: Outcome,
        no: Outcome,
        span: TextSpan,
    ) -> Checked<Outcome> {
        let value = match (yes.value, no.value) {
            (Some(yes), Some(no)) => {
                let (yes, no) = self.unify_val(yes, no, span)?;
                Some(self.select_val(condition, &yes, &no))
            }
            (value, None) | (None, value) => value,
        };
        Some(Outcome {
            valid: if yes.valid == no.valid {
                yes.valid
            } else {
                self.graph.select(condition, yes.valid, no.valid)
            },
            value,
        })
    }

    /// An expression in a position whose block may be skipped.
    pub(super) fn tail(&mut self, expr: &Expr, mode: Mode) -> Checked<Outcome> {
        match &expr.kind {
            ExprKind::Block(block) => self.tail_block(block, mode),
            ExprKind::If(condition, yes, no) => {
                let condition = self.boolean(condition);
                let facts = self.present.len();
                if let Some(c) = condition {
                    self.assume_presence(c, true);
                }
                let yes = self.tail_block(yes, mode);
                self.present.truncate(facts);
                if let Some(c) = condition {
                    self.assume_presence(c, false);
                }
                let no = self.tail(no, mode);
                self.present.truncate(facts);
                let (condition, yes, no) = (condition?, yes?, no?);
                self.choose(condition, yes, no, expr.span)
            }
            ExprKind::Match(matched) => self.match_arms(matched, expr.span, mode),
            _ => {
                let value = self.item(expr)?;
                let valid = self.graph.bool(true);
                Some(Outcome {
                    valid,
                    value: Some(value),
                })
            }
        }
    }

    /// Two values of one type: equal types, or an int widened to float.
    pub(super) fn unify(&mut self, a: Node, b: Node, span: TextSpan) -> Checked<(Node, Node)> {
        match (self.ty(a).clone(), self.ty(b).clone()) {
            (left, right) if left == right => Some((a, b)),
            (Type::Int, Type::Float) => Some((self.graph.unary(Unary::IntToFloat, a), b)),
            (Type::Float, Type::Int) => Some((a, self.graph.unary(Unary::IntToFloat, b))),
            (left, right) => {
                self.error(
                    span,
                    format!(
                        "the branches produce {} and {}",
                        describe(&left),
                        describe(&right)
                    ),
                );
                None
            }
        }
    }

    /// A value that is not a tuple.
    pub(super) fn value(&mut self, expr: &Expr) -> Checked<Node> {
        let value = self.item(expr)?;
        self.one(value, expr.span)
    }

    /// A value, which may be a tuple.
    pub(super) fn item(&mut self, expr: &Expr) -> Checked<Val> {
        match self.operand(expr)? {
            Operand::Value(value) => Some(value),
            Operand::Option(name, span) => {
                let hint = if self.frames.is_empty() {
                    ""
                } else {
                    "; a function sees only its arguments and context values"
                };
                self.unknown_name_error(span, &name, hint);
                None
            }
        }
    }

    pub(super) fn operand(&mut self, expr: &Expr) -> Checked<Operand> {
        let one = |node: Option<Node>| node.map(|node| Operand::Value(Val::One(node)));
        let value = match &expr.kind {
            ExprKind::Literal(literal) => return one(self.literal(literal, expr.span)),
            ExprKind::Name(name) => return self.name(name, expr.span),
            ExprKind::Field(target, field) => return one(self.field(target, field)),
            ExprKind::Call(name, args) => self.call(name, args, expr.span)?,
            ExprKind::Index(target, index) => self.index(target, index)?,
            ExprKind::Unary(UnaryOp::Negate, operand) => {
                let value = self.item(operand)?;
                self.negate(value, expr.span)?
            }
            ExprKind::Unary(UnaryOp::Not, operand) => {
                let value = self.value(operand)?;
                if *self.ty(value) != Type::Bool {
                    let message = format!("`!` needs a bool, found {}", describe(self.ty(value)));
                    self.error(expr.span, message);
                    return None;
                }
                Val::One(self.graph.unary(Unary::Not, value))
            }
            ExprKind::Binary(op, left, right) => self.binary(*op, left, right, expr.span)?,
            ExprKind::Array(items) => return one(self.array(items, expr.span)),
            ExprKind::Tuple(items) => self.tuple(items)?,
            ExprKind::Item(target, index, span) => self.tuple_item(target, *index, *span)?,
            ExprKind::If(..) | ExprKind::Block(_) | ExprKind::Match(_) => {
                let outcome = self.tail(expr, Mode::Value)?;
                outcome.value?
            }
            ExprKind::Reduce(reduction) => {
                self.reduction(reduction, expr.span, Projection::Whole)?
            }
            ExprKind::Scan(scan) => return one(self.scan(scan)),
        };
        Some(Operand::Value(value))
    }

    pub(super) fn literal(&mut self, literal: &LiteralKind, span: TextSpan) -> Checked<Node> {
        Some(match literal {
            LiteralKind::Int(value) => match i32::try_from(*value) {
                Ok(value) => self.graph.int(value),
                Err(_) => {
                    self.error(span, "integer literal is out of range");
                    return None;
                }
            },
            LiteralKind::Float(value) => self.graph.float(*value),
            LiteralKind::Bool(value) => self.graph.bool(*value),
            LiteralKind::Color(value) => self.graph.color(*value),
            LiteralKind::Name(name) => {
                return self.value(&Expr {
                    kind: ExprKind::Name(name.clone()),
                    span,
                });
            }
            LiteralKind::String(text) => match text_value(text) {
                Some(value) => self.graph.typed_constant(value, Type::Text),
                None => {
                    self.error(span, TEXT_ERROR);
                    return None;
                }
            },
        })
    }

    /// A table of `len` entries: the body at each index, or with
    /// [`Reducer::RunningSum`] its running sums.
    pub(crate) fn tabulated(
        &mut self,
        reducer: Reducer,
        len: i32,
        body: impl FnOnce(&mut Self, Node) -> Node,
    ) -> Node {
        let (start, end) = (self.graph.int(0), self.graph.int(len));
        let (id, index) = self.graph.begin_loop(start, end);
        let value = body(self, index);
        self.graph.finish_loop(id, reducer, value, None, None)
    }

    /// `text` as a table of its character codes, 0 past its end.
    pub(crate) fn characters(&mut self, text: Node) -> Node {
        if *self.ty(text) != Type::Text {
            return text;
        }
        self.tabulated(
            Reducer::Table,
            donder_language::TEXT_LENGTH as i32,
            |checker, index| {
                let graph = &mut checker.graph;
                let length = graph.unary(Unary::Len, text);
                let within = graph.binary(Binary::Less, index, length);
                let code = graph.binary(Binary::Index, text, index);
                let zero = graph.int(0);
                graph.select(within, code, zero)
            },
        )
    }

    pub(super) fn name(&mut self, name: &Identifier, span: TextSpan) -> Checked<Operand> {
        if let Some((_, value, symbol)) = self.scopes.iter().rev().find(|(bound, ..)| bound == name)
        {
            let (value, symbol) = (value.clone(), *symbol);
            self.refer_symbol(span, symbol);
            return value.map(Operand::Value);
        }
        let in_function = !self.frames.is_empty();
        if let Some(index) = self
            .params
            .iter()
            .position(|param| &param.value.name == name)
            && !in_function
        {
            self.refer_symbol(span, self.params[index].symbol);
            let node = self.graph.add(Op::Param(index as u32));
            return Some(Operand::Value(Val::One(node)));
        }
        if let Some(input) = self.inputs.iter().position(|input| &input.value == name)
            && !in_function
        {
            self.refer_symbol(span, self.inputs[input].symbol);
            // A signal used as a color reads the current pixel.
            let node = self.graph.add(Op::Read {
                input: input as u32,
                pixel: SignalPixel::Current,
            });
            return Some(Operand::Value(Val::One(node)));
        }
        if let Some(value) = context_value(name.as_str()) {
            self.refer(span, ScriptTarget::Context(value));
            let node = self.read(value.read);
            return Some(Operand::Value(Val::One(node)));
        }
        if is_context_scope(name.as_str()) {
            let example = builtins::CONTEXT
                .iter()
                .find(|value| {
                    value
                        .field()
                        .is_some_and(|(scope, _)| scope == name.as_str())
                })
                .map_or("", |value| value.name);
            self.error(
                span,
                format!("use a field of `{}`, like `{example}`", name.as_str()),
            );
            return None;
        }
        Some(Operand::Option(name.clone(), span))
    }

    /// The node a context value reads.
    pub(super) fn read(&mut self, read: Read) -> Node {
        match read {
            Read::Context(context) => self.graph.add(Op::Context(context)),
            Read::Constant(value) => self.graph.float(value),
            Read::Expand(expand) => expand(self),
        }
    }

    pub(super) fn field(&mut self, target: &Expr, field: &Name) -> Checked<Node> {
        let scopes = || {
            let mut scopes = Vec::new();
            for (scope, _) in builtins::CONTEXT.iter().filter_map(|value| value.field()) {
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
            let scopes = scopes
                .iter()
                .map(|scope| format!("`{scope}`"))
                .collect::<Vec<_>>();
            format!("only {} have fields", scopes.join(" and "))
        };
        let ExprKind::Name(scope) = &target.kind else {
            self.error(field.span, scopes());
            return None;
        };
        let Some(value) = context_field(scope.as_str(), field.name.as_str()) else {
            if is_context_scope(scope.as_str()) {
                let suggestion = suggest::did_you_mean(
                    field.name.as_str(),
                    builtins::CONTEXT.iter().filter_map(|value| {
                        let (candidate_scope, candidate_field) = value.field()?;
                        (candidate_scope == scope.as_str()).then_some(candidate_field)
                    }),
                )
                .map(str::to_string);
                let message = match &suggestion {
                    Some(fixed) => format!(
                        "`{}` has no field `{}`; did you mean `{fixed}`?",
                        scope.as_str(),
                        field.name.as_str()
                    ),
                    None => format!(
                        "`{}` has no field `{}`",
                        scope.as_str(),
                        field.name.as_str()
                    ),
                };
                self.error_with_fix(field.span, message, suggestion);
            } else {
                self.error(field.span, scopes());
            }
            return None;
        };
        self.refer(target.span, ScriptTarget::Context(value));
        self.refer(field.span, ScriptTarget::Context(value));
        Some(self.read(value.read))
    }

    /// The operator input `name` reads. Not inside a function, where inputs
    /// are out of scope.
    pub(super) fn signal(&mut self, name: &Name) -> Option<u32> {
        if !self.frames.is_empty() || self.scopes.iter().any(|(known, ..)| known == &name.name) {
            return None;
        }
        let index = self
            .inputs
            .iter()
            .position(|input| input.value == name.name)?;
        self.refer_symbol(name.span, self.inputs[index].symbol);
        Some(index as u32)
    }

    /// An array literal of one item type; ints widen when any item is a float.
    pub(super) fn array(&mut self, items: &[Expr], span: TextSpan) -> Checked<Node> {
        let operands = items
            .iter()
            .map(|item| self.operand(item))
            .collect::<Vec<_>>();
        let operands = operands.into_iter().collect::<Option<Vec<_>>>()?;
        if operands
            .iter()
            .any(|operand| matches!(operand, Operand::Option(..)))
        {
            return self.option_array(operands, span);
        }
        let nodes = operands
            .into_iter()
            .zip(items)
            .map(|(operand, item)| match operand {
                Operand::Value(value) => self.one(value, item.span),
                Operand::Option(..) => unreachable!("arrays of options are checked apart"),
            })
            .collect::<Vec<_>>();
        let mut nodes = nodes.into_iter().collect::<Option<Vec<_>>>()?;
        let float = nodes.iter().any(|&node| *self.ty(node) == Type::Float);
        let ty = if float {
            Type::Float
        } else {
            self.ty(nodes[0]).clone()
        };
        if !matches!(ty, Type::Int | Type::Float | Type::Bool | Type::Color) {
            self.error(span, "array literals hold numbers, bools or colors");
            return None;
        }
        for (node, item) in nodes.iter_mut().zip(items) {
            *node = self.require(*node, &ty, item.span)?;
        }
        Some(self.graph.add(Op::Items(nodes.into())))
    }

    /// An array literal of bare options, of the one named enum that has
    /// every one of them.
    pub(super) fn option_array(&mut self, operands: Vec<Operand>, span: TextSpan) -> Checked<Node> {
        let mixed = operands
            .iter()
            .any(|operand| matches!(operand, Operand::Value(_)));
        let names = operands
            .into_iter()
            .filter_map(|operand| match operand {
                Operand::Option(name, span) => Some((name, span)),
                Operand::Value(_) => None,
            })
            .collect::<Vec<_>>();
        let enums = self.enums.clone();
        let holding = enums
            .iter()
            .filter(|declared| {
                names.iter().all(|(name, _)| {
                    declared
                        .declaration
                        .options
                        .iter()
                        .any(|option| &option.name.name == name)
                })
            })
            .collect::<Vec<_>>();
        let declared = match holding[..] {
            [declared] if !mixed => declared,
            [_, _, ..] if !mixed => {
                self.error(span, "several named enums have every one of these options");
                return None;
            }
            // Names that are not options, or options among values.
            _ => {
                for (name, span) in names {
                    self.unknown_name_error(span, &name, "");
                }
                return None;
            }
        };
        let ty = enum_type(&declared.declaration.options).ok()?;
        let mut nodes = Vec::new();
        for (name, span) in names {
            let option = declared
                .declaration
                .options
                .iter()
                .position(|option| option.name.name == name)
                .unwrap_or_else(|| unreachable!("the enum has every option"));
            self.refer_symbol(span, declared.options[option]);
            nodes.push(self.graph.typed_constant(Value::Enum(name), ty.clone()));
        }
        Some(self.graph.add(Op::Items(nodes.into())))
    }

    pub(super) fn index(&mut self, target: &Expr, index: &Expr) -> Checked<Val> {
        // An operator input at another pixel of this fixture, at this frame.
        if let ExprKind::Name(name) = &target.kind
            && let Some(input) = self.signal(&Name {
                name: name.clone(),
                span: target.span,
            })
        {
            let pixel = SignalPixel::Local(self.int(index)?);
            return Some(Val::One(self.graph.add(Op::Read { input, pixel })));
        }
        // A tuple of tables is indexed item by item.
        let collection = self.item(target)?;
        if let Val::Tuple(_) = collection {
            let position = self.value(index)?;
            let leaves = collection.leaves();
            let mut entries = Vec::new();
            for leaf in leaves {
                entries.push(self.index_node(leaf, position, target.span, index.span)?);
            }
            return Some(collection.rebuilt(&mut entries.into_iter()));
        }
        let collection = self.one(collection, target.span)?;
        let position = self.value(index)?;
        self.index_node(collection, position, target.span, index.span)
            .map(Val::One)
    }

    /// `collection[position]`.
    pub(super) fn index_node(
        &mut self,
        collection: Node,
        position: Node,
        target: TextSpan,
        index: TextSpan,
    ) -> Checked<Node> {
        match self.ty(collection).clone() {
            Type::Array(_) | Type::Text => {
                // A float index floors; clamping makes truncation agree below zero.
                let position = match self.ty(position) {
                    Type::Float => self.graph.unary(Unary::FloatToInt, position),
                    _ => self.require(position, &Type::Int, index)?,
                };
                Some(self.graph.binary(Binary::Index, collection, position))
            }
            Type::Curve => {
                let position = self.require(position, &Type::Float, index)?;
                Some(self.graph.binary(Binary::CurveSample, collection, position))
            }
            Type::Gradient => {
                let position = self.require(position, &Type::Float, index)?;
                Some(
                    self.graph
                        .binary(Binary::GradientSample, collection, position),
                )
            }
            ty => {
                let message = format!(
                    "only arrays, texts, curves, gradients and operator inputs can be indexed, not {}",
                    describe(&ty)
                );
                self.error(target, message);
                None
            }
        }
    }
}
