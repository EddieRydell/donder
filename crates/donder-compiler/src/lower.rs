//! Lower in declaration order. Each lexical index is assigned once. Helper
//! applications already resolve their parameters to the caller's arguments.
use crate::optimize::Scope;
use crate::semantics::Graph;
use donder_language::{
    Shared,
    ir::{Node, Op},
    surface::{
        CheckedDefinition,
        expressions::{Node as Expr, Op as Term},
    },
};
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(crate) struct Body<'a> {
    pub(crate) graph: &'a Graph,
    pub(crate) root: Node,
}
pub(crate) struct Function {
    graph: Graph,
    root: Node,
}
impl Function {
    pub(crate) fn body(&self) -> Body<'_> {
        Body {
            graph: &self.graph,
            root: self.root,
        }
    }
}
pub(crate) type Library = HashMap<CheckedDefinition, Shared<Function>>;
pub(crate) fn lower(d: &CheckedDefinition) -> Shared<Function> {
    let source = d.body();
    let g = source.graph;
    let mut target = Scope::new(g.params().to_vec(), g.inputs());
    let mut nodes = Vec::with_capacity(g.nodes().len());
    let mut binders = Vec::new();
    for n in g.nodes() {
        let get = |v: Expr| nodes[v.index()];
        let node = match *g.op(n) {
            Term::Unary(op, a) => target.unary(op, get(a)),
            Term::Binary(op, a, b) => target.binary(op, get(a), get(b)),
            Term::Ternary(op, a, b, c) => target.ternary(op, get(a), get(b), get(c)),
            Term::Quaternary(op, a, b, c, d) => {
                target.quaternary(op, get(a), get(b), get(c), get(d))
            }
            Term::Select(c, a, b) => target.select(get(c), get(a), get(b)),
            Term::Call { body, .. } => get(body),
            Term::Constant(ref c) => target.add(Op::Constant(c.clone())),
            Term::Param(i) => target.add(Op::Param(i)),
            Term::ParamIntegral(i) => target.add(Op::ParamIntegral(i)),
            Term::Context(c) => target.add(Op::Context(c)),
            Term::LoopIndex(id) => {
                let r = g.loop_(id);
                let (binder, index) = target
                    .begin_loop(get(r.start), get(r.end), false)
                    .unwrap_or_else(|_| unreachable!("one binder per checked index"));
                binders.push(binder);
                index
            }
            Term::Reduce(id) => {
                let r = g.loop_(id);
                target.finish_loop(
                    binders[id.index()],
                    r.reducer,
                    get(r.body),
                    r.filter.map(get),
                    r.default.map(get),
                )
            }
            Term::Switch { index, ref arms } => {
                target.switch(get(index), arms.iter().copied().map(get).collect())
            }
            Term::Items(ref items) => {
                target.add(Op::Items(items.iter().copied().map(get).collect()))
            }
            Term::Read { input, pixel } => target.add(Op::Read {
                input,
                pixel: pixel.map(get),
            }),
            Term::Scan {
                input,
                direction,
                decay,
                contribution,
            } => target.add(Op::Scan {
                input,
                direction,
                decay: get(decay),
                contribution: get(contribution),
            }),
            Term::Neighbor => target.add(Op::Neighbor),
        };
        nodes.push(node);
    }
    Shared::new(Function {
        graph: target.close(),
        root: nodes[source.root.index()],
    })
}
