//! Primitive applications and capture-free function expansion.
use super::*;

impl Checker {
    pub(super) fn call(&mut self, name: &Name, args: &[Expr], span: TextSpan) -> Checked<Val> {
        let Some(builtin) = builtin(name.name.as_str()) else {
            return match self
                .functions
                .iter()
                .position(|function| function.name.name == name.name)
            {
                Some(index) => {
                    self.refer_symbol(name.span, self.function_symbols[index]);
                    self.application(index, args, span)
                }
                None => {
                    let suggestion = suggest::did_you_mean(
                        name.name.as_str(),
                        builtins::BUILTINS
                            .iter()
                            .map(|b| b.name)
                            .chain(self.functions.iter().map(|f| f.name.name.as_str())),
                    )
                    .map(str::to_string);
                    let message = match &suggestion {
                        Some(fixed) => format!(
                            "unknown function `{}`; did you mean `{fixed}`?",
                            name.name.as_str()
                        ),
                        None => format!("unknown function `{}`", name.name.as_str()),
                    };
                    self.error_with_fix(name.span, message, suggestion);
                    None
                }
            };
        };
        self.refer(name.span, ScriptTarget::Builtin(builtin));
        self.call_span = span;
        if let [signature] = builtin.signatures
            && let Lowering::Integral = signature.lowering
        {
            if args.len() != 1 {
                self.arity_error(builtin, args.len());
                return None;
            }
            return self.integral(&args[0]).map(Val::One);
        }
        let values = args.iter().map(|arg| self.item(arg)).collect::<Vec<_>>();
        let values = values.into_iter().collect::<Option<Vec<_>>>()?;
        let spans = args.iter().map(|arg| arg.span).collect::<Vec<_>>();
        if let [signature] = builtin.signatures
            && let Lowering::Points(points) = signature.lowering
        {
            if args.len() != signature.args.len() {
                self.arity_error(builtin, args.len());
                return None;
            }
            return points(self, &values, &spans);
        }
        // Given tuples, a builtin applies item by item.
        self.zip_with(&values, span, &mut |checker, nodes| {
            checker.call_nodes(builtin, nodes, &spans)
        })
    }

    /// A call of `builtin` with arguments that are no tuples.
    pub(super) fn call_nodes(
        &mut self,
        builtin: &Builtin,
        nodes: &[Node],
        spans: &[TextSpan],
    ) -> Checked<Node> {
        let longest = builtin.longest();
        if !builtin.repeats || nodes.len() <= longest {
            return self.apply(builtin, nodes, spans);
        }
        // Repeated arguments fold left: `min(a, b, c)` is `min(min(a, b), c)`.
        let mut folded = self.apply(builtin, &nodes[..longest], &spans[..longest])?;
        let mut position = longest;
        while position < nodes.len() {
            let next = (position + longest - 1).min(nodes.len());
            let mut group = vec![folded];
            group.extend_from_slice(&nodes[position..next]);
            let mut group_spans = vec![spans[0].to(spans[position - 1])];
            group_spans.extend_from_slice(&spans[position..next]);
            folded = self.apply(builtin, &group, &group_spans)?;
            position = next;
        }
        Some(folded)
    }

    pub(super) fn arity_error(&mut self, builtin: &Builtin, found: usize) {
        let message = format!(
            "`{}` takes {}, found {found}",
            builtin.name,
            builtin.arity_text()
        );
        self.error(self.call_span, message);
    }

