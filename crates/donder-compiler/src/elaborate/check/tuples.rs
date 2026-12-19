//! Tuples: values of several items. Checking splits a tuple into one node per
//! item, so the IR, bytecode and runtime only ever see the items.
use super::super::builtins::{describe, type_text};
use super::{Checked, Checker, DeclaredEnum, resolve_type};
use donder_language::Type;
use donder_language::ir::{self, Binary, Node, Op, Param, Unary};
use donder_language::script::Diagnostic;
use donder_language::script::syntax::ast::{Expr, TypeExpr, TypeKind};
use donder_language::script::syntax::lexer::TextSpan;

/// A checked value: one IR node, or a tuple of values.
#[derive(Clone, Debug)]
pub(crate) enum Val {
    One(Node),
    Tuple(Vec<Val>),
}

impl Val {
    /// Its nodes, in order.
    pub(super) fn leaves(&self) -> Vec<Node> {
        let mut leaves = Vec::new();
        self.collect(&mut leaves);
        leaves
    }

    fn collect(&self, leaves: &mut Vec<Node>) {
        match self {
            Self::One(node) => leaves.push(*node),
            Self::Tuple(items) => items.iter().for_each(|item| item.collect(leaves)),
        }
    }

    /// A value of the same shape with `leaves` in order.
    pub(super) fn rebuilt(&self, leaves: &mut impl Iterator<Item = Node>) -> Self {
        match self {
            Self::One(_) => Self::One(
                leaves
                    .next()
                    .unwrap_or_else(|| unreachable!("a leaf for every leaf")),
            ),
            Self::Tuple(items) => {
                Self::Tuple(items.iter().map(|item| item.rebuilt(leaves)).collect())
            }
        }
    }
}

/// The type of a [`Val`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shape {
    One(Type),
    Tuple(Vec<Shape>),
}

impl Shape {
    /// As scripts spell it: `float` or `(float, color)`.
    pub(crate) fn text(&self) -> String {
        match self {
            Self::One(ty) => type_text(ty),
            Self::Tuple(items) => format!(
                "({})",
                items.iter().map(Self::text).collect::<Vec<_>>().join(", ")
            ),
        }
    }

    /// As diagnostics name it: `a float` or `a tuple (float, float)`.
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::One(ty) => describe(ty),
            Self::Tuple(_) => format!("a tuple {}", self.text()),
        }
    }

    /// The one type it is, unless it is a tuple.
    pub(crate) fn one(&self) -> Option<&Type> {
        match self {
            Self::One(ty) => Some(ty),
            Self::Tuple(_) => None,
        }
    }

    fn leaves(&self, leaves: &mut Vec<Type>) {
        match self {
            Self::One(ty) => leaves.push(ty.clone()),
            Self::Tuple(items) => items.iter().for_each(|item| item.leaves(leaves)),
        }
    }

    /// The parameter slots of a function argument of this type.
    pub(super) fn params(&self) -> Vec<Param> {
        let mut leaves = Vec::new();
        self.leaves(&mut leaves);
        leaves
            .into_iter()
            .map(|ty| Param {
                ty,
                domain: ir::Domain::PARAM,
                range: None,
            })
            .collect()
    }

    /// A value of this type reading parameter slots from `next` on.
    pub(super) fn read(&self, graph: &mut ir::Graph, next: &mut u32) -> Val {
        match self {
            Self::One(_) => {
                let node = graph.add(Op::Param(*next));
                *next += 1;
                Val::One(node)
            }
            Self::Tuple(items) => {
                Val::Tuple(items.iter().map(|item| item.read(graph, next)).collect())
            }
        }
    }
}

/// A type that may be a tuple: an argument's, result's or `let`'s.
pub(super) fn resolve_shape(ty: &TypeExpr, enums: &[DeclaredEnum]) -> Result<Shape, Diagnostic> {
    match &ty.kind {
        TypeKind::Tuple(items) => Ok(Shape::Tuple(
            items
                .iter()
                .map(|item| resolve_shape(item, enums))
                .collect::<Result<_, _>>()?,
        )),
        _ => resolve_type(ty, enums).map(Shape::One),
    }
}

