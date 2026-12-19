//! Binders, tuple extrema, tables, scans and bounds.
use super::*;

impl Checker {
    /// A reduction, or, of a body producing a tuple, the reduction of one of
    /// its items. Each item reduces in its own loop over the body checked
    /// again; `max` and `min` compare the first item and take the others
    /// from the first index where it is reached.
    pub(super) fn reduction(
        &mut self,
        reduction: &Reduction,
        span: TextSpan,
        projection: Projection,
    ) -> Checked<Val> {
        let Reduction {
            reducer,
            index,
            start,
            end,
            inclusive,
            body,
            otherwise,
            around,
        } = reduction;
        let (reducer, otherwise, around) = (*reducer, otherwise.as_ref(), around.as_ref());
        let reducer_name = reducer.name();
        self.refer(
            TextSpan {
                start: span.start,
                end: span.start + reducer_name.len(),
            },
            ScriptTarget::Reducer(reducer),
        );
        let start = self.bound_value(start);
        let end = self.bound_value(end);
        let (start, end) = (start?, end?);
        let end = if *inclusive {
            let one = self.graph.int(1);
            self.graph.binary(Binary::Add, end, one)
        } else {
            end
        };
        self.bound(start, end, span)?;
        if reducer.tabulates() && around.is_some() {
            self.error(
                span,
                format!("a `{reducer_name}` cannot read `around` an input"),
            );
            return None;
        }
        let Ok((id, index_node)) = self.graph.begin_loop(start, end, false) else {
            self.error(
                span,
                format!("a definition has at most {} reductions", LoopSet::LIMIT),
            );
            return None;
        };
        self.diagnostics
            .extend(name_diagnostic(NameKind::Value, index));
        let depth = self.scopes.len();
        let neighbor = match around {
            Some(around) => Some(self.neighbor(around, index_node)?),
            None => None,
        };
        if let (Some(sample), Some(name)) = (neighbor, around.and_then(|a| a.neighbor.as_ref())) {
            self.diagnostics
                .extend(name_diagnostic(NameKind::Value, name));
            self.bind(name, SymbolKind::Let, Val::One(sample));
        }
        self.bind(index, SymbolKind::Index, Val::One(index_node));
        let result_span = body.result.span;
        let outcome = self.tail_block(body, Mode::Tail);
        self.scopes.truncate(depth);
        let outcome = outcome?;
        let whole = outcome.value.clone()?;
        let leaves = whole.leaves();
        if let Val::Tuple(_) = whole {
            let one = match reducer {
                _ if around.is_some() => Some("a reduction `around` an input"),
                Reducer::Any | Reducer::All => Some("`any` and `all`"),
                _ => None,
            };
            if let Some(one) = one {
                self.error(result_span, format!("{one} produce one value, not a tuple"));
                return None;
            }
        }
        let (value, key) = match projection {
            Projection::Whole => (leaves[0], None),
            Projection::Leaf(position) => (leaves[position], None),
            Projection::Arg { leaf, best } => (leaves[leaf], Some((leaves[0], best))),
        };
        let ty = self.ty(value).clone();
        let mut valid = outcome.valid;
        // Skipping an edge restricts the domain even when the body ignores the sample.
        if let Some(around) = around
            && around.edges == Edges::Skip
        {
            let present = self.graph.present(index_node);
            valid = self.graph.and(present, valid);
        }
        // An item other than the compared one comes from the first index
        // where the comparison reaches its best.
        if let Some((compared, best)) = key {
            let reached = self.graph.binary(Binary::Equal, compared, best);
            valid = self.graph.and(valid, reached);
        }
        let outcome = Outcome { valid, ..outcome };
        let filter = (self.graph.constant_value(outcome.valid) != Some(&Value::Bool(true)))
            .then_some(outcome.valid);
        let reducer = match (reducer, key) {
            (Reducer::Max | Reducer::Min, Some(_)) => Reducer::First,
            _ => reducer,
        };
        let (reducer, body, filter, default) = match reducer {
            Reducer::First if key.is_some() => {
                let default = self.graph.typed_constant(ty.default_value(), ty.clone());
                (reducer, value, filter, Some(default))
            }
            Reducer::Max | Reducer::Min | Reducer::Sum => {
                let colors = reducer != Reducer::Min && ty == Type::Color;
                if !(matches!(ty, Type::Int | Type::Float) || colors) {
                    let message = format!("`{reducer_name}` cannot combine {}", describe(&ty));
                    self.error(body.result.span, message);
                    return None;
                }
                (reducer, value, filter, None)
            }
            Reducer::Any | Reducer::All => {
                let value = self.require(value, &Type::Bool, body.result.span)?;
                let body = if reducer == Reducer::Any {
                    self.graph.and(outcome.valid, value)
                } else {
                    let skipped = self.graph.unary(Unary::Not, outcome.valid);
                    self.graph.or(skipped, value)
                };
                (reducer, body, None, None)
            }
            Reducer::Table | Reducer::RunningSum => {
                let table = self.table(reducer, id, value, filter, body.result.span)?;
                return self.reduce_items(reduction, span, projection, &whole, table);
            }
            Reducer::First | Reducer::Last => {
                if matches!(ty, Type::Array(_)) {
                    self.error(
                        body.result.span,
                        format!("`{reducer_name}` cannot produce an array"),
                    );
                    return None;
                }
                let default = match otherwise {
                    Some(block) => {
                        let value = self.tail_block(block, Mode::Value)?.value?;
                        let leaves = value.leaves();
                        let position = match projection {
                            Projection::Whole => 0,
                            Projection::Leaf(position) | Projection::Arg { leaf: position, .. } => {
                                position
                            }
                        };
                        if leaves.len() != whole.leaves().len() {
                            let message = format!(
                                "the body produces {} and the `else` value {}",
                                self.shape(&whole).describe(),
                                self.shape(&value).describe()
                            );
                            self.error(block.result.span, message);
                            return None;
                        }
                        self.require(leaves[position], &ty, block.result.span)?
                    }
                    None if ty == Type::Color => self.graph.color(Color::BLACK),
                    None => {
                        let message = format!(
                            "`{reducer_name}` of {} needs an `else` value",
                            describe(&ty)
                        );
                        self.error(span, message);
                        return None;
                    }
                };
                (reducer, value, filter, Some(default))
            }
        };
        let reduced = self.graph.finish_loop(id, reducer, body, filter, default);
        self.reduce_items(reduction, span, projection, &whole, reduced)
    }

