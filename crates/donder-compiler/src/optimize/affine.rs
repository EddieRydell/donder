//! Affine forms. A per-pixel float that adds, subtracts, negates and scales
//! by values of earlier stages is a sum of pixel-varying values (atoms), each
//! times a coefficient, plus an offset; the coefficients and the offset are
//! computed in their own stages. A region of such operations, each used once,
//! is computed in that form when it takes fewer per-pixel operations, so
//! `(pixel.x * dx - low) / span` costs a multiply-add per atom. Real-number
//! algebra may change rounding.
use crate::semantics::Graph;
use donder_language::ir::structural_operands;
use donder_language::ir::{Binary, Node, Op, Unary};
use donder_language::values::Type;

/// A single affine use can absorb its operand. A domain boundary keeps
/// the source grouping, even when another use also consumes the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    Unused,
    Inline,
    Shared,
    Preserve,
}

fn domain_input(parent: &Op, operand: Node) -> bool {
    match *parent {
        Op::Binary(Binary::Divide | Binary::Remainder, _, denominator) => operand == denominator,
        Op::Binary(Binary::Atan2 | Binary::Power, ..) | Op::Unary(Unary::Sqrt | Unary::Log, _) => {
            true
        }
        _ => false,
    }
}

pub(super) fn regions(graph: &Graph, root: Node) -> (Vec<Node>, Vec<Use>) {
    let mut users = vec![Use::Unused; graph.nodes().len()];
    users[root.index()] = Use::Shared;
    let mut nodes = Vec::new();
    for node in graph.nodes().rev() {
        if users[node.index()] == Use::Unused {
            continue;
        }
        nodes.push(node);
        let link = is_link(graph, node);
        let preserve = link && users[node.index()] == Use::Preserve;
        for operand in structural_operands(graph, node) {
            let uses = &mut users[operand.index()];
            *uses = if preserve || *uses == Use::Preserve || domain_input(graph.op(node), operand) {
                Use::Preserve
            } else if link && *uses == Use::Unused {
                Use::Inline
            } else {
                Use::Shared
            };
        }
    }
    nodes.reverse();
    (nodes, users)
}

/// Offer a single distributed form per maximal linear region. Never
/// enumerate permutations of its summands.
pub(super) fn alternatives(
    graph: &mut Graph,
    nodes: &[Node],
    users: Vec<Use>,
    choices: &mut Vec<(Node, Node)>,
    limit: usize,
) {
    let regions = Regions { users: &users };
    for &node in nodes {
        if choices.len() >= limit {
            break;
        }
        if users[node.index()] != Use::Shared || !is_link(graph, node) {
            continue;
        }
        let mut form = Form::default();
        regions.collect(graph, node, &mut Vec::new(), false, &mut form);
        // Only distribute when coefficients can combine, an offset
        // can be collected or a negation can be absorbed.
        if form.links > 1
            && (form.offset.len() > 1
                || form.atoms.iter().any(|(_, terms)| {
                    terms.len() > 1 || terms[0].factors.len() > 1 || terms[0].negative
                }))
        {
            let built = form.build(graph);
            if built != node
                && graph.annotation(node).is_finite()
                && graph.annotation(built).is_finite()
            {
                choices.push((node, built));
            }
        }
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
    users: &'a [Use],
}

impl Regions<'_> {
    /// Whether `node` is part of its one user's region.
    fn absorbed(&self, node: Node) -> bool {
        self.users[node.index()] == Use::Inline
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
        let inner = form.links == 0 || self.absorbed(node);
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
