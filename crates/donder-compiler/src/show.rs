//! One language for scoped equations, execution alternatives and show roots.
//! Scoped roots reference their canonical arena. Each body gets its own
//! egglog run, so its binders and local constants cannot escape into another.
use crate::{equations, semantics::Graph};
mod expr;
use donder_language::ir::Node;
pub(crate) use expr::{Expr, Head};

use crate::ProgramConstants;
use crate::vm::Choice;
use donder_language::surface::{CheckedDefinition, Invocation};
use donder_language::{
    Shared, time::SampleDuration, time::SampleTime, values::Color, values::Value,
};
use indexmap::IndexSet;
use std::collections::HashMap;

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
impl Sort {
    /// Only signals and tuples of signals have equations. Every clip has
    /// a unique occurrence in its head, even when its application merges.
    /// The single show root has no sibling. Both retain their own IDs.
    fn can_merge(self) -> bool {
        match self {
            Self::Signal | Self::Signals(_) => true,
            Self::Clip
            | Self::Show
            | Self::Definition(..)
            | Self::Argument
            | Self::Placement
            | Self::Timing
            | Self::Capture
            | Self::Environment(_)
            | Self::Function(..)
            | Self::Arguments(_) => false,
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
            Head::Domain(..) => Placement,
            Head::At(..) => Timing,
            Head::Snapshot(..) => Capture,
            Head::BoundArguments(_, arity) => {
                assert!(e.children.len() == 1 && child(0) == Placement);
                Environment(arity)
            }
            Head::Slots(black) => {
                assert!(child(0) == Placement && all(1, Argument));
                Arguments(e.children.len() as u32 - 1 - u32::from(black))
            }
            Head::Candidate(_) => {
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
                            .all(|&n| matches!(sorts[usize::from(n)], Signal | Clip))
                );
                Show
            }
            _ => unreachable!("scalar term escaped its lexical scope"),
        }
    }
}

/// Stable IDs for concrete show witnesses. Equality belongs to egglog,
/// not the source arena: one canonical class may contain many witnesses.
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
    Projection(Id, Id),
}

#[derive(Default)]
pub(crate) struct Arena {
    nodes: IndexSet<Expr>,
    sorts: Vec<Sort>,
    classes: Vec<Id>,
    members: Vec<Vec<Id>>,
    pub(crate) bindings: Sorts,
}

impl Arena {
    fn add(&mut self, expr: Expr) -> Id {
        let sort = Sort::of(&self.sorts, &expr);
        let (index, added) = self.nodes.insert_full(expr);
        let id = Id(index);
        if added {
            self.sorts.push(sort);
            self.classes.push(id);
            self.members.push(Vec::new());
        }
        id
    }

    pub(crate) fn nodes(&self) -> &IndexSet<Expr> {
        &self.nodes
    }
    fn id_to_node(&self, id: Id) -> &Expr {
        &self.nodes[id.0]
    }
    pub(crate) fn find(&self, id: Id) -> Id {
        self.classes[id.0]
    }
    pub(crate) fn members(&self, id: Id) -> &[Id] {
        let class = &self.classes[id.0];
        match &self.members[class.0][..] {
            [] => std::slice::from_ref(class),
            members => members,
        }
    }
    pub(crate) fn lookup(&self, expr: Expr) -> Option<Id> {
        self.nodes.get_index_of(&expr).map(|i| self.find(Id(i)))
    }