    /// The reduction's value: `first`, the reduction of the first item, and,
    /// when the body produces a tuple, the others reduced again.
    pub(super) fn reduce_items(
        &mut self,
        reduction: &Reduction,
        span: TextSpan,
        projection: Projection,
        whole: &Val,
        first: Node,
    ) -> Checked<Val> {
        let (Projection::Whole, Val::Tuple(_)) = (projection, whole) else {
            return Some(Val::One(first));
        };
        let count = whole.leaves().len();
        let recording = std::mem::replace(&mut self.recording, false);
        let mut items = vec![first];
        for leaf in 1..count {
            let projection = match reduction.reducer {
                Reducer::Max | Reducer::Min => Projection::Arg { leaf, best: first },
                _ => Projection::Leaf(leaf),
            };
            match self.reduction(reduction, span, projection) {
                Some(Val::One(item)) => items.push(item),
                _ => {
                    self.recording = recording;
                    return None;
                }
            }
        }
        self.recording = recording;
        Some(whole.rebuilt(&mut items.into_iter()))
    }

    /// A table of `value` at each index of loop `id`, computed once per
    /// frame.
    pub(super) fn table(
        &mut self,
        reducer: Reducer,
        id: LoopId,
        value: Node,
        filter: Option<Node>,
        result_span: TextSpan,
    ) -> Checked<Node> {
        let name = reducer.name();
        if filter.is_some() {
            let message =
                format!("a `{name}` has an entry at every index, so its body cannot skip one");
            self.error(result_span, message);
            return None;
        }
        let ty = self.ty(value).clone();
        let holds = match reducer {
            Reducer::Table => matches!(ty, Type::Int | Type::Float | Type::Bool | Type::Color),
            _ => matches!(ty, Type::Int | Type::Float | Type::Color),
        };
        if !holds {
            let message = format!("a `{name}` cannot hold {}", describe(&ty));
            self.error(result_span, message);
            return None;
        }
        let table = self.graph.finish_loop(id, reducer, value, None, None);
        let per_frame = self.graph.loops_of(table).is_empty()
            && !self
                .graph
                .domain(table)
                .intersects(Domain::PIXEL.union(Domain::SIGNAL))
            && !reduces(&self.graph, value);
        if !per_frame {
            let message = format!(
                "a `{name}` is computed once per frame: its body may read parameters, time, the target, its index and other tables, not the pixel, an input, another reduction or an enclosing index"
            );
            self.error(result_span, message);
            return None;
        }
        Some(table)
    }