impl Checker {
    pub(super) fn shape(&self, val: &Val) -> Shape {
        match val {
            Val::One(node) => Shape::One(self.graph.ty(*node).clone()),
            Val::Tuple(items) => Shape::Tuple(items.iter().map(|item| self.shape(item)).collect()),
        }
    }

    /// The node of a value that is not a tuple.
    pub(super) fn one(&mut self, val: Val, span: TextSpan) -> Checked<Node> {
        match val {
            Val::One(node) => Some(node),
            Val::Tuple(_) => {
                let message = format!("expected one value, found {}", self.shape(&val).describe());
                self.error(span, message);
                None
            }
        }
    }

    /// `val` as a value of type `expected`, converting numbers item by item.
    pub(super) fn require_val(
        &mut self,
        val: Val,
        expected: &Shape,
        span: TextSpan,
    ) -> Checked<Val> {
        match (val, expected) {
            (Val::One(node), Shape::One(ty)) => self.require(node, ty, span).map(Val::One),
            (Val::Tuple(items), Shape::Tuple(types)) if items.len() == types.len() => {
                let items = items
                    .into_iter()
                    .zip(types)
                    .map(|(item, ty)| self.require_val(item, ty, span))
                    .collect::<Vec<_>>();
                Some(Val::Tuple(items.into_iter().collect::<Option<_>>()?))
            }
            (val, expected) => {
                let message = format!(
                    "expected {}, found {}",
                    expected.describe(),
                    self.shape(&val).describe()
                );
                self.error(span, message);
                None
            }
        }
    }

    /// Two values of one type, item by item.
    pub(super) fn unify_val(&mut self, a: Val, b: Val, span: TextSpan) -> Checked<(Val, Val)> {
        match (a, b) {
            (Val::One(a), Val::One(b)) => self
                .unify(a, b, span)
                .map(|(a, b)| (Val::One(a), Val::One(b))),
            (Val::Tuple(a), Val::Tuple(b)) if a.len() == b.len() => {
                let mut left = Vec::new();
                let mut right = Vec::new();
                for (a, b) in a.into_iter().zip(b) {
                    let (a, b) = self.unify_val(a, b, span)?;
                    left.push(a);
                    right.push(b);
                }
                Some((Val::Tuple(left), Val::Tuple(right)))
            }
            (a, b) => {
                let message = format!(
                    "the branches produce {} and {}",
                    self.shape(&a).describe(),
                    self.shape(&b).describe()
                );
                self.error(span, message);
                None
            }
        }
    }

    /// `yes` where `condition` holds, else `no`, of one shape.
    pub(super) fn select_val(&mut self, condition: Node, yes: &Val, no: &Val) -> Val {
        match (yes, no) {
            (Val::Tuple(yes), Val::Tuple(no)) => Val::Tuple(
                yes.iter()
                    .zip(no)
                    .map(|(yes, no)| self.select_val(condition, yes, no))
                    .collect(),
            ),
            (Val::One(yes), Val::One(no)) => Val::One(self.graph.select(condition, *yes, *no)),
            _ => unreachable!("unified values share a shape"),
        }
    }

    /// Arm `k` where the enum `index` is option `k`, of one shape.
    pub(super) fn switch_val(&mut self, index: Node, arms: &[&Val]) -> Val {
        match arms[0] {
            Val::Tuple(items) => Val::Tuple(
                (0..items.len())
                    .map(|item| {
                        let parts = arms
                            .iter()
                            .map(|arm| match arm {
                                Val::Tuple(items) => &items[item],
                                Val::One(_) => unreachable!("unified values share a shape"),
                            })
                            .collect::<Vec<_>>();
                        self.switch_val(index, &parts)
                    })
                    .collect(),
            ),
            Val::One(_) => {
                let arms = arms
                    .iter()
                    .map(|arm| match arm {
                        Val::One(node) => *node,
                        Val::Tuple(_) => unreachable!("unified values share a shape"),
                    })
                    .collect();
                Val::One(self.graph.switch(index, arms))
            }
        }
    }

