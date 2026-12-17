//! Affine forms. A per-pixel float that adds, subtracts, negates and scales
//! by values of earlier stages is a sum of pixel-varying values (atoms), each
//! times a coefficient, plus an offset; the coefficients and the offset are
//! computed in their own stages. A region of such operations, each used once,
//! is computed in that form when it takes fewer per-pixel operations, so
//! `(pixel.x * dx - low) / span` costs a multiply-add per atom. Real-number
//! algebra may change rounding.
use super::{reachable, structural_operands};
use donder_language::ir::{Binary, Graph, Node, Op, Rebuild, Substitute, TooManyLoops, Unary};
use donder_runtime_types::Type;
use std::collections::HashMap;

/// `graph` with each region whose affine form is cheaper computed in it.
pub(super) fn normalize(mut graph: Graph, root: Node) -> Result<(Graph, Node), TooManyLoops> {
    let nodes = reachable(&graph, root);
    let mut users: HashMap<Node, Vec<Node>> = HashMap::new();
    for &node in &nodes {
        for operand in structural_operands(&graph, node) {
            users.entry(operand).or_default().push(node);
        }
    }
    let regions = Regions {
        root,
        users: &users,
    };
    let mut redirects = HashMap::new();
    for &node in &nodes {
        if !is_link(&graph, node) || regions.absorbed(&graph, node) {
            continue;
        }
        let mut form = Form::default();
        regions.collect(&graph, node, &mut Vec::new(), false, &mut form);
        if super::cost::affine(form.links, form.cost()) {
            let built = form.build(&mut graph);
            redirects.insert(node, built);
        }
    }
    if redirects.is_empty() {
        return Ok((graph, root));
    }
    let mut target = Graph::new(graph.params().to_vec(), graph.inputs());
    let root = Rebuild::new(&graph).node(&mut target, root, &mut Redirects(redirects))?;
    Ok((target, root))
}

struct Redirects(HashMap<Node, Node>);

impl Substitute for Redirects {
    fn redirect(&mut self, node: Node) -> Option<Node> {
        self.0.get(&node).copied()
    }
}

/// Whether `node` is a per-pixel float of the operations an affine form
/// holds: a sum, a difference, a negation, or a product with one per-pixel
/// factor.
fn is_link(graph: &Graph, node: Node) -> bool {
    let float = |node| *graph.ty(node) == Type::Float;
    let per_pixel = |node| graph.domain(node).per_pixel();
    if !float(node) || !per_pixel(node) {
        return false;
    }
    match *graph.op(node) {
        Op::Binary(Binary::Add | Binary::Subtract, a, b) => float(a) && float(b),
        Op::Binary(Binary::Multiply, a, b) => float(a) && float(b) && per_pixel(a) != per_pixel(b),
        Op::Unary(Unary::Negate, _) => true,
        _ => false,
    }
}

struct Regions<'a> {
    root: Node,
    users: &'a HashMap<Node, Vec<Node>>,
}

impl Regions<'_> {
    /// Whether `node` is part of its one user's region.
    fn absorbed(&self, graph: &Graph, node: Node) -> bool {
        node != self.root
            && matches!(self.users.get(&node).map(Vec::as_slice), Some(&[user]) if is_link(graph, user))
    }

    /// The terms of `node` times `factors`, negated when `negative`.
    fn collect(
        &self,
        graph: &Graph,
        node: Node,
        factors: &mut Vec<Node>,
        negative: bool,
        form: &mut Form,
    ) {
        let inner = form.links == 0 || self.absorbed(graph, node);
        if inner && is_link(graph, node) {
            form.links += 1;
            match *graph.op(node) {
                Op::Binary(Binary::Add, a, b) => {
                    self.collect(graph, a, factors, negative, form);
                    self.collect(graph, b, factors, negative, form);
                }
                Op::Binary(Binary::Subtract, a, b) => {
                    self.collect(graph, a, factors, negative, form);
                    self.collect(graph, b, factors, !negative, form);
                }
                Op::Unary(Unary::Negate, a) => self.collect(graph, a, factors, !negative, form),
                Op::Binary(Binary::Multiply, a, b) => {
                    let (pixel, scale) = if graph.domain(a).per_pixel() {
                        (a, b)
                    } else {
                        (b, a)
                    };
                    factors.push(scale);
                    self.collect(graph, pixel, factors, negative, form);
                    factors.pop();
                }
                _ => unreachable!("a link is a sum, a difference, a negation or a product"),
            }
            return;
        }
        let term = Term {
            value: node,
            factors: factors.clone(),
            negative,
        };
        if graph.domain(node).per_pixel() {
            match form.atoms.iter_mut().find(|(atom, _)| *atom == node) {
                Some((_, terms)) => terms.push(term),
                None => form.atoms.push((node, vec![term])),
            }
        } else {
            form.offset.push(term);
        }
    }
}

