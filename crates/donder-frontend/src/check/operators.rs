//! Overloads, equality, matches and projections.
use super::*;

impl Checker {
    pub(super) fn binary(
        &mut self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        span: TextSpan,
    ) -> Checked<Val> {
        if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) {
            return self
                .equality(op == BinaryOp::Equal, left, right, span)
                .map(Val::One);
        }
        let a = self.item(left);
        let b = self.item(right);
        let (a, b) = (a?, b?);
        let arithmetic = matches!(
            op,
            BinaryOp::Add
                | BinaryOp::Subtract
                | BinaryOp::Multiply
                | BinaryOp::Power
                | BinaryOp::Divide
                | BinaryOp::FloorDivide
                | BinaryOp::Remainder
        );
        if !arithmetic && (matches!(a, Val::Tuple(_)) || matches!(b, Val::Tuple(_))) {
            let message = format!("`{}` does not apply to tuples", operator_text(op));
            self.error(span, message);
            return None;
        }
        // Tuples combine item by item.
        let spans = [left.span, right.span];
        self.zip_with(&[a, b], span, &mut |checker, nodes| {
            checker.binary_nodes(op, nodes[0], nodes[1], spans, span)
        })
    }

    pub(super) fn binary_nodes(
        &mut self,
        op: BinaryOp,
        a: Node,
        b: Node,
        spans: [TextSpan; 2],
        span: TextSpan,
    ) -> Checked<Node> {
        if op == BinaryOp::Power {
            let pow = builtin("pow").unwrap_or_else(|| unreachable!("`pow` is a builtin"));
            self.call_span = span;
            return self.apply(pow, &[a, b], &spans);
        }
        let (left_ty, right_ty) = (self.ty(a).clone(), self.ty(b).clone());
        let numeric = |ty: &Type| matches!(ty, Type::Int | Type::Float);
        let ints = left_ty == Type::Int && right_ty == Type::Int;
        let graph = &mut self.graph;
        let floats = |graph: &mut Expressions| {
            let a = if left_ty == Type::Int {
                graph.unary(Unary::IntToFloat, a)
            } else {
                a
            };
            let b = if right_ty == Type::Int {
                graph.unary(Unary::IntToFloat, b)
            } else {
                b
            };
            (a, b)
        };
        let node = match op {
            BinaryOp::And | BinaryOp::Or if left_ty == Type::Bool && right_ty == Type::Bool => {
                if op == BinaryOp::And {
                    graph.and(a, b)
                } else {
                    graph.or(a, b)
                }
            }
            BinaryOp::Add | BinaryOp::Subtract | BinaryOp::Multiply
                if left_ty == Type::Color && right_ty == Type::Color =>
            {
                let op = match op {
                    BinaryOp::Add => Binary::Add,
                    BinaryOp::Subtract => Binary::Subtract,
                    _ => Binary::Multiply,
                };
                graph.binary(op, a, b)
            }
            // A color scaled by a number, the color first.
            BinaryOp::Multiply | BinaryOp::Divide
                if left_ty == Type::Color && numeric(&right_ty) =>
            {
                let (_, scale) = floats(graph);
                let op = if op == BinaryOp::Multiply {
                    Binary::Multiply
                } else {
                    Binary::Divide
                };
                graph.binary(op, a, scale)
            }
            BinaryOp::Multiply if numeric(&left_ty) && right_ty == Type::Color => {
                let (scale, _) = floats(graph);
                graph.binary(Binary::Multiply, b, scale)
            }
            BinaryOp::FloorDivide if !ints && numeric(&left_ty) && numeric(&right_ty) => {
                let (a, b) = floats(graph);
                let quotient = graph.binary(Binary::Divide, a, b);
                graph.unary(Unary::Floor, quotient)
            }
            // Ints keep their type, so `//` of ints is the floored quotient;
            // `/` divides floats.
            BinaryOp::Add
            | BinaryOp::Subtract
            | BinaryOp::Multiply
            | BinaryOp::Divide
            | BinaryOp::FloorDivide
            | BinaryOp::Remainder
            | BinaryOp::Less
            | BinaryOp::LessEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterEqual
                if numeric(&left_ty) && numeric(&right_ty) =>
            {
                let (a, b) = if ints && op != BinaryOp::Divide {
                    (a, b)
                } else {
                    floats(graph)
                };
                let op = match op {
                    BinaryOp::Add => Binary::Add,
                    BinaryOp::Subtract => Binary::Subtract,
                    BinaryOp::Multiply => Binary::Multiply,
                    BinaryOp::Divide | BinaryOp::FloorDivide => Binary::Divide,
                    BinaryOp::Remainder => Binary::Remainder,
                    BinaryOp::Less => Binary::Less,
                    BinaryOp::LessEqual => Binary::LessEqual,
                    BinaryOp::Greater => Binary::Greater,
                    _ => Binary::GreaterEqual,
                };
                graph.binary(op, a, b)
            }
            _ => {
                let message = format!(
                    "`{}` does not apply to {} and {}",
                    operator_text(op),
                    describe(&left_ty),
                    describe(&right_ty)
                );
                self.error(span, message);
                return None;
            }
        };
        Some(node)
    }

    pub(super) fn equality(
        &mut self,
        equal: bool,
        left: &Expr,
        right: &Expr,
        span: TextSpan,
    ) -> Checked<Node> {
        let a = self.operand(left);
        let b = self.operand(right);
        let (a, b) = (a?, b?);
        let (a, b) = match (a, b) {
            (Operand::Value(Val::One(a)), Operand::Value(Val::One(b))) => (a, b),
            // Tuples are equal when every item is.
            (Operand::Value(a), Operand::Value(b)) => {
                let pairs = self.zip_with(&[a, b], span, &mut |checker, nodes| {
                    checker.equal_nodes(equal, nodes[0], nodes[1], span)
                })?;
                let mut leaves = pairs.leaves().into_iter();
                let first = leaves
                    .next()
                    .unwrap_or_else(|| unreachable!("a tuple has items"));
                return Some(leaves.fold(first, |all, leaf| {
                    if equal {
                        self.graph.and(all, leaf)
                    } else {
                        self.graph.or(all, leaf)
                    }
                }));
            }
            (Operand::Value(Val::One(node)), Operand::Option(name, option_span))
            | (Operand::Option(name, option_span), Operand::Value(Val::One(node))) => {
                let option = self.option(node, name, option_span)?;
                (node, option)
            }
            (Operand::Value(_), Operand::Option(name, span))
            | (Operand::Option(name, span), Operand::Value(_)) => {
                self.unknown_name_error(span, &name, "");
                return None;
            }
            (Operand::Option(name, span), Operand::Option(..)) => {
                self.unknown_name_error(span, &name, "");
                return None;
            }
        };
        self.equal_nodes(equal, a, b, span)
    }

    pub(super) fn equal_nodes(
        &mut self,
        equal: bool,
        a: Node,
        b: Node,
        span: TextSpan,
    ) -> Checked<Node> {
        let op = if equal {
            Binary::Equal
        } else {
            Binary::NotEqual
        };
        let (left_ty, right_ty) = (self.ty(a).clone(), self.ty(b).clone());
        let (a, b) = match (&left_ty, &right_ty) {
            (Type::Int, Type::Float) | (Type::Float, Type::Int) => self.unify(a, b, span)?,
            (Type::Int | Type::Float | Type::Bool | Type::Color, _) if left_ty == right_ty => {
                (a, b)
            }
            (Type::Enum(_), Type::Enum(_)) => (a, b),
            _ => {
                let message = format!(
                    "{} and {} cannot be compared",
                    describe(&left_ty),
                    describe(&right_ty)
                );
                self.error(span, message);
                return None;
            }
        };
        Some(self.graph.binary(op, a, b))
    }

    /// `match`: each arm's value where the matched value is its option. An
    /// arm binds its option's fields only when the match names an enum
    /// parameter itself, whose fields are parameters too.
    pub(super) fn match_arms(
        &mut self,
        matched: &Match,
        span: TextSpan,
        mode: Mode,
    ) -> Checked<Outcome> {
        let param = match &matched.value.kind {
            ExprKind::Name(name)
                if self.frames.is_empty()
                    && !self.scopes.iter().any(|(bound, ..)| bound == name) =>
            {
                self.params
                    .iter()
                    .position(|param| &param.value.name == name)
            }
            _ => None,
        };
        let value = self.value(&matched.value)?;
        let Type::Enum(options) = self.ty(value).clone() else {
            let message = format!("`match` needs an enum, found {}", describe(self.ty(value)));
            self.error(matched.value.span, message);
            return None;
        };
        let mut arms = vec![None; options.len()];
        let mut wildcard = None;
        let mut failed = false;
        for arm in &matched.arms {
            let Some(option) = &arm.option else {
                if wildcard.is_some() {
                    self.error(arm.pattern, "a match has one `_` arm");
                    failed = true;
                }
                wildcard = Some(arm);
                continue;
            };
            let name = option.name.as_str();
            match options
                .iter()
                .position(|candidate| candidate == &option.name)
            {
                None => {
                    let suggestion =
                        suggest::did_you_mean(name, options.iter().map(Identifier::as_str))
                            .map(str::to_string);
                    let message = match &suggestion {
                        Some(fixed) => format!(
                            "`{name}` is not an option of this enum; did you mean `{fixed}`?"
                        ),
                        None => format!("`{name}` is not an option of this enum"),
                    };
                    self.error_with_fix(option.span, message, suggestion);
                    failed = true;
                }
                Some(index) if arms[index].is_some() => {
                    self.error(option.span, format!("`{name}` has two arms"));
                    failed = true;
                }
                Some(index) => {
                    let symbol = self
                        .options
                        .iter()
                        .find(|(candidate, _)| candidate == &option.name)
                        .map(|(_, symbol)| *symbol);
                    self.refer_symbol(option.span, symbol);
                    arms[index] = Some(arm);
                }
            }
        }
        let missing = options
            .iter()
            .zip(&arms)
            .filter(|(_, arm)| arm.is_none())
            .map(|(option, _)| format!("`{}`", option.as_str()))
            .collect::<Vec<_>>();
        match wildcard {
            None if !missing.is_empty() => {
                self.error(
                    span,
                    format!("the match has no arm for {}", missing.join(", ")),
                );
                failed = true;
            }
            Some(arm) if missing.is_empty() => {
                self.error(
                    arm.pattern,
                    "every option has an arm, so `_` matches nothing",
                );
                failed = true;
            }
            _ => {}
        }
        if failed {
            return None;
        }
        // The explicit arms in option order, then `_`.
        let mut chosen: Vec<(Option<usize>, &Arm)> = arms
            .into_iter()
            .enumerate()
            .filter_map(|(index, arm)| Some((Some(index), arm?)))
            .collect();
        chosen.extend(wildcard.map(|arm| (None, arm)));
        let mut outcomes = Vec::new();
        for &(index, arm) in &chosen {
            let depth = self.scopes.len();
            let bound = arm
                .fields
                .iter()
                .map(|field| {
                    let index = index.unwrap_or_else(|| unreachable!("`_` binds no fields"));
                    self.bind_field(param, &options[index], index, field)
                })
                .collect::<Vec<_>>();
            let outcome = if bound.iter().all(|bound| *bound) {
                self.tail(&arm.result, mode)
            } else {
                None
            };
            self.scopes.truncate(depth);
            outcomes.push(outcome);
        }
        let outcomes = outcomes.into_iter().collect::<Option<Vec<_>>>()?;
        // Each option's arm: its own, or `_`, the last.
        let taken = (0..options.len())
            .map(|option| {
                chosen
                    .iter()
                    .position(|(index, _)| *index == Some(option))
                    .unwrap_or(chosen.len() - 1)
            })
            .collect::<Vec<_>>();
        self.switch(value, outcomes, &taken, span)
    }

    /// A choice among `outcomes` by the enum `value`: option `k` takes
    /// outcome `taken[k]`. An arm that skips its block takes any other's
    /// value, which only its validity reads.
    pub(super) fn switch(
        &mut self,
        value: Node,
        outcomes: Vec<Outcome>,
        taken: &[usize],
        span: TextSpan,
    ) -> Checked<Outcome> {
        let valid = taken.iter().map(|&arm| outcomes[arm].valid).collect();
        let valid = self.graph.switch(value, valid);
        let Some(any) = outcomes.iter().find_map(|outcome| outcome.value.clone()) else {
            return Some(Outcome { valid, value: None });
        };
        let mut values = outcomes
            .into_iter()
            .map(|outcome| outcome.value.unwrap_or_else(|| any.clone()))
            .collect::<Vec<_>>();
        // Every arm widens to the widest, so a second pass meets it.
        for _ in 0..2 {
            for arm in 1..values.len() {
                let (first, other) =
                    self.unify_val(values[0].clone(), values[arm].clone(), span)?;
                values[0] = first;
                values[arm] = other;
            }
        }
        let arms = taken.iter().map(|&arm| &values[arm]).collect::<Vec<_>>();
        let value = self.switch_val(value, &arms);
        Some(Outcome {
            valid,
            value: Some(value),
        })
    }

    /// Bring field `field` of option `option` (the `index`th) of the matched
    /// parameter, if the match names one, into scope.
    pub(super) fn bind_field(
        &mut self,
        param: Option<usize>,
        option: &Identifier,
        index: usize,
        field: &Name,
    ) -> bool {
        let Some(param) = param else {
            self.error(
                field.span,
                "only a match on an enum parameter itself binds its fields",
            );
            return false;
        };
        let declared = &self.params[param].value;
        let Some(declaration) = declared.option_fields[index]
            .iter()
            .find(|declaration| declaration.name == field.name)
        else {
            let suggestion = suggest::did_you_mean(
                field.name.as_str(),
                declared.option_fields[index]
                    .iter()
                    .map(|candidate| candidate.name.as_str()),
            )
            .map(str::to_string);
            let message = match &suggestion {
                Some(fixed) => format!(
                    "`{}` has no field `{}`; did you mean `{fixed}`?",
                    option.as_str(),
                    field.name.as_str()
                ),
                None => format!(
                    "`{}` has no field `{}`",
                    option.as_str(),
                    field.name.as_str()
                ),
            };
            self.error_with_fix(field.span, message, suggestion);
            return false;
        };
        let slot = program_params(self.params.iter().map(|param| &param.value))
            .position(|candidate| std::ptr::eq(candidate, declaration))
            .unwrap_or_else(|| unreachable!("every field is a program parameter"));
        let name = FieldName {
            param: declared.name.clone(),
            option: option.clone(),
            field: field.name.clone(),
        };
        let symbol = self
            .fields
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, symbol)| *symbol);
        self.refer_symbol(field.span, symbol);
        let node = self.graph.add(Op::Param(slot as u32));
        self.scopes
            .push((field.name.clone(), Some(Val::One(node)), symbol));
        true
    }

    /// An enum option named in a comparison with a value of that enum.
    pub(super) fn option(&mut self, node: Node, name: Identifier, span: TextSpan) -> Checked<Node> {
        match self.ty(node).clone() {
            Type::Enum(options) if options.contains(&name) => {
                let symbol = self
                    .options
                    .iter()
                    .find(|(option, _)| option == &name)
                    .map(|(_, symbol)| *symbol);
                self.refer_symbol(span, symbol);
                Some(
                    self.graph
                        .typed_constant(Value::Enum(name), Type::Enum(options)),
                )
            }
            Type::Enum(options) => {
                let suggestion =
                    suggest::did_you_mean(name.as_str(), options.iter().map(Identifier::as_str))
                        .map(str::to_string);
                let message = match &suggestion {
                    Some(fixed) => format!(
                        "`{}` is not an option of this enum; did you mean `{fixed}`?",
                        name.as_str()
                    ),
                    None => format!("`{}` is not an option of this enum", name.as_str()),
                };
                self.error_with_fix(span, message, suggestion);
                None
            }
            _ => {
                self.unknown_name_error(span, &name, "");
                None
            }
        }
    }
}