    /// `(a, b, ...)`.
    pub(super) fn tuple(&mut self, items: &[Expr]) -> Checked<Val> {
        let items = items.iter().map(|item| self.item(item)).collect::<Vec<_>>();
        Some(Val::Tuple(items.into_iter().collect::<Option<_>>()?))
    }

    /// `target.index`.
    pub(super) fn tuple_item(
        &mut self,
        target: &Expr,
        index: usize,
        span: TextSpan,
    ) -> Checked<Val> {
        match self.item(target)? {
            Val::Tuple(items) if index < items.len() => Some(items[index].clone()),
            Val::Tuple(items) => {
                let message = format!(
                    "this tuple has {} items, numbered from 0 to {}",
                    items.len(),
                    items.len() - 1
                );
                self.error(span, message);
                None
            }
            val => {
                let message = format!(
                    "only tuples have numbered items, not {}",
                    self.shape(&val).describe()
                );
                self.error(span, message);
                None
            }
        }
    }

    /// `f` of the items at each position of `values`, of which those that are
    /// tuples share a length; a value that is no tuple goes to every position.
    pub(super) fn zip_with(
        &mut self,
        values: &[Val],
        span: TextSpan,
        f: &mut dyn FnMut(&mut Self, &[Node]) -> Checked<Node>,
    ) -> Checked<Val> {
        let lengths = values
            .iter()
            .filter_map(|value| match value {
                Val::Tuple(items) => Some(items.len()),
                Val::One(_) => None,
            })
            .collect::<Vec<_>>();
        let Some(&length) = lengths.first() else {
            let nodes = values.iter().flat_map(Val::leaves).collect::<Vec<_>>();
            return f(self, &nodes).map(Val::One);
        };
        if lengths.iter().any(|&other| other != length) {
            let shapes = values
                .iter()
                .map(|value| self.shape(value).describe())
                .collect::<Vec<_>>();
            self.error(
                span,
                format!(
                    "tuples combine item by item, so their lengths match; found {}",
                    shapes.join(" and ")
                ),
            );
            return None;
        }
        let mut items = Vec::with_capacity(length);
        for position in 0..length {
            let at = values
                .iter()
                .map(|value| match value {
                    Val::Tuple(items) => items[position].clone(),
                    one => one.clone(),
                })
                .collect::<Vec<_>>();
            items.push(self.zip_with(&at, span, f)?);
        }
        Some(Val::Tuple(items))
    }

    /// `-value`, item by item.
    pub(super) fn negate(&mut self, value: Val, span: TextSpan) -> Checked<Val> {
        self.zip_with(
            &[value],
            span,
            &mut |checker, nodes| match checker.graph.ty(nodes[0]) {
                Type::Int | Type::Float => Some(checker.graph.unary(Unary::Negate, nodes[0])),
                ty => {
                    let message = format!("`-` needs a number, found {}", describe(ty));
                    checker.error(span, message);
                    None
                }
            },
        )
    }

    /// The sum of `values`' nodes, as floats.
    fn float_sum(&mut self, nodes: &[Node]) -> Node {
        let nodes = nodes
            .iter()
            .map(|&node| self.as_float(node))
            .collect::<Vec<_>>();
        let (&first, rest) = nodes
            .split_first()
            .unwrap_or_else(|| unreachable!("a tuple has items"));
        rest.iter().fold(first, |sum, &node| {
            self.graph.binary(Binary::Add, sum, node)
        })
    }

    fn as_float(&mut self, node: Node) -> Node {
        match self.graph.ty(node) {
            Type::Int => self.graph.unary(Unary::IntToFloat, node),
            _ => node,
        }
    }

    /// The numbers of a point: a tuple of numbers, or one number.
    fn coordinates(&mut self, value: &Val, span: TextSpan) -> Checked<Vec<Node>> {
        let nodes = match value {
            Val::One(node) => vec![*node],
            Val::Tuple(items) if items.iter().all(|item| matches!(item, Val::One(_))) => {
                value.leaves()
            }
            Val::Tuple(_) => Vec::new(),
        };
        if nodes.is_empty()
            || nodes
                .iter()
                .any(|&node| !matches!(self.graph.ty(node), Type::Int | Type::Float))
        {
            let message = format!(
                "expected a point, a tuple of numbers, found {}",
                self.shape(value).describe()
            );
            self.error(span, message);
            return None;
        }
        Some(nodes.into_iter().map(|node| self.as_float(node)).collect())
    }

