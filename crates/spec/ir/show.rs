//! One language for scoped equations, execution alternatives and show roots.
//! Scoped roots reference their canonical arena. Each body gets its own
//! egg run, so its binders and local constants cannot escape into another.
pub(crate) use donder_language::ir::Expr;
use donder_language::ir::{Graph, Head, Node};
use egg::Id;

use crate::{LiveWords, LowerError, ProgramConstants};
#[path = "schedule.rs"]
pub(crate) mod facts;
pub(crate) mod fold;
mod function;
pub(crate) mod pointwise;
mod seed;
use donder_language::script::{CheckedDefinition, Invocation};
use donder_runtime::TargetHandle;
use donder_runtime_types::{Color, SampleDuration, SampleTime, Shared, Value};
pub(crate) use function::Choice;
use indexmap::IndexSet;
use std::collections::HashMap;

/// A surface call. Eliminated when the application enters the module.
pub(crate) struct Binding<'p> {
    pub(crate) invocation: &'p Invocation,
    pub(crate) constants: ProgramConstants,
    pub(crate) live: Vec<LiveWords>,
}

#[derive(Clone)]
struct Literal(Value);
impl PartialEq for Literal {
    fn eq(&self, other: &Self) -> bool {
        self.0.same(&other.0)
    }
}
impl Eq for Literal {}
impl std::hash::Hash for Literal {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.0.hash_same(h);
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

/// The scoped arena checks value types. Check the remaining signatures
/// here, including the boundary between open and residual applications.
#[derive(Default)]
pub(crate) struct Sorts {
    pub(crate) functions: HashMap<Id, Shared<Choice>>,
    scopes: HashMap<(*const Graph, Node), Id>,
    canonical: HashMap<u64, Vec<Id>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sort {
    Definition(u32, u32),
    Argument,
    Source,
    Placement,
    Timing,
    Capture,
    Environment(u32),
    Function(u32, u32),
    Arguments(u32),
    Signal,
    Signals(usize),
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
            Head::Function(_, args, ports) => Definition(args, ports),
            Head::Port(_) => Signal,
            Head::Literal(_) => Argument,
            Head::Domain(..) => Placement,
            Head::At(..) => Timing,
            Head::Snapshot(..) => Capture,
            Head::OwnCurve | Head::Window(..) => {
                assert!(e.children.len() == 1 && child(0) == Argument);
                Source
            }
            Head::Live(..) | Head::LiveMarks(_) => Source,
            Head::Dynamic => {
                assert!(e.children.len() == 1 && child(0) == Argument);
                Argument
            }
            Head::DriveFloat
            | Head::DriveInt
            | Head::DriveBool
            | Head::DriveEnum
            | Head::DriveCurve
            | Head::DriveMarks => {
                assert!(child(0) == Argument && child(1) == Source && all(2, Argument));
                Argument
            }
            Head::Arguments | Head::Slots(_) => {
                assert!(child(0) == Placement && all(1, Argument));
                let n = e.children.len() as u32 - 1;
                if let Head::Slots(black) = e.head {
                    Arguments(n - u32::from(black))
                } else {
                    Environment(n)
                }
            }
            Head::Execute(_) => {
                let Definition(args, ports) = child(0) else {
                    unreachable!("execute a definition")
                };
                Function(args, ports)
            }
            Head::Calls => {
                assert!(!e.children.is_empty() && all(0, Signal));
                Signals(e.children.len())
            }
            Head::CallAt(i) => {
                assert!(e.children.len() == 1 && matches!(child(0),Signals(n) if i<n));
                Signal
            }
            Head::Apply => {
                let (arity, ports, actual) = match (child(0), child(1)) {
                    (Definition(n, k), Environment(m)) | (Function(n, k), Arguments(m)) => {
                        (n, k, m)
                    }
                    _ => unreachable!("application signature"),
                };
                assert_eq!(arity, actual);
                assert!(ports as usize + 2 == e.children.len() && all(2, Signal));
                Signal
            }
            Head::Clip(..) => {
                assert!(child(0) == Signal && child(1) == Timing && all(2, Capture));
                Clip
            }
            Head::Layer(..) => {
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
            _ => unreachable!("scalar term escaped its lexical scope"),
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
pub(crate) struct Module<'id> {
    pub(crate) graph: egg::EGraph<Expr, Sorts>,
    pub(crate) targets: IndexSet<TargetHandle<'id>>,
    pub(crate) console: Option<Box<donder_runtime::ConsoleProgram>>,
    literals: IndexSet<Literal>,
    pub(crate) seeds: Vec<(Id, crate::ir_to_ir::Key)>,
    pub(crate) definitions: HashMap<Id, CheckedDefinition>,
    pub(crate) equations: Vec<(Id, Id)>,
}

impl<'id> Module<'id> {
    pub(crate) fn add(&mut self, head: Head, children: impl Into<Box<[Id]>>) -> Id {
        self.graph.add(Expr::new(head, children))
    }
    pub(crate) fn node(&self, id: Id) -> &Expr {
        self.graph.id_to_node(id)
    }
    pub(crate) fn projection(&self, id: Id) -> Option<(Id, usize)> {
        self.graph[id].nodes.iter().find_map(|e| match e.head {
            Head::CallAt(i) => Some((self.graph.find(e.children[0]), i)),
            _ => None,
        })
    }
    pub(crate) fn function(&mut self, g: &Graph, root: Node) -> Id {
        scope(&mut self.graph, g, root)
    }
    pub(crate) fn literal(&mut self, v: Value) -> Id {
        let (i, _) = self.literals.insert_full(Literal(v));
        self.add(Head::Literal(i), [])
    }
    pub(crate) fn value(&self, id: Id) -> &Value {
        let Head::Literal(i) = self.node(id).head else {
            unreachable!("expected literal")
        };
        &self.literals[i].0
    }
    pub(crate) fn domain(&self, app: Id) -> Id {
        self.node(self.node(app).children[1]).children[0]
    }
    pub(crate) fn target(&self, app: Id) -> TargetHandle<'id> {
        let Head::Domain(Some(i), ..) = self.node(self.domain(app)).head else {
            unreachable!("clip target")
        };
        self.targets[i as usize]
    }
    pub(crate) fn timing(&self, id: Id) -> (SampleTime, SampleDuration) {
        let Head::At(start, duration) = self.node(self.node(id).children[1]).head else {
            unreachable!("clip time")
        };
        (
            SampleTime::from_ticks(start),
            SampleDuration::from_ticks(duration),
        )
    }
    pub(crate) fn execute(&mut self, choice: Shared<Choice>) -> Id {
        execute(&mut self.graph, choice)
    }
    pub(crate) fn arguments(
        &mut self,
        f: Id,
        domain: Id,
        values: &[Value],
        black: Option<Color>,
    ) -> Id {
        // Normalize numeric coercions (including arrays) once. Specialization
        // only projects this tuple, so every layout can borrow its values.
        let params = self.graph.analysis.functions[&f].graph.params();
        assert_eq!(params.len(), values.len());
        let bound = donder_runtime_types::BoundParams::from_values(
            params.iter().zip(values).map(|(p, v)| (&p.ty, v.clone())),
        );
        let args = std::iter::once(domain)
            .chain(
                black
                    .map(Value::Color)
                    .into_iter()
                    .chain(bound.values().iter().cloned())
                    .map(|v| self.literal(v)),
            )
            .collect::<Vec<_>>();
        self.add(Head::Slots(black.is_some()), args)
    }
}

/// A derivation selects one node per demanded class. The graph stays
/// immutable while costs, listings and emission follow those choices.
pub(crate) struct View<'a, 'id> {
    pub(crate) module: &'a Module<'id>,
    pub(crate) selected: &'a HashMap<Id, Id>,
}
impl<'id> std::ops::Deref for View<'_, 'id> {
    type Target = Module<'id>;
    fn deref(&self) -> &Self::Target {
        self.module
    }
}

impl Module<'_> {
    /// Project a closed application in parameter order for either judgment.
    pub(crate) fn slots(
        &self,
        id: Id,
    ) -> (
        Option<Color>,
        impl Iterator<Item = (&donder_runtime_types::Type, &Value)>,
    ) {
        let app = self.node(id);
        let Head::Slots(has_black) = self.node(app.children[1]).head else {
            unreachable!("unbound function")
        };
        let slots = &self.node(app.children[1]).children[1..];
        let black = has_black.then(|| match self.value(slots[0]) {
            donder_runtime_types::Value::Color(c) => *c,
            _ => unreachable!("black response"),
        });
        let args = &slots[usize::from(has_black)..];
        let params = self.graph.analysis.functions[&app.children[0]]
            .graph
            .params();
        assert_eq!(params.len(), args.len());
        (
            black,
            params
                .iter()
                .zip(args)
                .map(|(p, &x)| (&p.ty, self.value(x))),
        )
    }
}

