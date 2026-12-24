//! Closed applications, execution alternatives and show roots share one
//! egglog database. A function references a typed body in its own scope.
use crate::{
    equations,
    semantics::{Graph, Literal},
};
mod expr;
use donder_language::ir::Node;
pub(crate) use expr::{Expr, Head};

use crate::ProgramConstants;
use crate::vm::Choice;
use donder_language::surface::{CheckedDefinition, DeclarationKind, Invocation};
use donder_language::{
    Shared, time::SampleDuration, time::SampleTime, values::Color, values::Value,
};
use egglog::Value as Class;
use egglog::prelude::*;
use egglog::util::{IndexMap, IndexSet};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// Logical observations of one live control. IDs are local to a show.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct LiveInput {
    pub(crate) value: u32,
    pub(crate) base: u32,
    pub(crate) since: u32,
    pub(crate) snapshot: Option<u32>,
}

/// A surface call. Eliminated when the application enters the module.
pub(crate) struct Binding<'p> {
    pub(crate) invocation: &'p Invocation,
    pub(crate) constants: ProgramConstants,
    pub(crate) live: Vec<LiveInput>,
}

/// Target and event references are relocations: they belong to the
/// current builder, never to a shared definition or an e-class.
pub(crate) struct Site {
    pub(crate) id: Option<u32>,
    pub(crate) start: SampleTime,
    pub(crate) duration: SampleDuration,
    pub(crate) target: u32,
    pub(crate) snapshots: Vec<usize>,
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
    Placement(DeclarationKind),
    Timing,
    Capture,
    Environment(DeclarationKind, u32),
    Function(u32, u32),
    Arguments(DeclarationKind, u32),
    Signal,
    Call,
    Calls(usize),
    Clip,
    Show,
}
impl Sort {
    /// Only signals and tuples of calls have equations. Every clip has
    /// a unique occurrence in its head, even when it shares its call.
    /// The single show root has no sibling. Both retain their own IDs.
    fn can_merge(self) -> bool {
        match self {
            Self::Signal | Self::Calls(_) => true,
            Self::Call
            | Self::Clip
            | Self::Show
            | Self::Definition(..)
            | Self::Argument
            | Self::Placement(_)
            | Self::Timing
            | Self::Capture
            | Self::Environment(..)
            | Self::Function(..)
            | Self::Arguments(..) => false,
        }
    }

    fn of(sorts: &[Sort], e: &Expr) -> Sort {
        use Sort::*;
        let child = |i: usize| sorts[usize::from(e.children[i])];
        let all = |from: usize, sort| {
            e.children[from..]
                .iter()
                .all(|&n| sorts[usize::from(n)] == sort)
        };
        match e.head {
            Head::Function(_, args, ports) => Definition(args, ports),
            Head::Literal(_) => Argument,
            Head::Domain(.., kind) => Placement(kind),
            Head::At(..) => Timing,
            Head::Snapshot(..) => Capture,
            Head::BoundArguments(_, arity) => {
                let Placement(kind) = child(0) else {
                    unreachable!("call domain")
                };
                assert_eq!(e.children.len(), 1);
                Environment(kind, arity)
            }
            Head::Slots(black) => {
                let Placement(kind) = child(0) else {
                    unreachable!("slot domain")
                };
                assert!(all(1, Argument));
                Arguments(kind, e.children.len() as u32 - 1 - u32::from(black))
            }
            Head::Candidate(_) => {
                let Definition(args, ports) = child(0) else {
                    unreachable!("execute a definition")
                };
                Function(args, ports)
            }
            Head::Calls => {
                assert!(!e.children.is_empty() && all(0, Call));
                Calls(e.children.len())
            }
            Head::Apply => {
                let (arity, ports, kind, actual) = match (child(0), child(1)) {
                    (Definition(n, k), Environment(kind, m) | Arguments(kind, m))
                    | (Function(n, k), Arguments(kind, m)) => (n, k, kind, m),
                    _ => unreachable!("application signature"),
                };
                assert_eq!(arity, actual);
                assert!(ports as usize + 2 == e.children.len() && all(2, Signal));
                match kind {
                    DeclarationKind::Effect => {
                        assert_eq!(ports, 0);
                        Call
                    }
                    DeclarationKind::Operator => Signal,
                }
            }
            Head::Clip(..) => {
                assert!(child(0) == Call && child(1) == Timing && all(2, Capture));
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
                            .all(|&n| matches!(sorts[usize::from(n)], Signal | Clip))
                );
                Show
            }
        }
    }
}

/// A stable ID for a concrete show witness. Egglog may group many
/// witnesses in one equivalence class.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub(crate) struct Id(usize);

