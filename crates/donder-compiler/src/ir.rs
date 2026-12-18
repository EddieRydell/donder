//! One language for scoped equations, execution alternatives and show roots.
//! Scope zero denotes a local open body. Qualify all graph-local identities
//! (including constants, input slots and loop indices) when linking scopes.
use donder_language::ir::{Graph, Head, Node};
use egg::{Id, Language};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Expr {
    pub(crate) scope: usize,
    pub(crate) head: Head,
    pub(crate) children: Box<[Id]>,
}

impl Language for Expr {
    type Discriminant = Head;
    fn discriminant(&self) -> Head {
        self.head
    }
    fn matches(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.head == other.head
            && self.children.len() == other.children.len()
    }
    fn children(&self) -> &[Id] {
        &self.children
    }
    fn children_mut(&mut self) -> &mut [Id] {
        &mut self.children
    }
}

impl Expr {
    pub(crate) fn new(head: Head, children: impl Into<Box<[Id]>>) -> Self {
        Self {
            scope: 0,
            head,
            children: children.into(),
        }
    }
    pub(crate) fn body(
        graph: &Graph,
        n: Node,
        scope: usize,
        child: impl FnMut(Node) -> Id,
    ) -> Self {
        Self {
            scope,
            head: graph.head(n),
            children: graph.op(n).children(graph).into_iter().map(child).collect(),
        }
    }
}

use crate::{Instance, LiveWords, ProgramConstants, lower::Choice};
use donder_language::script::{Body, Invocation};
use donder_runtime::TargetHandle;
use donder_runtime_types::{Color, SampleDuration, SampleTime, Shared, Value};
use std::collections::HashMap;

pub(crate) struct Binding<'p> {
    pub(crate) invocation: &'p Invocation,
    pub(crate) constants: ProgramConstants,
    pub(crate) live: Vec<LiveWords>,
}

impl PartialEq for Binding<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.constants.same(&other.constants)
            && self.live == other.live
            && self.invocation.same(other.invocation)
    }
}
impl Eq for Binding<'_> {}
impl std::hash::Hash for Binding<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.invocation.hash_same(state);
        self.constants.hash_same(state);
        self.live.hash(state);
    }
}

pub(crate) struct Application<'a> {
    body: Body<'a>,
    pub(crate) binding: &'a Binding<'a>,
}
impl Application<'_> {
    pub(crate) fn instance(&self) -> Instance {
        let b = self.binding;
        Instance::apply(self.body, b.invocation, b.constants, &b.live)
    }
}

/// Target and event references are relocations: they belong to the
/// current builder, never to a shared definition or an e-class.
pub(crate) struct Site<'id> {
    pub(crate) id: Option<u32>,
    pub(crate) start: SampleTime,
    pub(crate) duration: SampleDuration,
    pub(crate) target: TargetHandle<'id>,
    pub(crate) snapshots: Vec<(u16, u32)>,
    pub(crate) voice: bool,
}

pub(crate) struct Arguments {
    pub(crate) values: Shared<Vec<Value>>,
    pub(crate) black: Option<Color>,
}

/// The scoped arena checks value types. Check the remaining signatures
/// here, including the boundary between open and residual applications.
#[derive(Default)]
pub(crate) struct Sorts;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sort {
    Value(usize),
    Definition,
    Environment,
    Function,
    Arguments,
    Signal,
    Clip,
    Show,
}
impl egg::Analysis<Expr> for Sorts {
    type Data = Sort;
    fn make(eg: &mut egg::EGraph<Expr, Self>, e: &Expr, _: Id) -> Sort {
        use Sort::*;
        let child = |i: usize| eg[e.children[i]].data;
        let all = |from: usize, sort| e.children[from..].iter().all(|&n| eg[n].data == sort);
        match e.head {
            Head::Function(scope) => {
                assert!(e.children.len() == 1 && child(0) == Value(scope));
                Definition
            }
            Head::Bindings(_) => Environment,
            Head::Values(_) => Arguments,
            Head::Execute(_) => {
                assert!(e.children.len() == 1 && child(0) == Definition);
                Function
            }
            Head::Apply => {
                assert!(
                    matches!(
                        (child(0), child(1)),
                        (Definition, Environment) | (Function, Arguments)
                    ) && all(2, Signal)
                );
                Signal
            }
            Head::Clip(_) => {
                assert!(e.children.len() == 1 && child(0) == Signal);
                Clip
            }
            Head::Layer(_) => {
                assert!(all(0, Clip));
                Signal
            }
            Head::Black | Head::Mix => {
                assert!(all(0, Signal));
                Signal
            }
            Head::Show => {
                assert!(
                    child(0) == Signal
                        && e.children[1..]
                            .iter()
                            .all(|&n| matches!(eg[n].data, Signal | Clip))
                );
                Show
            }
            _ => {
                assert!(e.scope != 0 && all(0, Value(e.scope)));
                Value(e.scope)
            }
        }
    }
    fn merge(&mut self, to: &mut Sort, from: Sort) -> egg::DidMerge {
        assert_eq!(*to, from);
        egg::DidMerge(false, false)
    }
}