impl View<'_, '_> {
    pub(crate) fn chosen(&self, id: Id) -> Id {
        if let Some((calls, i)) = self.projection(id)
            && let Some(&tuple) = self.selected.get(&calls)
        {
            return self.node(tuple).children[i];
        }
        self.selected
            .get(&self.graph.find(id))
            .copied()
            .unwrap_or(id)
    }

    pub(crate) fn uses(&self, output: Id) -> Vec<(Id, usize)> {
        // Rewriting can redirect an old edge to a newer representative.
        // Traverse the chosen DAG by edges, independent of insertion order.
        let mut stack = vec![(output, false)];
        let mut uses = HashMap::new();
        let mut result = Vec::new();
        while let Some((id, exit)) = stack.pop() {
            if exit {
                result.push(id);
                continue;
            }
            let count = uses.entry(id).or_insert(0);
            *count += 1;
            if *count > 1 {
                continue;
            }
            stack.push((id, true));
            stack.extend(
                self.node(id)
                    .signals()
                    .iter()
                    .rev()
                    .map(|&input| (self.chosen(input), false)),
            );
        }
        result.into_iter().map(|id| (id, uses[&id])).collect()
    }
}

// The definition and function tables own all arena keys for this build.
pub(crate) fn scope(eg: &mut egg::EGraph<Expr, Sorts>, g: &Graph, root: Node) -> Id {
    let key = (std::ptr::from_ref(g), root);
    if let Some(&id) = eg.analysis.scopes.get(&key) {
        return id;
    }
    let scope = eg.analysis.scopes.len() + 1;
    let id = eg.add(Expr::new(
        Head::Function(scope, g.params().len() as u32, g.inputs()),
        [],
    ));
    eg.analysis.scopes.insert(key, id);
    id
}

