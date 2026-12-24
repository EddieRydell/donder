//! Closed applications, execution alternatives and show roots share one
//! egglog database. A function references a typed body in its own scope.
use crate::{
    equations::{self, checked},
    lower::Body,
};
mod expr;
mod literal;
use expr::Table;
pub(crate) use expr::{Expr, Head};
use literal::Literal;

use crate::ProgramConstants;
use crate::vm::Choice;
use donder_language::surface::{CheckedDefinition, Invocation};
use donder_language::{
    Shared, time::SampleDuration, time::SampleTime, values::Color, values::Value,
};
use egglog::Value as Class;
use egglog::prelude::*;
use egglog::sort::VecContainer;
use egglog::util::{IndexMap, IndexSet};
use std::cell::RefCell;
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

/// Names address external declarations and immutable VM schedules. Only
/// the native constructor tables contain signal and application edges.
#[derive(Default)]
pub(crate) struct Bindings {
    pub(crate) functions: HashMap<Id, Shared<Choice>>,
    canonical: HashMap<u64, Vec<Id>>,
}
#[derive(Clone, Hash, Eq, PartialEq)]
pub(crate) enum Scope {
    Source(CheckedDefinition),
    Closed(Body),
}
pub(crate) struct Arena {
    pub(crate) engine: RefCell<EGraph>,
    terms: IndexMap<Class, Table>,
    // Each exact term starts in its own class. Freeze after congruence.
    canonical: Vec<Class>,
    classes: Vec<Id>,
    members: HashMap<Id, Vec<Id>>,
    projections: HashMap<Id, (Id, usize)>,
    pub(crate) bindings: Bindings,
}

impl Default for Arena {
    fn default() -> Self {
        Self {
            engine: RefCell::new(equations::show_engine()),
            terms: Default::default(),
            canonical: Vec::new(),
            classes: Vec::new(),
            members: HashMap::new(),
            projections: HashMap::new(),
            bindings: Default::default(),
        }
    }
}

impl Arena {
    pub(crate) fn nodes(&self) -> impl ExactSizeIterator<Item = Expr> + '_ {
        (0..self.terms.len()).map(|i| self.node(Id(i)))
    }
    pub(crate) fn class(&self, id: Id) -> Class {
        self.canonical[id.0]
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
    /// Equal implementations share a VM identity. Confirm every digest hit.
    fn execute(&mut self, choice: Shared<Choice>) -> Id {
        let hash = choice.graph.fingerprint(choice.root);
        if let Some(ids) = self.bindings.canonical.get(&hash)
            && let Some(&id) = ids
                .iter()
                .find(|id| self.bindings.functions[id].same(&choice))
        {
            return id;
        }
        let f = self.add(
            Head::Function(
                self.terms.len(),
                choice.graph.params().len() as u32,
                choice.graph.inputs(),
            ),
            &[],
        );
        let id = self.add(Head::Candidate(self.bindings.functions.len()), &[f]);
        self.bindings.canonical.entry(hash).or_default().push(id);
        self.bindings.functions.insert(id, choice);
        id
    }
    fn settle(&mut self, rules: &str) {
        while checked(self.engine.get_mut().step_rules(rules)).updated {}
    }
    /// Resolve the exact syntax into its quotient once. Only executable,
    /// individually admissible labels receive an additive VM price.
    pub(crate) fn rebuild(&mut self) {
        let engine = self.engine.get_mut();
        checked(engine.update(|mut db| {
            for (i, &t) in self.terms.keys().enumerate() {
                db.set("number", (t,), i as i64)?;
            }
            Ok(())
        }));
        self.settle("signature");
        self.settle("show");
        let mut first = IndexMap::default();
        let mut prices = Vec::new();
        let engine = self.engine.get_mut();
        let mut valid = std::collections::HashSet::new();
        checked(engine.constructor_enodes("WellFormed", |row| {
            valid.insert(row.children[0]);
        }));
        engine.read(|db| {
            for (i, &t) in self.terms.keys().enumerate() {
                assert!(valid.contains(&t), "invalid show signature {i}");
                let Some(value) = checked(db.lookup("witness", (t,))) else {
                    self.canonical.push(t);
                    continue;
                };
                self.canonical.push(value);
                let class = *first.entry(value).or_insert(Id(i));
                self.classes[i] = class;
                if class != Id(i) {
                    self.members
                        .entry(class)
                        .or_insert_with(|| vec![class])
                        .push(Id(i));
                }
            }
        });
        checked(engine.constructor_enodes("Projected", |row| {
            let [source, tuple, index] = *row.children else {
                unreachable!("projection columns")
            };
            let id = Id(engine.value_to_base::<i64>(source) as usize);
            let projection = (first[&tuple], engine.value_to_base::<i64>(index) as usize);
            assert!(self.projections.insert(id, projection).is_none());
        }));
        checked(engine.constructor_enodes("OperatorSite", |row| {
            let i = engine.value_to_base::<i64>(row.children[1]) as usize;
            let inputs = engine
                .value_to_container::<VecContainer>(row.children[2])
                .unwrap_or_else(|| unreachable!("signal list"));
            prices.push((i, inputs.data.clone()));
        }));
        let labels = prices
            .into_iter()
            .filter_map(|(i, inputs)| {
                let function = self.node(Id(i)).children[0];
                let choice = &self.bindings.functions[&function];
                choice
                    .infer()
                    .ok()
                    .map(|_| (i, inputs, choice.simple_score() + 1))
            })
            .collect::<Vec<_>>();
        checked(self.engine.get_mut().update(|mut db| {
            for (i, inputs, price) in labels {
                let label = db.add("Label", (i as i64,))?;
                equations::price(&mut db, None, label, inputs.into_iter(), price)?;
            }
            Ok(())
        }));
    }
}