    /// A closed show's constraints only merge classes. Egglog runs them
    /// to a fixed point, then the earliest witness names each class.
    pub(crate) fn rebuild(&mut self, facts: &[Equation]) {
        use egglog::prelude::*;
        let mut engine = equations::show_engine();
        let mut ids = vec![None; self.nodes.len()];
        equations::checked(engine.update(|mut state| {
            let mut heads = IndexSet::new();
            for (i, expr) in self.nodes.iter().enumerate() {
                if !self.sorts[i].can_merge() {
                    continue;
                }
                // The arena interns exact expressions. Where no operand can
                // merge, the source ID is the complete congruence key. Keep
                // the full ordered children for every other expression.
                let value = if expr.children.iter().any(|c| ids[c.0].is_some()) {
                    let (head, _) = heads.insert_full(expr.head);
                    let children = expr
                        .children
                        .iter()
                        .map(|c| match ids[c.0] {
                            Some(id) => Ok(id),
                            None => state.add("ShowAtom", (c.0 as i64,)),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let value = equations::opaque(&mut state, head, children)?;
                    state.set("witness", (i as i64,), value)?;
                    value
                } else {
                    state.add("ShowAtom", (i as i64,))?
                };
                ids[i] = Some(value);
            }
            for &fact in facts {
                let (a, b) = match fact {
                    Equation::Signal(a, b)
                    | Equation::Fusion(a, b)
                    | Equation::Implementation(a, b)
                    | Equation::Closed(a, b)
                    | Equation::Projection(a, b) => (a, b),
                };
                assert_eq!(self.sorts[a.0], self.sorts[b.0]);
                let (Some(x), Some(y)) = (ids[a.0], ids[b.0]) else {
                    unreachable!("equation on an immutable sort")
                };
                match fact {
                    Equation::Signal(..) => {
                        state.add("SignalNormal", (x, y))?;
                    }
                    Equation::Fusion(..) => {
                        state.add("Fused", (x, y))?;
                    }
                    Equation::Implementation(..) => {
                        state.add("Implementation", (x, y))?;
                    }
                    Equation::Closed(..) => {
                        state.add("Closed", (x, b.0 as i64))?;
                    }
                    Equation::Projection(..) => {
                        state.set("projection", (a.0 as i64,), y)?;
                    }
                }
            }
            Ok(())
        }));
        while equations::checked(engine.step_rules("show")).updated {}
        // A ShowAtom already has its source ID in the constructor key.
        // Only compound terms need a separate witness table.
        equations::checked(engine.constructor_enodes("ShowAtom", |row| {
            let i = engine.value_to_base::<i64>(row.children[0]) as usize;
            if ids[i].is_some() {
                ids[i] = Some(row.eclass);
            }
        }));
        equations::witnesses(&engine, |i, value| ids[i] = Some(value));
        let mut first = HashMap::new();
        for (i, value) in ids.into_iter().enumerate() {
            let Some(value) = value else { continue };
            let class = *first.entry(value).or_insert(Id(i));
            if class != Id(i) {
                assert_eq!(self.sorts[i], self.sorts[class.0]);
                self.classes[i] = class;
                let members = &mut self.members[class.0];
                if members.is_empty() {
                    members.push(class);
                }
                members.push(Id(i));
            }
        }
    }
}

/// Closed terms of one show. Topological source IDs remain valid witnesses
/// across unions. Each invocation owns its environment, never its code.
#[derive(Default)]
pub(crate) struct Module {
    pub(crate) library: crate::lower::Library,
    pub(crate) graph: Arena,
    literals: IndexSet<Literal>,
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
        self.graph
            .members(id)
            .iter()
            .map(|&id| self.node(id))
            .find_map(|e| match e.head {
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
    pub(crate) fn arguments(
        &mut self,
        f: Id,
        domain: Id,
        values: &[Value],
        black: Option<Color>,
    ) -> Id {
        // Normalize numeric coercions (including arrays) once. Specialization
        // only projects this tuple, so every layout can borrow its values.
        let params = self.graph.bindings.functions[&f].graph.params();
        assert_eq!(params.len(), values.len());
        let types = params.iter().map(|p| p.ty.clone()).collect::<Vec<_>>();
        let Ok(bound) = donder_language::BoundParams::bind_values(&types, values.to_vec()) else {
            unreachable!("invalid residual parameters")
        };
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