impl From<usize> for Id {
    fn from(index: usize) -> Self {
        Self(index)
    }
}
impl From<Id> for usize {
    fn from(id: Id) -> Self {
        id.0
    }
}
impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Facts supplied by directed rules and the specialization schedule.
/// Closure keys name the original application, even across unions.
#[derive(Clone, Copy)]
pub(crate) enum Equation {
    Signal(Id, Id),
    Fusion(Id, Id),
    Implementation(Id, Id),
    Closed(Id, Id),
    Position(Id, Id, usize),
}

/// Ground show terms have stable identities. The base sort interns the
/// complete ordered expression, including repeated occurrences, before
/// congruence is enabled on signals. This keeps a closure's original key
/// usable after its result has merged with a different implementation.
#[derive(Clone, Debug)]
struct Ground {
    id: Id,
    expr: Arc<Expr>,
}
impl PartialEq for Ground {
    fn eq(&self, other: &Self) -> bool {
        self.expr == other.expr
    }
}
impl Eq for Ground {}
impl std::hash::Hash for Ground {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.expr.hash(state);
    }
}
impl egglog::BaseValue for Ground {}

pub(crate) struct Arena {
    pub(crate) engine: RefCell<EGraph>,
    // Borrowable handles to the base values in insertion order.
    nodes: Vec<Arc<Expr>>,
    terms: Vec<Class>,
    sorts: Vec<Sort>,
    classes: Vec<Id>,
    members: HashMap<Id, Vec<Id>>,
    projections: HashMap<Id, (Id, usize)>,
    pub(crate) bindings: Sorts,
}

impl Default for Arena {
    fn default() -> Self {
        let mut engine = equations::show_engine();
        // Egglog shares base tables when cloning a compiled rule program.
        // Allocate this sort in the new show, so IDs are local and the
        // entire constant pool is released with its database.
        equations::Native::<Ground>::new("ShowTerm").register(&mut engine);
        equations::schema(&mut engine, "(constructor ShowAtom (ShowTerm) Expr)");
        Self {
            engine: RefCell::new(engine),
            nodes: Vec::new(),
            terms: Vec::new(),
            sorts: Vec::new(),
            classes: Vec::new(),
            members: HashMap::new(),
            projections: HashMap::new(),
            bindings: Sorts::default(),
        }
    }
}

impl Arena {
    fn add(&mut self, expr: Expr) -> Id {
        let db = self.engine.get_mut();
        let next = Id(self.nodes.len());
        let value = db.base_to_value(Ground {
            id: next,
            expr: Arc::new(expr),
        });
        let term = db.value_to_base::<Ground>(value);
        if term.id == next {
            self.sorts.push(Sort::of(&self.sorts, &term.expr));
            self.classes.push(next);
            self.nodes.push(term.expr);
            self.terms.push(value);
        }
        term.id
    }