/// Closed terms of one show. Topological source IDs remain valid witnesses
/// across unions. Each invocation owns its environment, never its code.
#[derive(Default)]
pub(crate) struct Module<'p, 'id> {
    pub(crate) graph: egg::EGraph<Expr, Sorts>,
    bindings: indexmap::IndexSet<(Option<TargetHandle<'id>>, Binding<'p>)>,
    pub(crate) sites: Vec<Site<'id>>,
    pub(crate) arguments: Vec<Arguments>,
    pub(crate) functions: HashMap<Id, Shared<Choice>>,
    scopes: HashMap<(*const Graph, Node), Id>,
    definitions: HashMap<Id, Body<'p>>,
    pub(crate) enabled: Vec<bool>,
    pub(crate) selected: HashMap<Id, Id>,
    equations: Vec<(Id, Id)>,
}

impl<'p, 'id> Module<'p, 'id> {
    pub(crate) fn add(&mut self, head: Head, children: impl Into<Box<[Id]>>) -> Id {
        self.graph.add(Expr::new(head, children))
    }
    pub(crate) fn node(&self, id: Id) -> &Expr {
        self.graph.id_to_node(id)
    }
    pub(crate) fn equate(&mut self, a: Id, b: Id) {
        self.equations.push((a, b));
    }
    pub(crate) fn rebuild(&mut self) {
        for (a, b) in self.equations.drain(..) {
            self.graph.union(a, b);
        }
        self.graph.rebuild();
    }
    pub(crate) fn chosen(&self, id: Id) -> Id {
        self.selected
            .get(&self.graph.find(id))
            .copied()
            .unwrap_or(id)
    }

    // All keys refer to immutable graphs retained by the project or
    // functions table for this build. Never persist addresses across edits.
    fn function(&mut self, g: &Graph, root: Node) -> Id {
        let key = (std::ptr::from_ref(g), root);
        if let Some(&id) = self.scopes.get(&key) {
            return id;
        }
        let scope = self.scopes.len() + 1;
        let mut ids = Vec::with_capacity(g.nodes().len());
        for n in g.nodes().take(root.index() + 1) {
            let e = Expr::body(g, n, scope, |child| ids[child.index()]);
            ids.push(self.graph.add(e));
        }
        let id = self.add(Head::Function(scope), [ids[root.index()]]);
        self.scopes.insert(key, id);
        id
    }
    pub(crate) fn apply(
        &mut self,
        binding: Binding<'p>,
        target: Option<TargetHandle<'id>>,
        inputs: Vec<Id>,
    ) -> Id {
        let body = binding.invocation.body();
        let f = self.function(body.graph, body.root);
        self.definitions.entry(f).or_insert(body);
        // Keep independently priced targets separate. The same invocation
        // on the same target shares one class across all of its events.
        let (index, _) = self.bindings.insert_full((target, binding));
        let args = self.add(Head::Bindings(index), []);
        self.add(
            Head::Apply,
            [f, args].into_iter().chain(inputs).collect::<Vec<_>>(),
        )
    }
    pub(crate) fn application(&self, id: Id) -> Application<'_> {
        let app = self.node(id);
        let Head::Bindings(i) = self.node(app.children[1]).head else {
            unreachable!("open application")
        };
        Application {
            body: self.definitions[&app.children[0]],
            binding: &self.bindings[i].1,
        }
    }
    pub(crate) fn clip(&mut self, binding: Binding<'p>, site: Site<'id>) -> Id {
        let app = self.apply(binding, Some(site.target), vec![]);
        let id = self.add(Head::Clip(self.sites.len()), [app]);
        self.sites.push(site);
        id
    }
    pub(crate) fn execute(&mut self, choice: Shared<Choice>) -> Id {
        let f = self.function(&choice.graph, choice.root);
        let id = self.add(Head::Execute(choice.execution), [f]);
        self.functions.entry(id).or_insert(choice);
        id
    }
    pub(crate) fn arguments(&mut self, values: Shared<Vec<Value>>, black: Option<Color>) -> Id {
        let id = self.add(Head::Values(self.arguments.len()), []);
        self.arguments.push(Arguments { values, black });
        id
    }
}

impl Module<'_, '_> {
    /// Print source and residual witnesses using original child IDs. Follow
    /// the selected representatives from the root to identify live code.
    pub(crate) fn listing(&self, root: Id, out: &mut String) {
        use std::fmt::Write;
        let mut stack = vec![root];
        let mut live = std::collections::HashSet::new();
        while let Some(next) = stack.pop() {
            let id = self.chosen(next);
            if live.insert(id) {
                stack.extend_from_slice(&self.node(id).children)
            }
        }
        let _ = writeln!(
            out,
            "show {root}   * reachable   id = class -> representative   scope   operation   operands"
        );
        for (i, e) in self.graph.nodes().iter().enumerate() {
            let id = Id::from(i);
            let mark = if live.contains(&id) { '*' } else { ' ' };
            let _ = writeln!(
                out,
                "{mark} {id} = {} -> {}   {}   {:?}   {:?}",
                self.graph.find(id),
                self.chosen(id),
                e.scope,
                e.head,
                e.children
            );
        }
        for (i, e) in self.graph.nodes().iter().enumerate() {
            let id = Id::from(i);
            if matches!(e.head, Head::Execute(_)) && live.contains(&id) {
                let choice = &self.functions[&id];
                let _ = writeln!(
                    out,
                    "program {id}  {:?}  {} bytes  {:?}  {:?}",
                    choice.price(),
                    choice.bytes(),
                    choice.layout.storage(),
                    choice.work
                );
                out.push_str(&donder_runtime_types::bytecode::listing(
                    &choice.program().bytecode,
                ));
            }
        }
    }
}