/// Equal scoped implementations share one program identity, even when
/// different substitutions reached it. Confirm structure on every digest hit.
pub(crate) fn execute(eg: &mut egg::EGraph<Expr, Sorts>, choice: Shared<Choice>) -> Id {
    let key = (std::ptr::from_ref(&*choice.graph), choice.root);
    if let Some(f) = eg.analysis.scopes.get(&key)
        && let Some(id) = eg.lookup(Expr::new(Head::Execute(choice.execution()), [*f]))
    {
        return id;
    }
    let hash = choice.graph.fingerprint(choice.root);
    if let Some(ids) = eg.analysis.canonical.get(&hash)
        && let Some(&id) = ids
            .iter()
            .find(|id| eg.analysis.functions[id].same(&choice))
    {
        return id;
    }
    let f = scope(eg, &choice.graph, choice.root);
    let id = eg.add(Expr::new(Head::Execute(choice.execution()), [f]));
    eg.analysis.canonical.entry(hash).or_default().push(id);
    eg.analysis.functions.insert(id, choice);
    id
}

/// The show root and its immutable playback domain are one cost subject.
pub(crate) struct Show<'a, 'id> {
    pub(crate) module: &'a Module<'id>,
    pub(crate) root: Id,
    pub(crate) domain: donder_runtime::ShowDomain<'a, 'id>,
}