    pub(crate) fn nodes(&self) -> &[Arc<Expr>] {
        &self.nodes
    }
    fn id_to_node(&self, id: Id) -> &Expr {
        &self.nodes[id.0]
    }
    pub(crate) fn class(&self, id: Id) -> Class {
        debug_assert!(self.sorts[id.0].can_merge());
        self.terms[id.0]
    }
    pub(crate) fn find(&self, id: Id) -> Id {
        self.classes[id.0]
    }
    pub(crate) fn members(&self, id: Id) -> &[Id] {
        let class = &self.classes[id.0];
        self.members
            .get(class)
            .map_or(std::slice::from_ref(class), Vec::as_slice)
    }
    /// A closed show's constraints only merge classes. Egglog runs them
    /// to a fixed point, then the earliest witness names each class.
    pub(crate) fn rebuild(&mut self, facts: &[Equation]) {
        let engine = self.engine.get_mut();
        equations::checked(engine.update(|mut state| {
            // A non-mergeable operand has a stable identity. A reference
            // to a signal must instead participate in congruence.
            for (i, expr) in self.nodes.iter().enumerate() {
                if !self.sorts[i].can_merge() {
                    continue;
                }
                let children = |operands: &[Id]| egglog::sort::VecContainer {
                    do_rebuild: true,
                    data: operands.iter().map(|n| self.terms[n.0]).collect(),
                };
                let class = match expr.head {
                    Head::Mix => {
                        let list = state.container_to_value(children(&expr.children));
                        let n = state.add("SignalMix", (list,))?;
                        state.add("MixSite", (n, i as i64, list))?;
                        n
                    }
                    Head::Apply => {
                        let list = state.container_to_value(children(expr.signals()));
                        let function = expr.children[0];
                        let n = state.add(
                            "Apply",
                            (function.0 as i64, expr.children[1].0 as i64, list),
                        )?;
                        // Source applications and physical witnesses share
                        // congruence. Only the latter can supply a price.
                        if let Some(choice) = self.bindings.functions.get(&function) {
                            state.add("OperatorSite", (n, i as i64, list))?;
                            if choice.infer().is_ok() {
                                let label = state.add("Label", (i as i64,))?;
                                let inputs = expr.signals().iter().map(|id| self.terms[id.0]);
                                equations::price(
                                    &mut state,
                                    None,
                                    label,
                                    inputs,
                                    choice.simple_score() + 1,
                                )?;
                            }
                        }
                        n
                    }
                    _ => {
                        let n = state.add("ShowAtom", (self.terms[i],))?;
                        match expr.head {
                            Head::Black => {
                                state.add("BlackSignal", (n, i as i64))?;
                            }
                            Head::Layer(_, enabled) => {
                                state.add(
                                    "LayerSite",
                                    (n, i as i64, enabled, expr.children.is_empty()),
                                )?;
                            }
                            _ => {}
                        }
                        self.terms[i] = n;
                        continue;
                    }
                };
                state.set("witness", (i as i64,), class)?;
                self.terms[i] = class;
            }
            for &fact in facts {
                let (relation, a, b) = match fact {
                    Equation::Position(call, tuple, index) => {
                        state.add(
                            "Position",
                            (call.0 as i64, self.terms[tuple.0], index as i64),
                        )?;
                        continue;
                    }
                    Equation::Closed(source, call) => {
                        assert_eq!(self.sorts[source.0], Sort::Call);
                        assert_eq!(self.sorts[call.0], Sort::Call);
                        state.add("Closed", (source.0 as i64, call.0 as i64))?;
                        continue;
                    }
                    Equation::Signal(a, b) => ("SignalNormal", a, b),
                    Equation::Fusion(a, b) => ("Fused", a, b),
                    Equation::Implementation(a, b) => ("Implementation", a, b),
                };
                assert_eq!(self.sorts[a.0], self.sorts[b.0]);
                assert!(self.sorts[a.0].can_merge());
                state.add(relation, (self.terms[a.0], self.terms[b.0]))?;
            }
            Ok(())
        }));
        while equations::checked(engine.step_rules("show")).updated {}
        // A ShowAtom already has its source ID in the constructor key.
        // Only compound terms need a separate witness table.
        equations::checked(engine.constructor_enodes("ShowAtom", |row| {
            let i = engine.value_to_base::<Ground>(row.children[0]).id.0;
            self.terms[i] = row.eclass;
        }));
        equations::checked(engine.function_entries("witness", |row| {
            let i = engine.value_to_base::<i64>(row.inputs[0]) as usize;
            self.terms[i] = row.output;
        }));
        let mut first = IndexMap::default();
        for (i, &value) in self.terms.iter().enumerate() {
            if !self.sorts[i].can_merge() {
                continue;
            }
            let class = *first.entry(value).or_insert(Id(i));
            if class != Id(i) {
                assert_eq!(self.sorts[i], self.sorts[class.0]);
                self.classes[i] = class;
                let members = self.members.entry(class).or_default();
                if members.is_empty() {
                    members.push(class);
                }
                members.push(Id(i));
            }
        }
        equations::checked(engine.constructor_enodes("Projected", |row| {
            let [source, tuple, index] = *row.children else {
                unreachable!("projection columns")
            };
            let source = Id(engine.value_to_base::<i64>(source) as usize);
            let projection = (first[&tuple], engine.value_to_base::<i64>(index) as usize);
            assert!(self.projections.insert(source, projection).is_none());
        }));
    }
}

/// Closed terms of one show. Topological source IDs remain valid witnesses
/// across unions. Each invocation owns its environment, never its code.
#[derive(Default)]
pub(crate) struct Module {
    pub(crate) library: crate::lower::Library,
    pub(crate) graph: Arena,
    literals: IndexMap<Literal, Id>,
    pub(crate) calls: IndexSet<Shared<crate::compose::application::Call>>,
    pub(crate) seeds: Vec<(Id, crate::cache::Key)>,
    pub(crate) definitions: HashMap<Id, CheckedDefinition>,
    pub(crate) equations: Vec<Equation>,
}

