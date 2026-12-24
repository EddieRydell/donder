//! Interpret the signed product traversal in affine.egg. A region's terms
//! are grouped by pixel atom in first-visit order. Keep this order when
//! building coefficients and accumulating the result.
use super::directed::{Fact, Kind, Plan};
use crate::optimize::Scope;
use donder_language::ir::{Node, Op, structural_operands};
use donder_language::values::Type;

#[derive(Clone)]
struct Region {
    usage: Kind,
    link: &'static Plan,
}

/// Publish every reachable term in lexical order. Only linear links can
/// head a region, so order that smaller set for the affine search.
pub(super) fn alternatives(
    g: &mut Scope,
    root: Node,
    choices: &mut Vec<(Node, Node)>,
    limit: usize,
) -> Vec<Node> {
    let mut regions = vec![
        Region {
            usage: Kind::Unused,
            link: &Plan::Keep
        };
        g.nodes().len()
    ];
    regions[root.index()].usage = Kind::Shared;
    let mut nodes = Vec::new();
    let mut links = Vec::new();
    for n in g.nodes().rev() {
        let parent = regions[n.index()].usage;
        if parent == Kind::Unused {
            continue;
        }
        let op = Kind::of(g, n);
        let (floats, left_pixel, right_pixel) = match *g.op(n) {
            Op::Binary(_, a, b) => (
                g.ty(a) == &Type::Float && g.ty(b) == &Type::Float,
                g.domain(a).per_pixel(),
                g.domain(b).per_pixel(),
            ),
            _ => (false, false, false),
        };
        let link = Fact::Linear {
            op,
            float: g.ty(n) == &Type::Float,
            pixel: g.domain(n).per_pixel(),
            floats,
            left_pixel,
            right_pixel,
        }
        .plan();
        let linear = !matches!(*link, Plan::Keep);
        if linear {
            links.push(n);
        }
        for child in structural_operands(g, n) {
            let previous = &mut regions[child.index()].usage;
            let fact = Fact::UseOf {
                op,
                rhs: matches!(*g.op(n),Op::Binary(_,_,rhs) if rhs==child),
                link: linear,
                parent,
                previous: *previous,
            };
            *previous = match fact.plan() {
                Plan::Inline => Kind::Inline,
                Plan::Shared => Kind::Shared,
                Plan::Preserve => Kind::Preserve,
                _ => unreachable!("affine use"),
            };
        }
        nodes.push(n);
        regions[n.index()].link = link;
    }
    nodes.reverse();
    links.reverse();
    links.sort_by_key(|&n| std::cmp::Reverse((g.domain(n).per_pixel(), !g.loops_of(n).is_empty())));
    for node in links {
        if choices.len() >= limit {
            break;
        }
        let mut form = Form::default();
        form.collect(g, &regions, node, &mut Vec::new(), false);
        if form.links == 0 {
            continue;
        }
        let shape = Fact::Distribution {
            links: form.links > 1,
            offsets: form.offset.len() > 1,
            repeated: form.atoms.iter().any(|(_, ts)| ts.len() > 1),
            factors: form.atoms.iter().any(|(_, ts)| ts[0].factors.len() > 1),
            negative: form.atoms.iter().any(|(_, ts)| ts[0].negative),
        };
        if let Plan::Products(product) = shape.plan() {
            let built = form.build(g, product);
            let proof = Fact::Distributed {
                different: built != node,
                source_finite: g.annotation(node).is_finite(),
                result_finite: g.annotation(built).is_finite(),
            };
            if matches!(*proof.plan(), Plan::Admit) {
                choices.push((node, built));
            }
        }
    }
    nodes
}

struct Term {
    value: Node,
    factors: Vec<Node>,
    negative: bool,
}

#[derive(Default)]
struct Form {
    atoms: Vec<(Node, Vec<Term>)>,
    offset: Vec<Term>,
    links: usize,
}

impl Form {
    fn collect(
        &mut self,
        g: &mut Scope,
        regions: &[Region],
        node: Node,
        factors: &mut Vec<Node>,
        negative: bool,
    ) {
        let Region { usage, link } = &regions[node.index()];
        let fact = Fact::Region {
            usage: *usage,
            root: self.links == 0,
            link: !matches!(**link, Plan::Keep),
            pixel: g.domain(node).per_pixel(),
        };
        let term = || Term {
            value: node,
            factors: factors.clone(),
            negative,
        };
        match fact.plan() {
            Plan::Keep => {}
            Plan::Offset => self.offset.push(term()),
            Plan::Atom => match self.atoms.iter_mut().find(|(atom, _)| *atom == node) {
                Some((_, terms)) => terms.push(term()),
                None => self.atoms.push((node, vec![term()])),
            },
            Plan::Expand => {
                self.links += 1;
                let mut descend = |p: &Plan, factors: &mut Vec<Node>| {
                    let (operand, sign) = match p {
                        Plan::Flip(inner) => (inner.as_ref(), !negative),
                        _ => (p, negative),
                    };
                    let child = operand.build(g, &[node]);
                    self.collect(g, regions, child, factors, sign);
                };
                match &**link {
                    Plan::Visit(a, b) => {
                        descend(a, factors);
                        descend(b, factors);
                    }
                    Plan::Flip(_) => descend(link, factors),
                    Plan::Scaled(pixel, scale) => {
                        factors.push(scale.build(g, &[node]));
                        let child = pixel.build(g, &[node]);
                        self.collect(g, regions, child, factors, negative);
                        factors.pop();
                    }
                    _ => unreachable!("affine traversal"),
                }
            }
            _ => unreachable!("affine region"),
        }
    }

    fn build(&self, g: &mut Scope, product: &Plan) -> Node {
        let mut sum = None;
        for (atom, terms) in &self.atoms {
            let fact = Fact::Coefficient {
                single: terms.len() == 1,
                scaled: !terms[0].factors.is_empty(),
            };
            let (piece, negative) = match fact.plan() {
                Plan::A => (*atom, terms[0].negative),
                Plan::Weighted(unit, scale) => {
                    let unit = unit.build(g, &[]);
                    let coefficient = scalar_sum(g, terms, Some(unit), product);
                    (scale.build(g, &[*atom, coefficient]), false)
                }
                _ => unreachable!("affine coefficient"),
            };
            sum = Some(accumulate(g, sum, piece, negative));
        }
        if !self.offset.is_empty() {
            let offset = scalar_sum(g, &self.offset, None, product);
            sum = Some(accumulate(g, sum, offset, false));
        }
        sum.unwrap_or_else(|| unreachable!("a pixel region contains an atom"))
    }
}

fn accumulate(g: &mut Scope, sum: Option<Node>, value: Node, negative: bool) -> Node {
    Fact::Accumulate {
        sum: sum.is_some(),
        negative,
    }
    .plan()
    .build(g, &[sum.unwrap_or(value), value])
}

fn scalar_sum(g: &mut Scope, terms: &[Term], unit: Option<Node>, product: &Plan) -> Node {
    let mut sum = None;
    for term in terms {
        let value = term
            .factors
            .iter()
            .fold(unit.unwrap_or(term.value), |a, &b| {
                product.build(g, &[a, b])
            });
        sum = Some(accumulate(g, sum, value, term.negative));
    }
    sum.unwrap_or_else(|| unreachable!("a sum has a term"))
}
