//! egg runs the equations over a lexical scope of the typed IR.
//! Concrete witnesses share the compiler arena and its smart constructors.
use super::{affine, rules};
use crate::semantics::Graph;
use donder_language::ir::Node;
use egg::{Analysis, Applier, DidMerge, EGraph, Id, PatternAst, Runner, Subst, Symbol, Var};

const ROUNDS: usize = 20;
const LIMIT: usize = 64;

use crate::show::Expr;

pub(super) struct Space {
    graph: Graph,
    ids: Vec<Option<Id>>,
    fuel: usize,
}

type EqGraph = EGraph<Expr, Space>;

impl Analysis<Expr> for Space {
    // Keep witnesses for side conditions on ranges, domains and sibling uses.
    type Data = Vec<Node>;
    fn make(_: &mut EqGraph, _: &Expr, _: Id) -> Self::Data {
        Vec::new()
    }
    fn merge(&mut self, to: &mut Self::Data, mut from: Self::Data) -> DidMerge {
        let changed = DidMerge(!from.is_empty(), !to.is_empty());
        to.append(&mut from);
        changed
    }
}

fn intern(eg: &mut EqGraph, n: Node) -> Id {
    if let Some(&Some(id)) = eg.analysis.ids.get(n.index()) {
        return id;
    }
    let children = eg
        .analysis
        .graph
        .op(n)
        .children(&eg.analysis.graph)
        .into_iter()
        .map(|x| intern(eg, x))
        .collect::<Box<[_]>>();
    let id = eg.add(Expr::new(
        crate::show::Head::of(&eg.analysis.graph, n),
        children,
    ));
    eg[id].data.push(n);
    let s = &mut eg.analysis;
    s.ids.resize(s.graph.nodes().len(), None);
    s.ids[n.index()] = Some(id);
    id
}

pub(super) struct Build<const N: usize> {
    pub(super) vars: [Var; N],
    pub(super) rhs: fn(&mut Graph, Node, [Node; N]) -> Option<Node>,
}
impl<const N: usize> Applier<Expr, Space> for Build<N> {
    fn vars(&self) -> Vec<Var> {
        self.vars.to_vec()
    }
    fn apply_one(
        &self,
        eg: &mut EqGraph,
        id: Id,
        subst: &Subst,
        _: Option<&PatternAst<Expr>>,
        _: Symbol,
    ) -> Vec<Id> {
        if eg.analysis.fuel == 0 {
            return Vec::new();
        }
        let root = eg[id].data[0];
        let mut args = [root; N];
        // egg already matched nested patterns modulo equality. For opaque
        // Rust premises, try a bounded number of concrete witnesses too.
        let mut variants = 1;
        for &v in &self.vars {
            variants = (variants * eg[subst[v]].data.len().min(4)).min(16);
        }
        let mut changed = Vec::new();
        for mut index in 0..variants {
            for (arg, &v) in args.iter_mut().zip(&self.vars) {
                let choices = &eg[subst[v]].data;
                let count = choices.len().min(4);
                *arg = choices[index % count];
                index /= count;
            }
            let g = &mut eg.analysis.graph;
            if let Some(n) = (self.rhs)(g, root, args) {
                assert_eq!(g.ty(root), g.ty(n));
                let other = intern(eg, n);
                if eg.union(id, other) {
                    changed.push(other);
                    eg.analysis.fuel -= 1;
                    if eg.analysis.fuel == 0 {
                        break;
                    }
                }
            }
        }
        changed
    }
}

pub(super) fn equations(g: Graph, root: Node) -> (Graph, Vec<Vec<Node>>) {
    let (rounds, limit, extra_nodes) = (ROUNDS, LIMIT, 8 * LIMIT);
    let nodes = donder_language::ir::reachable(&g, root);
    let len = g.nodes().len();
    let space = Space {
        graph: g,
        ids: vec![None; len],
        fuel: limit,
    };
    let mut runner = Runner::<Expr, Space, ()>::new(space)
        .with_iter_limit(rounds)
        .with_node_limit(len.saturating_add(extra_nodes))
        .with_time_limit(std::time::Duration::MAX);
    let eg = &mut runner.egraph;
    for &n in &nodes {
        intern(eg, n);
    }
    intern(eg, root);
    eg.rebuild();
    // Sibling exponent identities and affine regions depend on the whole lexical scope.
    let (mut nodes, users) = affine::regions(&eg.analysis.graph, root);
    nodes.sort_by_key(|&n| {
        std::cmp::Reverse((
            eg.analysis.graph.domain(n).per_pixel(),
            !eg.analysis.graph.loops_of(n).is_empty(),
        ))
    });
    let mut pairs = Vec::new();
    rules::seed(&mut eg.analysis.graph, &nodes, &mut pairs, limit);
    affine::alternatives(&mut eg.analysis.graph, &nodes, users, &mut pairs, limit);
    for (a, b) in pairs {
        let x = intern(eg, a);
        let y = intern(eg, b);
        if eg.union(x, y) {
            eg.analysis.fuel -= 1;
            if eg.analysis.fuel == 0 {
                break;
            }
        }
    }
    eg.rebuild();
    let runner = runner.run(rules::EQUATIONS.iter());
    let eg = runner.egraph;
    let mut classes: Vec<_> = eg
        .classes()
        .filter(|c| c.data.len() > 1)
        .map(|c| {
            let mut members = c.data.clone();
            members.sort_unstable();
            members
        })
        .collect();
    classes.sort_unstable_by_key(|c| c[0]);
    (eg.analysis.graph, classes)
}