#[derive(Default)]
pub(crate) struct Module {
    pub(crate) graph: Arena,
    scopes: HashMap<Scope, Id>,
    literals: IndexMap<Literal, Id>,
    pub(crate) calls: IndexSet<Shared<crate::compose::application::Call>>,
    pub(crate) seeds: Vec<(Id, Body)>,
    pub(crate) definitions: HashMap<Id, CheckedDefinition>,
}

impl Module {
    pub(crate) fn add(&mut self, head: Head, children: impl Into<Box<[Id]>>) -> Id {
        self.graph.add(head, &children.into())
    }
    pub(crate) fn node(&self, id: Id) -> Expr {
        self.graph.node(id)
    }
    pub(crate) fn projection(&self, id: Id) -> Option<(Id, usize)> {
        self.graph.projections.get(&id).copied()
    }
    pub(crate) fn scope(&mut self, key: Scope, args: u32, signals: u32) -> Id {
        *self.scopes.entry(key).or_insert_with(|| {
            self.graph
                .add(Head::Function(self.graph.terms.len(), args, signals), &[])
        })
    }
    pub(crate) fn equivalent(&mut self, a: Id, b: Id) {
        let pair = (self.graph.term(a), self.graph.term(b));
        checked(
            self.graph
                .engine
                .get_mut()
                .update(|mut db| db.add("Equivalent", pair)),
        );
    }
    pub(crate) fn close_call(&mut self, source: Id, closure: Id) {
        let pair = (self.graph.term(source), self.graph.term(closure));
        checked(
            self.graph
                .engine
                .get_mut()
                .update(|mut db| db.add("Closed", pair)),
        );
    }
    pub(crate) fn position(&mut self, call: Id, tuple: Id, index: usize) {
        let position = (self.graph.term(call), self.graph.term(tuple), index as i64);
        checked(
            self.graph
                .engine
                .get_mut()
                .update(|mut db| db.add("Position", position)),
        );
    }
    pub(crate) fn project_call(&mut self, app: Id, function: Id, keep: Option<&[usize]>) -> Id {
        let (a, f) = (self.graph.term(app), self.graph.term(function));
        let keys = checked(self.graph.engine.get_mut().update(|mut db| {
            if let Some(keep) = keep {
                let data = keep.iter().map(|&i| db.base_to_value(i as i64)).collect();
                let slots = db.container_to_value(VecContainer {
                    do_rebuild: false,
                    data,
                });
                db.add("ProjectSome", (a, f, slots))?;
                Ok(Some(slots))
            } else {
                db.add("ProjectAll", (a, f))?;
                Ok(None)
            }
        }));
        self.graph.settle("implement");
        let t = self
            .graph
            .engine
            .get_mut()
            .read(|db| match keys {
                Some(ks) => checked(db.lookup("specialized", (a, f, ks))),
                None => checked(db.lookup("generic", (a, f))),
            })
            .unwrap_or_else(|| unreachable!("missing projection"));
        if keys.is_some() {
            let slots = self.graph.fields(t, Table::Invoke)[1];
            self.graph.index(slots, Table::Slots);
        }
        self.graph.index(t, Table::Invoke)
    }
    pub(crate) fn layer(&mut self, id: Id) -> Id {
        self.graph.settle("implement");
        let t = self.graph.term(id);
        let result = checked(
            self.graph
                .engine
                .get_mut()
                .read(|db| db.lookup("layer", (t,))),
        )
        .unwrap_or_else(|| unreachable!("layer"));
        self.graph.id(result)
    }
    pub(crate) fn combine(&mut self, left: Id, right: Id) -> Id {
        let pair = (self.graph.term(left), self.graph.term(right));
        checked(
            self.graph
                .engine
                .get_mut()
                .update(|mut db| db.add("Combine", pair)),
        );
        self.graph.settle("implement");
        let t = checked(
            self.graph
                .engine
                .get_mut()
                .read(|db| db.lookup("combined", pair)),
        )
        .unwrap_or_else(|| unreachable!("mix"));
        if t == pair.0 {
            left
        } else if t == pair.1 {
            right
        } else {
            self.graph.index(t, Table::Mix)
        }
    }
    pub(crate) fn literal(&mut self, v: Value) -> Id {
        let index = self.literals.len();
        *self
            .literals
            .entry(Literal(v))
            .or_insert_with(|| self.graph.add(Head::Literal(index), &[]))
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
        self.graph.execute(choice)
    }
    /// Close a lexical function on its domain, arguments and signal ports.
    /// The key remains independent of every executable chosen for it.
    pub(crate) fn closure(
        &mut self,
        body: Body,
        domain: Id,
        values: &[Value],
        black: Option<Color>,
        signals: &[Id],
    ) -> Id {
        let function = self.scope(Scope::Closed(body), values.len() as u32, body.inputs);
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
        let args = self.node(app.children[1]);
        let slots = &args.children[1..];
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
            params
                .iter()
                .zip(args.to_vec())
                .map(|(p, x)| (p, self.value(x))),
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
