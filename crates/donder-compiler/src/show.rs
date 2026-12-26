//! Closed applications, execution alternatives and show roots share one
//! egglog database with their typed lexical bodies.
use crate::Compiler;
use crate::equations::{self, checked};
mod row;
pub(crate) use row::{Head, Row, Table};

use crate::ProgramConstants;
use crate::vm::Choice;
use donder_language::surface::{CheckedDefinition, Invocation};
use donder_language::{
    Shared, time::SampleDuration, time::SampleTime, values::Color, values::Value,
};
use egglog::Value as Handle;
use egglog::prelude::*;

use egglog::util::IndexMap;
use std::collections::HashMap;

/// Logical observations of one live control. IDs are local to a show.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct LiveInput {
    pub(crate) value: u32,
    pub(crate) base: u32,
    pub(crate) since: u32,
    pub(crate) snapshot: Option<u32>,
}

/// Inputs to lowering one checked application.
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

/// A bound invocation waiting for show-level routing, compaction, and fusion.
pub(crate) struct PendingCall {
    pub(crate) call: crate::ir::bind::BoundCall,
    pub(crate) site: Id,
}

/// Builder-local addresses and external data. All edges, including
/// the reference from a closed call to its lexical root, live in egglog.
#[derive(Default)]
pub(crate) struct Addresses {
    terms: IndexMap<Handle, Table>,
    pub(crate) pending_calls: HashMap<Id, PendingCall>,
    pub(crate) lambda_bodies: HashMap<Handle, (crate::ir::TermId, crate::ir::EnvId, Handle, u32)>,
    pub(crate) functions: HashMap<Id, Shared<Choice>>,
    pub(crate) choices: HashMap<Id, Id>,
    pub(crate) chosen: HashMap<Id, Id>,
}

impl Compiler {
    pub(crate) fn nodes(&self) -> impl ExactSizeIterator<Item = Row> + '_ {
        (0..self.show.terms.len()).map(|i| self.node(Id(i)))
    }
    pub(crate) fn find(&self, id: Id) -> Id {
        let n = crate::optimize::native::read::<i64>(&self.db.eg, "group-id", self.term(id));
        Id(n as usize)
    }
    pub(crate) fn members(&self, id: Id) -> Vec<Id> {
        let class = self.find(id);
        (0..self.show.terms.len())
            .map(Id)
            .filter(|&t| self.find(t) == class)
            .collect()
    }

    pub(crate) fn close(&mut self) {
        let engine = &mut self.db.eg;
        equations::saturate(engine, "signature");
        equations::saturate(engine, "show");
        equations::saturate(engine, "identify");
        equations::saturate(engine, "demand");
        engine.read(|db| {
            for (i, &t) in self.show.terms.keys().enumerate() {
                assert!(
                    checked(db.lookup("well-formed", (t,))).is_some(),
                    "invalid show signature {i}"
                );
            }
        });
    }
}

impl Compiler {
    pub(crate) fn projection(&self, id: Id) -> Option<(Id, usize)> {
        let eg = &self.db.eg;
        eg.read(|db| {
            let t = self.term(id);
            let group = checked(db.lookup("tuple-of", (t,)))?;
            let first = checked(db.lookup("first-id", (group,)))?;
            let pos = checked(db.lookup("tuple-index", (t,)))?;
            Some((
                Id(db.value_to_base::<i64>(first) as usize),
                db.value_to_base::<i64>(pos) as usize,
            ))
        })
    }
    pub(crate) fn declared(&self, id: Id) -> Option<&CheckedDefinition> {
        let Head::Lambda(env) = self.node(id).head else {
            return None;
        };
        self.db.source(env)
    }
    pub(crate) fn index_calls(&mut self) {
        for table in [
            Table::Black,
            Table::Mix,
            Table::Lambda,
            Table::Slots,
            Table::Invoke,
        ] {
            self.index_table(table);
        }
    }
    pub(crate) fn index_executions(&mut self) {
        for table in [Table::Slots, Table::Invoke, Table::Calls] {
            self.index_table(table);
        }
    }
    fn index_table(&mut self, table: Table) {
        let mut terms = Vec::new();
        checked(
            self.db
                .eg
                .constructor_enodes(table.name(), |row| terms.push(row.eclass)),
        );
        terms.sort_unstable();
        for t in terms {
            self.index(t, table);
        }
    }
    pub(crate) fn domain(&self, app: Id) -> Id {
        self.node(self.node(app).children[1]).children[0]
    }
    pub(crate) fn target(&self, app: Id) -> u32 {
        let Head::Placement(Some(i), ..) = self.node(self.domain(app)).head else {
            unreachable!("clip target")
        };
        i
    }
    pub(crate) fn timing(&self, id: Id) -> (SampleTime, SampleDuration) {
        let Head::Timing(start, duration) = self.node(self.node(id).children[1]).head else {
            unreachable!("clip time")
        };
        (
            SampleTime::from_ticks(start),
            SampleDuration::from_ticks(duration),
        )
    }
}