impl Module {
    pub(crate) fn add(&mut self, head: Head, children: impl Into<Box<[Id]>>) -> Id {
        self.graph.add(Expr::new(head, children))
    }
    pub(crate) fn node(&self, id: Id) -> &Expr {
        self.graph.id_to_node(id)
    }
    pub(crate) fn projection(&self, id: Id) -> Option<(Id, usize)> {
        self.graph.projections.get(&id).copied()
    }
    pub(crate) fn function(&mut self, g: &Graph, root: Node) -> Id {
        scope(&mut self.graph, g, root)
    }
    pub(crate) fn literal(&mut self, v: Value) -> Id {
        let index = self.literals.len();
        *self
            .literals
            .entry(Literal(v))
            .or_insert_with(|| self.graph.add(Expr::new(Head::Literal(index), [])))
    }
    pub(crate) fn value(&self, id: Id) -> &Value {
        let Head::Literal(i) = self.node(id).head else {
            unreachable!("expected literal")
        };
        let Some((Literal(value), _)) = self.literals.get_index(i) else {
            unreachable!("unknown literal")
        };
        value
    }
    pub(crate) fn domain(&self, app: Id) -> Id {
        self.node(self.node(app).children[1]).children[0]
    }
    pub(crate) fn target(&self, app: Id) -> u32 {
        let Head::Domain(Some(i), ..) = self.node(self.domain(app)).head else {
            unreachable!("clip target")
        };
        i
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
    /// Close a lexical function on its domain, arguments and signal ports.
    /// The key remains independent of every executable chosen for it.
    pub(crate) fn closure(
        &mut self,
        template: &crate::cache::Template,
        domain: Id,
        values: &[Value],
        black: Option<Color>,
        signals: &[Id],
    ) -> Id {
        let graph = &template.graph;
        let function = self.function(graph, template.root);
        assert_eq!(graph.params().len(), values.len());
        let args = std::iter::once(domain)
            .chain(
                black
                    .map(Value::Color)
                    .into_iter()
                    .chain(values.iter().cloned())
                    .map(|v| self.literal(v)),
            )
            .collect::<Vec<_>>();
        let slots = self.add(Head::Slots(black.is_some()), args);
        let operands = [function, slots]
            .into_iter()
            .chain(signals.iter().copied())
            .collect::<Vec<_>>();
        self.add(Head::Apply, operands)
    }
}

/// A derivation selects one node per demanded class. The graph stays
/// immutable while costs, listings and emission follow those choices.
pub(crate) struct View<'a> {
    pub(crate) module: &'a Module,
    pub(crate) selected: &'a HashMap<Id, Id>,
}
impl std::ops::Deref for View<'_> {
    type Target = Module;
    fn deref(&self) -> &Self::Target {
        self.module
    }
}

impl Module {
    /// Project a closed application in parameter order for either judgment.
    pub(crate) fn slots(
        &self,
        id: Id,
    ) -> (
        Option<Color>,
        impl Iterator<Item = (&donder_language::ir::Param, &Value)>,
    ) {
        let app = self.node(id);
        let Head::Slots(has_black) = self.node(app.children[1]).head else {
            unreachable!("unbound function")
        };
        let slots = &self.node(app.children[1]).children[1..];
        let black = has_black.then(|| match self.value(slots[0]) {
            donder_language::values::Value::Color(c) => *c,
            _ => unreachable!("black response"),
        });
        let args = &slots[usize::from(has_black)..];
        let params = self.graph.bindings.functions[&app.children[0]]
            .graph
            .params();
        assert_eq!(params.len(), args.len());
        (
            black,
            params.iter().zip(args).map(|(p, &x)| (p, self.value(x))),
        )
    }
}

impl View<'_> {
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
pub(crate) fn scope(eg: &mut Arena, g: &Graph, root: Node) -> Id {
    let key = (std::ptr::from_ref(g), root);
    if let Some(&id) = eg.bindings.scopes.get(&key) {
        return id;
    }
    let scope = eg.bindings.scopes.len() + 1;
    let id = eg.add(Expr::new(
        Head::Function(scope, g.params().len() as u32, g.inputs()),
        [],
    ));
    eg.bindings.scopes.insert(key, id);
    id
}

/// Equal scoped implementations share one program identity, even when
/// different substitutions reached it. Confirm structure on every digest hit.
pub(crate) fn execute(eg: &mut Arena, choice: Shared<Choice>) -> Id {
    let hash = choice.graph.fingerprint(choice.root);
    if let Some(ids) = eg.bindings.canonical.get(&hash)
        && let Some(&id) = ids
            .iter()
            .find(|id| eg.bindings.functions[id].same(&choice))
    {
        return id;
    }
    let f = scope(eg, &choice.graph, choice.root);
    let id = eg.add(Expr::new(Head::Candidate(eg.bindings.functions.len()), [f]));
    eg.bindings.canonical.entry(hash).or_default().push(id);
    eg.bindings.functions.insert(id, choice);
    id
}
