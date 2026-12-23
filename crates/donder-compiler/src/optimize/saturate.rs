//! egg runs the equations over a lexical scope of the typed IR.
//! Concrete witnesses share the compiler arena and its smart constructors.
use super::{affine, rules};
use crate::semantics::Graph;
use donder_language::ir::Node;
use egg::{Analysis, Applier, DidMerge, EGraph, Id, PatternAst, Runner, Subst, Symbol, Var};

#[cfg(not(feature = "tooling"))]
const ROUNDS: usize = 20;
#[cfg(not(feature = "tooling"))]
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
    #[cfg(feature = "tooling")]
    let _timer = crate::experiment::timer(|s| &mut s.scope_saturation);
    #[cfg(feature = "tooling")]
    let (rounds, limit, extra_nodes) = {
        let c = crate::experiment::config();
        (c.rounds, c.unions, c.extra_nodes)
    };
    #[cfg(not(feature = "tooling"))]
    let (rounds, limit, extra_nodes) = (ROUNDS, LIMIT, 8 * LIMIT);
    #[cfg(feature = "tooling")]
    super::egglog::export(&g, root);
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
    for n in nodes {
        intern(eg, n);
    }
    let class = intern(eg, root);
    eg.rebuild();
    // The sibling and affine laws require a whole lexical scope.
    RegionLaws(root).apply_one(eg, class, &Subst::default(), None, Symbol::from("regions"));
    eg.rebuild();
    let runner = runner.run(rules::EQUATIONS.iter().filter(|rule| {
        #[cfg(feature = "tooling")]
        { crate::experiment::rule_enabled(rule.name.as_str()) }
        #[cfg(not(feature = "tooling"))]
        { let _ = rule; true }
    }));
    #[cfg(feature = "tooling")]
    crate::experiment::record(|s| {
        s.scopes += 1;
        s.iterations += runner.iterations.len();
        s.unions += limit - runner.egraph.analysis.fuel;
        s.enodes += runner.egraph.total_size();
        s.eclasses += runner.egraph.number_of_classes();
        if runner.egraph.analysis.fuel == 0 {
            s.fuel_exhausted += 1;
        } else {
            match &runner.stop_reason {
                Some(egg::StopReason::Saturated) => s.saturated += 1,
                Some(egg::StopReason::IterationLimit(_)) => s.iteration_limited += 1,
                Some(egg::StopReason::NodeLimit(_)) => s.node_limited += 1,
                _ => s.other_stop += 1,
            }
        }
    });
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

struct RegionLaws(Node);

impl Applier<Expr, Space> for RegionLaws {
    fn apply_one(
        &self,
        eg: &mut EqGraph,
        class: Id,
        _: &Subst,
        _: Option<&PatternAst<Expr>>,
        _: Symbol,
    ) -> Vec<Id> {
        let limit = eg.analysis.fuel;
        if limit == 0 {
            return vec![];
        }
        let g = &mut eg.analysis.graph;
        let (mut nodes, users) = affine::regions(g, self.0);
        // Successful unions share a budget. Stable order breaks ties by
        // original graph order, prioritizing pixel loops over uniform setup.
        nodes.sort_by_key(|&n| {
            std::cmp::Reverse((g.domain(n).per_pixel(), !g.loops_of(n).is_empty()))
        });
        let mut pairs = Vec::new();
        #[cfg(feature = "tooling")]
        let seed = crate::experiment::rule_enabled("seed");
        #[cfg(not(feature = "tooling"))]
        let seed = true;
        #[cfg(feature = "tooling")]
        let affine = crate::experiment::rule_enabled("affine");
        #[cfg(not(feature = "tooling"))]
        let affine = true;
        if seed { rules::seed(g, &nodes, &mut pairs, limit); }
        if affine { affine::alternatives(g, &nodes, users, &mut pairs, limit); }
        let before = eg.analysis.fuel;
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
        if eg.analysis.fuel == before {
            vec![]
        } else {
            vec![class]
        }
    }
}