    /// The coordinates of two points of one dimension.
    fn points(&mut self, values: &[Val], spans: &[TextSpan]) -> Checked<(Vec<Node>, Vec<Node>)> {
        let a = self.coordinates(&values[0], spans[0]);
        let b = self.coordinates(&values[1], spans[1]);
        let (a, b) = (a?, b?);
        if a.len() != b.len() {
            let message = format!("the points have {} and {} coordinates", a.len(), b.len());
            self.error(spans[0].to(spans[1]), message);
            return None;
        }
        Some((a, b))
    }

    fn dot_nodes(&mut self, a: &[Node], b: &[Node]) -> Node {
        let products = a
            .iter()
            .zip(b)
            .map(|(&a, &b)| self.graph.binary(Binary::Multiply, a, b))
            .collect::<Vec<_>>();
        self.float_sum(&products)
    }

    pub(crate) fn length(&mut self, values: &[Val], spans: &[TextSpan]) -> Checked<Val> {
        let point = self.coordinates(&values[0], spans[0])?;
        let squares = self.dot_nodes(&point, &point);
        Some(Val::One(self.graph.unary(Unary::Sqrt, squares)))
    }

    pub(crate) fn distance(&mut self, values: &[Val], spans: &[TextSpan]) -> Checked<Val> {
        let (a, b) = self.points(values, spans)?;
        let offset = a
            .iter()
            .zip(&b)
            .map(|(&a, &b)| self.graph.binary(Binary::Subtract, a, b))
            .collect::<Vec<_>>();
        let squares = self.dot_nodes(&offset, &offset);
        Some(Val::One(self.graph.unary(Unary::Sqrt, squares)))
    }

    pub(crate) fn dot(&mut self, values: &[Val], spans: &[TextSpan]) -> Checked<Val> {
        let (a, b) = self.points(values, spans)?;
        Some(Val::One(self.dot_nodes(&a, &b)))
    }

    pub(crate) fn normalize(&mut self, values: &[Val], spans: &[TextSpan]) -> Checked<Val> {
        let point = self.coordinates(&values[0], spans[0])?;
        let squares = self.dot_nodes(&point, &point);
        let length = self.graph.unary(Unary::Sqrt, squares);
        let items = point
            .iter()
            .map(|&coordinate| Val::One(self.graph.binary(Binary::Divide, coordinate, length)))
            .collect::<Vec<_>>();
        Some(match <[Val; 1]>::try_from(items) {
            Ok([one]) => one,
            Err(items) => Val::Tuple(items),
        })
    }

    pub(crate) fn rotate(&mut self, values: &[Val], spans: &[TextSpan]) -> Checked<Val> {
        let point = self.coordinates(&values[0], spans[0])?;
        let angle = match values[1] {
            Val::One(node) => self.require(node, &Type::Float, spans[1])?,
            ref tuple => {
                let message = format!("expected a float, found {}", self.shape(tuple).describe());
                self.error(spans[1], message);
                return None;
            }
        };
        let [x, y] = <[Node; 2]>::try_from(point).ok().or_else(|| {
            self.error(
                spans[0],
                "`rotate` turns a point of two coordinates, `(x, y)`",
            );
            None
        })?;
        let graph = &mut self.graph;
        let (cos, sin) = (
            graph.unary(Unary::Cos, angle),
            graph.unary(Unary::Sin, angle),
        );
        let (x_cos, y_sin) = (
            graph.binary(Binary::Multiply, x, cos),
            graph.binary(Binary::Multiply, y, sin),
        );
        let (x_sin, y_cos) = (
            graph.binary(Binary::Multiply, x, sin),
            graph.binary(Binary::Multiply, y, cos),
        );
        Some(Val::Tuple(vec![
            Val::One(graph.binary(Binary::Subtract, x_cos, y_sin)),
            Val::One(graph.binary(Binary::Add, x_sin, y_cos)),
        ]))
    }
}