    /// A call of `builtin` with checked arguments, through the signature they
    /// fit best: fewest floats rounded down to ints, then fewest ints widened.
    pub(crate) fn apply(
        &mut self,
        builtin: &Builtin,
        nodes: &[Node],
        spans: &[TextSpan],
    ) -> Checked<Node> {
        let mut candidates = builtin
            .signatures
            .iter()
            .filter(|signature| signature.args.len() == nodes.len())
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            self.arity_error(builtin, nodes.len());
            return None;
        }
        for (position, &node) in nodes.iter().enumerate() {
            let ty = self.ty(node).clone();
            let fitting = candidates
                .iter()
                .copied()
                .filter(|signature| signature.args[position].1.fit(&ty).is_some())
                .collect::<Vec<_>>();
            if fitting.is_empty() {
                let mut expected = Vec::new();
                for signature in &candidates {
                    let described = signature.args[position].1.describe();
                    if !expected.contains(&described) {
                        expected.push(described);
                    }
                }
                let expected = match expected.split_last() {
                    Some((last, [])) => last.clone(),
                    Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
                    None => unreachable!("a builtin has a signature"),
                };
                self.error(
                    spans[position],
                    format!("expected {expected}, found {}", describe(&ty)),
                );
                return None;
            }
            candidates = fitting;
        }
        let fits = |signature: &Signature, graph: &Expressions| {
            nodes
                .iter()
                .zip(signature.args)
                .map(|(&node, (_, ty))| ty.fit(graph.ty(node)).unwrap_or(Fit::Floored))
                .collect::<Vec<_>>()
        };
        let signature = candidates
            .iter()
            .copied()
            .min_by_key(|signature| {
                let fits = fits(signature, &self.graph);
                let count = |fit| fits.iter().filter(|&&candidate| candidate == fit).count();
                (count(Fit::Floored), count(Fit::Widened))
            })
            .unwrap_or_else(|| unreachable!("a signature fits"));
        let fits = fits(signature, &self.graph);
        for ((&node, &span), fit) in nodes.iter().zip(spans).zip(&fits) {
            if *fit == Fit::Floored {
                self.require_present(node, span)?;
            }
        }
        let nodes = nodes
            .iter()
            .zip(fits)
            .map(|(&node, fit)| match fit {
                Fit::Exact => node,
                Fit::Widened => self.graph.unary(Unary::IntToFloat, node),
                Fit::Floored => self.floored(node),
            })
            .collect::<Vec<_>>();
        Some(match signature.lowering {
            Lowering::Unary(op) => self.graph.unary(op, nodes[0]),
            Lowering::Binary(op) => self.graph.binary(op, nodes[0], nodes[1]),
            Lowering::Ternary(op) => self.graph.ternary(op, nodes[0], nodes[1], nodes[2]),
            Lowering::Expand(expand) => expand(self, &nodes),
            Lowering::Integral => unreachable!("`integral` takes a parameter name"),
            Lowering::Points(_) => unreachable!("points are called with their values"),
            Lowering::Audio(kind) => return self.audio(kind, &nodes, spans),
        })
    }

    /// A float rounded down to an int.
    pub(super) fn floored(&mut self, node: Node) -> Node {
        let floor = self.graph.unary(Unary::Floor, node);
        self.graph.unary(Unary::FloatToInt, floor)
    }

    /// A read of an analysis of the sequence's audio. Its settings are
    /// numbers or parameters, so each clip fixes them; in a function checked
    /// on its own they are unknown, and the call is checked where it is
    /// inlined.
    pub(super) fn audio(
        &mut self,
        kind: AudioKind,
        nodes: &[Node],
        spans: &[TextSpan],
    ) -> Checked<Node> {
        let mut settings = Vec::new();
        let positions: &[usize] = match kind {
            AudioKind::Level => &[1, 2, 3, 4],
            AudioKind::Band => &[1, 3, 4],
            AudioKind::Wave => &[],
        };
        for &position in positions {
            let mut node = nodes[position];
            if let Op::Unary(Unary::IntToFloat, inner) = *self.graph.result_op(node) {
                node = inner;
            }
            let setting = match self.graph.result_op(node) {
                Op::Param(index) => Setting::Param(*index as usize),
                _ if self.standalone => Setting::Number(0.0),
                _ => match crate::facts::constant(&self.graph, node) {
                    Some(Value::Float(n)) => Setting::Number(n),
                    Some(Value::Int(n)) => Setting::Number(n as f32),
                    _ => {
                        self.error(
                            spans[position],
                            "an audio analysis is fixed per clip, so this setting is a number or a parameter",
                        );
                        return None;
                    }
                },
            };
            settings.push(setting);
        }
        let zero = self.graph.int(0);
        let (spec, channel, time) = match kind {
            AudioKind::Level => (
                AudioSpec::Level {
                    low: settings[0],
                    high: settings[1],
                    attack: settings[2],
                    decay: settings[3],
                },
                zero,
                nodes[0],
            ),
            AudioKind::Band => (
                AudioSpec::Spectrum {
                    bands: settings[0],
                    attack: settings[1],
                    decay: settings[2],
                },
                nodes[0],
                nodes[2],
            ),
            AudioKind::Wave => (AudioSpec::Wave, zero, nodes[0]),
        };
        let samples = if self.standalone {
            self.graph
                .typed_constant(Type::Track.default_value(), Type::Track)
        } else {
            let index = match self.audio.iter().position(|(known, _)| *known == spec) {
                Some(index) => self.audio[index].1,
                None => {
                    let index = self.graph.add_param(Param {
                        ty: Type::Track,
                        domain: donder_language::surface::expressions::Domain::PARAM,
                        range: None,
                    });
                    self.audio.push((spec, index));
                    index
                }
            };
            self.graph.add(Op::Param(index))
        };
        Some(self.graph.ternary(Ternary::TrackAt, samples, channel, time))
    }

    /// `integral(parameter)`: the argument names a float parameter.
    pub(super) fn integral(&mut self, arg: &Expr) -> Checked<Node> {
        let parameter = match &arg.kind {
            ExprKind::Name(name)
                if self.frames.is_empty()
                    && !self.scopes.iter().any(|(bound, ..)| bound == name) =>
            {
                self.params
                    .iter()
                    .position(|param| &param.value.name == name && param.value.ty == Type::Float)
            }
            _ => None,
        };
        let Some(index) = parameter else {
            let suggestion = if let ExprKind::Name(typed) = &arg.kind
                && self.frames.is_empty()
            {
                suggest::did_you_mean(
                    typed.as_str(),
                    self.params
                        .iter()
                        .filter(|param| param.value.ty == Type::Float)
                        .map(|param| param.value.name.as_str()),
                )
                .map(str::to_string)
            } else {
                None
            };
            let message = match &suggestion {
                Some(fixed) => {
                    format!(
                        "`integral` needs the name of a float parameter; did you mean `{fixed}`?"
                    )
                }
                None => "`integral` needs the name of a float parameter".into(),
            };
            self.error_with_fix(arg.span, message, suggestion);
            return None;
        };
        self.refer_symbol(arg.span, self.params[index].symbol);
        Some(self.graph.add(Op::ParamIntegral(index as u32)))
    }

    /// -1, 0 or 1 by sign; zeros and NaN pass through.
    pub(crate) fn float_sign(&mut self, value: Node) -> Node {
        let zero = self.graph.float(0.0);
        let positive = self.graph.binary(Binary::Greater, value, zero);
        let negative = self.graph.binary(Binary::Less, value, zero);
        let (one, minus_one) = (self.graph.float(1.0), self.graph.float(-1.0));
        let low = self.graph.select(negative, minus_one, value);
        self.graph.select(positive, one, low)
    }

    /// Build a lexical application: its arguments are checked in the
    /// caller, its body sees only them and the context values.
    pub(super) fn application(
        &mut self,
        index: usize,
        args: &[Expr],
        span: TextSpan,
    ) -> Checked<Val> {
        let functions = self.functions.clone();
        let function = &functions[index];
        let name = function.name.name.as_str();
        if self.frames.contains(&index) {
            self.error(
                span,
                format!("`{name}` calls itself; functions cannot recurse"),
            );
            return None;
        }
        if args.len() != function.args.len() {
            let arity = function.args.len();
            let message = format!(
                "`{name}` takes {arity} argument{}, found {}",
                if arity == 1 { "" } else { "s" },
                args.len()
            );
            self.error(span, message);
            return None;
        }
        let mut bound = Vec::new();
        for ((arg, ty), expr) in function.args.iter().zip(args) {
            let ty = resolve_shape(ty, &self.enums).ok()?;
            bound.push((arg.name.clone(), self.typed(expr, &ty)));
        }
        let bound = bound
            .into_iter()
            .map(|(name, value)| Some((name, Some(value?), None)))
            .collect::<Option<Vec<_>>>()?;
        let result = resolve_shape(&function.result, &self.enums).ok()?;
        let arguments: std::sync::Arc<[_]> = bound
            .iter()
            .filter_map(|(_, v, _)| v.as_ref())
            .cloned()
            .collect();
        let caller = core::mem::replace(&mut self.scopes, bound);
        self.frames.push(index);
        let value = self
            .tail_block(&function.body, Mode::Value)
            .and_then(|outcome| outcome.value);
        self.frames.pop();
        self.scopes = caller;
        let value = self.require_val(value?, &result, function.body.result.span)?;
        Some(value.rebuilt(&mut value.leaves().into_iter().map(|body| {
            self.graph.add(Op::Call {
                function: function.name.name.clone(),
                arguments: arguments.clone(),
                body,
            })
        })))
    }
}
