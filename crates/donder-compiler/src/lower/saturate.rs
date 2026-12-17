//! Bounded equality saturation of typed pointwise expressions. Keep concrete typed
//! witnesses in the source arena. Intern only terms touched by a match in
//! egg, so a reduction, pixel read or binding is an opaque, distinct leaf.
//! Every new witness goes through the same type, fold and CSE machinery as
//! the source. Only extraction cares how much it would cost to run.
use super::{affine, extract, rules};
use donder_language::ir::{Binary, Graph, Node, Op, Rebuild, Substitute, TooManyLoops};
use donder_runtime_types::Type;
use egg::{EGraph, Id};

egg::define_language! {
    enum Term {
        // Discriminants identify pure IR primitives within this compilation.
        Unary(u8, [Id; 1]),
        Binary(u8, [Id; 2]),
        Ternary(u8, [Id; 3]),
        Quaternary(u8, [Id; 4]),
        "if" = Select([Id;3]),
        Atom(u32),
    }
}

// Deterministic fuel. No commutation or distribution loops, no clock.
const ROUNDS: usize = 3;
pub(super) const LIMIT: usize = 64;

#[derive(Default)]
struct Space {
    eq: EGraph<Term, ()>,
    ids: Vec<Option<Id>>,
}

impl Space {
    fn leaf(&mut self, n: Node) -> Id {
        *self.ids[n.index()].get_or_insert_with(|| self.eq.add(Term::Atom(n.index() as u32)))
    }

    /// Import one operator at a time. Unmatched children are already
    /// hash-consed by the IR. A later match on such a child opens that
    /// atom and rebuild propagates the equality to every imported parent.
    fn intern(&mut self, g: &Graph, n: Node) -> Id {
        let term = match *g.op(n) {
            Op::Unary(op, x) => Term::Unary(op as u8, [self.leaf(x)]),
            Op::Binary(op, x, y) => Term::Binary(op as u8, [x, y].map(|n| self.leaf(n))),
            Op::Ternary(op, x, y, z) => Term::Ternary(op as u8, [x, y, z].map(|n| self.leaf(n))),
            Op::Quaternary(op, a, b, c, d) => {
                Term::Quaternary(op as u8, [a, b, c, d].map(|n| self.leaf(n)))
            }
            Op::Select(c, x, y) => Term::Select([c, x, y].map(|n| self.leaf(n))),
            _ => return self.leaf(n),
        };
        let id = self.eq.add(term);
        if let Some(old) = self.ids[n.index()].replace(id) {
            self.eq.union(old, id);
        }
        id
    }

    fn equal(&self, a: Node, b: Node) -> bool {
        let id = |n: Node| self.ids.get(n.index()).copied().flatten();
        matches!((id(a),id(b)), (Some(x),Some(y)) if self.eq.find(x)==self.eq.find(y))
    }

    fn merged(&self, n: Node) -> bool {
        self.ids
            .get(n.index())
            .copied()
            .flatten()
            .is_some_and(|i| self.eq[i].nodes.len() > 1)
    }

    fn extend(&mut self, g: &Graph, pairs: &[(Node, Node)]) {
        self.ids.resize(g.nodes().len(), None);
        for &(a, b) in pairs {
            let a = self.intern(g, a);
            let b = self.intern(g, b);
            self.eq.union(a, b);
        }
        self.eq.rebuild();
    }

    /// In source order, including equalities discovered by congruence.
    fn classes(&self, g: &Graph) -> Vec<Vec<Node>> {
        let mut classes = vec![Vec::new(); self.eq.nodes().len()];
        for (n, id) in g.nodes().zip(&self.ids) {
            if let Some(id) = id {
                classes[usize::from(self.eq.find(*id))].push(n);
            }
        }
        classes.retain(|c| c.len() > 1);
        classes.sort_unstable_by_key(|c| c[0]);
        classes
    }
}

pub(super) fn optimize(g: &mut Graph, root: Node) -> Result<Option<(Graph, Node)>, TooManyLoops> {
    let (nodes, users) = affine::regions(g, root);
    let mut pairs = Vec::new();
    let original = g.nodes().len();
    rules::seed(g, &nodes, &mut pairs);
    affine::alternatives(g, &nodes, users, &mut pairs);
    let mut space: Option<Space> = None;
    let mut classes: Vec<Vec<Node>> = Vec::new();
    let mut fuel = LIMIT;
    let mut frontier = nodes;
    frontier.extend(g.nodes().skip(original));
    for _ in 0..ROUNDS {
        // Match a product through any equivalent child, including the
        // previous round's factorizations. Revisit parents of merged terms.
        let mut alternatives = vec![&[][..]; g.nodes().len()];
        for class in &classes {
            for &n in class {
                alternatives[n.index()] = class.as_slice();
            }
        }
        let previous = g.nodes().len();
        for &n in &frontier {
            if pairs.len() >= fuel {
                break;
            }
            let choices = |x: Node| {
                let members = alternatives[x.index()];
                members
                    .iter()
                    .copied()
                    .chain(members.is_empty().then_some(x))
                    .take(4)
            };
            if let Op::Select(c, a, b) = *g.op(n) {
                for x in choices(a) {
                    for y in choices(b) {
                        if let Some(z) = rules::factor_choice(g, c, x, y)
                            && n != z
                        {
                            pairs.push((n, z));
                        }
                    }
                }
                continue;
            }
            let Op::Binary(op @ (Binary::Add | Binary::Subtract | Binary::Multiply), a, b) =
                *g.op(n)
            else {
                continue;
            };
            if op == Binary::Multiply {
                if let Some((value, scale)) = rules::scale_pair(g, a, b) {
                    for x in choices(value) {
                        if let Some(z) = rules::reassociate(g, x, scale) {
                            pairs.push((n, z));
                        }
                    }
                }
            } else if matches!(g.ty(n), Type::Float | Type::Color) {
                for x in choices(a) {
                    for y in choices(b) {
                        if let Some(z) = rules::combine(g, op, x, y)
                            && z != n
                        {
                            pairs.push((n, z));
                        }
                    }
                }
            }
        }
        pairs.retain(|&(x, y)| x != y);
        if let Some(s) = &space {
            pairs.retain(|&(a, b)| !s.equal(a, b));
        }
        if pairs.is_empty() {
            break;
        }
        pairs.truncate(fuel);
        fuel -= pairs.len();
        let space = space.get_or_insert_with(Space::default);
        space.extend(g, &pairs);
        classes = space.classes(g);
        if fuel == 0 {
            break;
        }
        // Only a new term or a parent of an enlarged class can match anew.
        frontier = g
            .nodes()
            .filter(|&n| {
                n.index() >= previous
                    || matches!(*g.op(n), Op::Binary(_,a,b) | Op::Select(_,a,b) if space.merged(a)||space.merged(b))
            })
            .collect();
        pairs.clear();
    }
    drop(space);
    if classes.is_empty() {
        return Ok(None);
    }
    let Some(mut picks) = extract::choose(g, root, &classes) else {
        return Ok(None);
    };
    let mut target = Graph::new(g.params().to_vec(), g.inputs());
    let result = Rebuild::new(g).node(&mut target, root, &mut picks)?;
    Ok(Some((target, result)))
}

pub(super) struct Picks(pub(super) Vec<Option<Node>>);
impl Substitute for Picks {
    fn redirect(&mut self, n: Node) -> Option<Node> {
        self.0[n.index()]
    }
}