/// A value times factors, negated or not.
struct Term {
    value: Node,
    factors: Vec<Node>,
    negative: bool,
}

#[derive(Default)]
struct Form {
    /// Each atom, in the order the region reaches it, and its terms.
    atoms: Vec<(Node, Vec<Term>)>,
    offset: Vec<Term>,
    /// Per-pixel operations of the region as written.
    links: usize,
}

impl Form {
    /// Whether an atom's terms are the atom itself, added or subtracted.
    fn unit(terms: &[Term]) -> Option<bool> {
        match terms {
            [term] if term.factors.is_empty() => Some(term.negative),
            _ => None,
        }
    }

    /// Per-pixel operations of the form: a product per scaled atom, a sum
    /// or difference joining each further atom and the offset, and a
    /// negation when the form starts with a subtracted atom.
    fn cost(&self) -> usize {
        let products = self
            .atoms
            .iter()
            .filter(|(_, terms)| Self::unit(terms).is_none())
            .count();
        let joins = self.atoms.len() - 1 + usize::from(!self.offset.is_empty());
        let negation = self
            .atoms
            .first()
            .is_some_and(|(_, terms)| Self::unit(terms) == Some(true));
        products + joins + usize::from(negation)
    }

    fn build(&self, graph: &mut Graph) -> Node {
        let mut sum: Option<Node> = None;
        for (atom, terms) in &self.atoms {
            let (piece, negative) = match Self::unit(terms) {
                Some(negative) => (*atom, negative),
                None => {
                    let factors: Vec<Term> = terms
                        .iter()
                        .map(|term| Term {
                            value: graph.float(1.0),
                            factors: term.factors.clone(),
                            negative: term.negative,
                        })
                        .collect();
                    let coefficient = scalar_sum(graph, &factors);
                    (graph.binary(Binary::Multiply, *atom, coefficient), false)
                }
            };
            sum = Some(match (sum, negative) {
                (None, false) => piece,
                (None, true) => graph.unary(Unary::Negate, piece),
                (Some(sum), false) => graph.binary(Binary::Add, sum, piece),
                (Some(sum), true) => graph.binary(Binary::Subtract, sum, piece),
            });
        }
        let sum = sum.unwrap_or_else(|| unreachable!("a per-pixel region has an atom"));
        if self.offset.is_empty() {
            return sum;
        }
        let offset = scalar_sum(graph, &self.offset);
        graph.binary(Binary::Add, sum, offset)
    }
}

/// The sum of `terms`, each its value times its factors.
fn scalar_sum(graph: &mut Graph, terms: &[Term]) -> Node {
    let mut sum: Option<Node> = None;
    for term in terms {
        let product = term.factors.iter().fold(term.value, |product, &factor| {
            graph.binary(Binary::Multiply, product, factor)
        });
        sum = Some(match (sum, term.negative) {
            (None, false) => product,
            (None, true) => graph.unary(Unary::Negate, product),
            (Some(sum), false) => graph.binary(Binary::Add, sum, product),
            (Some(sum), true) => graph.binary(Binary::Subtract, sum, product),
        });
    }
    sum.unwrap_or_else(|| unreachable!("a sum has a term"))
}