impl Compiler {
    /// Only the VM and the listing need external playback values.
    pub(crate) fn slots(&self, id: Id) -> (Option<Color>, Vec<Value>) {
        let a = self.node(id).children[1];
        let Head::Slots(dark, args) = self.node(a).head else {
            unreachable!("unbound function")
        };
        let black = match self
            .db
            .eg
            .value_to_base::<crate::optimize::native::Datum>(dark)
            .0
            .value
        {
            Value::Color(c) => Some(c),
            Value::Void => None,
            _ => unreachable!("invalid black response"),
        };
        (black, self.db.values(args))
    }
}

impl Compiler {
    /// Only listings inspect rows outside the selected closure.
    pub(crate) fn selection(&self, id: Id) -> Option<Id> {
        self.show.chosen.get(&id).copied()
    }
    #[cfg(test)]
    pub(crate) fn show_choices(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        self.show.choices.iter().map(|(&g, &w)| (g, w))
    }
    pub(crate) fn chosen(&self, id: Id) -> Id {
        self.selection(id)
            .unwrap_or_else(|| unreachable!("no selection for demanded show term {id}"))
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

#[test]
fn fusion_requires_an_exclusive_producer_and_retains_the_original() {
    let mut eg = crate::optimize::native::fresh();
    equations::install_show(&mut eg);
    assert_eq!(eg.num_threads(), 1);
    equations::schema(
        &mut eg,
        r#"
 (let $empty (Slots (void-value) (Placement -1 -1 -1 false) (vec-empty)))
 (let $in (Invoke (Lambda $black (Local 0 (vec-empty)) 0) $empty (vec-empty)))
 (let $fx (Invoke (Lambda $black (Local 1 (vec-empty)) 1) $empty (vec-of $in)))
 (let $mix (Mix (vec-of $fx $in)))
 (Output $mix) (set (normal $mix) $mix)
 (set (normal $fx) $fx)
 (Body $fx) (Body $in) (Inline $fx 0) (set (number $fx) 1)
 (run-schedule (saturate consumers-of) (saturate fusion) (saturate next-link))
 (check (= (set-length (consumers $in)) 2))
 (fail (check (Join 0 $fx $fx 0 $in (vec-empty))))
 (let $source (Invoke (Lambda $black (Local 2 (vec-empty)) 0) $empty (vec-empty)))
 (let $op (Invoke (Lambda $black (Local 3 (vec-empty)) 1) $empty (vec-of $source)))
 (Output $op) (set (normal $op) $op)
 (Body $op) (Body $source) (Inline $op 0) (set (number $op) 3)
 (run-schedule (saturate consumers-of) (saturate fusion) (saturate next-link))
 (check (Join 0 $op $op 0 $source (vec-empty)))
 (Joined 0 $op $source)
 (run-schedule (saturate fusion) (saturate next-link))
 (check (= (fusion-count) 1) (Equivalent $op $source))
 (fail (check (Join 0 $op $op 0 $source (vec-empty))))
 "#,
    );
}