    /// A scan: the trail so far times `decay`, which is fixed for the frame,
    /// plus the light the body adds: the input's sample scaled by numbers that
    /// read only it and values fixed for the frame.
    pub(super) fn scan(&mut self, scan: &Scan) -> Checked<Node> {
        let Scan {
            direction,
            input,
            decay,
            light,
        } = scan;
        let Some(index) = self.signal(input) else {
            let message = format!(
                "`scan` reads an operator input; `{}` is not one",
                input.name.as_str()
            );
            self.error(input.span, message);
            return None;
        };
        let decay_span = decay.span;
        let decay = self.float(decay)?;
        let fixed = self.graph.loops_of(decay).is_empty()
            && !self
                .graph
                .domain(decay)
                .intersects(Domain::PIXEL.union(Domain::SIGNAL).union(Domain::TARGET));
        if !fixed {
            self.error(
                decay_span,
                "a scan's decay is fixed for the frame: it may depend on parameters and time, not on the pixel, a signal or a reduction",
            );
            return None;
        }
        let sample = self.graph.add(Op::Neighbor);
        let contribution = match light {
            None => sample,
            Some((name, body)) => {
                let depth = self.scopes.len();
                self.diagnostics
                    .extend(name_diagnostic(NameKind::Value, name));
                self.bind(name, SymbolKind::Let, Val::One(sample));
                let value = self.tail_block(body, Mode::Value);
                self.scopes.truncate(depth);
                let value = self.one(value?.value?, body.result.span)?;
                self.require(value, &Type::Color, body.result.span)?
            }
        };
        if !scan_term(&self.graph, contribution) {
            self.error(input.span,"a scan adds its sample scaled by numbers that depend on it, parameters and time alone");
            return None;
        }
        Some(self.graph.add(Op::Scan {
            direction: *direction,
            input: index,
            decay,
            contribution,
        }))
    }

    /// The input `around` names, read `offset` pixels along the fixture.
    pub(super) fn neighbor(&mut self, around: &Around, offset: Node) -> Checked<Node> {
        let name = &around.input;
        let Some(input) = self.signal(name) else {
            let message = format!(
                "`around` reads an operator input; `{}` is not one",
                name.name.as_str()
            );
            self.error(name.span, message);
            return None;
        };
        Some(self.graph.add(Op::Read {
            input,
            pixel: SignalPixel::Shifted(offset, around.edges),
        }))
    }

    /// A reduction bound, which counts whole iterations; a float rounds down.
    pub(super) fn bound_value(&mut self, expr: &Expr) -> Checked<Node> {
        self.int(expr)
    }

    /// Prove that `start..end` stays within the iteration limit, or defer the proof
    /// to binding when it depends on parameter lengths.
    pub(super) fn bound(&mut self, start: Node, end: Node, span: TextSpan) -> Checked<()> {
        if self.standalone {
            return Some(());
        }
        let range = self
            .graph
            .interval(start)
            .iterations_to(self.graph.interval(end));
        if range.max <= MAX_ITERATIONS as f64 {
            return Some(());
        }
        if depends_on_length(&self.graph, start) || depends_on_length(&self.graph, end) {
            self.length_bounds.push((start, end));
            return Some(());
        }
        self.error(
            span,
            format!(
                "cannot prove this reduction runs at most {MAX_ITERATIONS} times; bound it with literals, parameter ranges or `len()`"
            ),
        );
        None
    }
}
