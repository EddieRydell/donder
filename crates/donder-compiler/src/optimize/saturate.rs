//! Congruence is local to a binder. The ground sort and its analyses
//! remain live during saturation. The only scheduled work is admission of
//! equalities in priority order under the per-binder fuel budget.
use super::realize::Extraction;
use super::{
    Scope, affine,
    directed::Kind,
    primitives::{Address, Binder, Operator},
};
use crate::{equations as engine, semantics::Graph};
use donder_language::SignalPixel;
use donder_language::ir::{Node, Op, structural_operands};
use donder_language::values::Value as Literal;
use egglog::Value;
use egglog::prelude::*;
use egglog::sort::F;
use egglog::util::{IndexMap, IndexSet};

const ROUNDS: usize = 20;
const LIMIT: usize = 64;

/// The constructor keys admitted by this single egglog update. Never
/// retain an e-class ID across a union or a rule step.
struct Batch {
    body: usize,
    ids: Vec<Option<Value>>,
    initial: bool,
    source_len: usize,
    published: usize,
}

impl Batch {
    fn publish(
        &mut self,
        state: &mut FullState<'_, '_>,
        g: &Graph,
        n: Node,
    ) -> Result<Value, egglog::Error> {
        if let Some(id) = self.ids[n.index()] {
            return Ok(id);
        }
        let key = state.base_to_value(Address {
            body: self.body,
            node: n,
        });
        if !self.initial
            && let Some(id) = state.lookup("member", (key,))?
        {
            self.ids[n.index()] = Some(id);
            return Ok(id);
        }
        let mut child = |n| self.publish(state, g, n);
        let id = match *g.op(n) {
            Op::Unary(op, x) => {
                let input = child(x)?;
                let code = Kind::from(op) as i64;
                state.add("UnaryOp", (code, input))?
            }
            Op::Binary(op, x, y) => {
                let (x, y) = (child(x)?, child(y)?);
                let code = Kind::from(op) as i64;
                state.add("BinaryOp", (code, x, y))?
            }
            Op::Ternary(op, x, y, z) => {
                let (x, y, z) = (child(x)?, child(y)?, child(z)?);
                let code = Kind::from(op) as i64;
                state.add("TernaryOp", (code, x, y, z))?
            }
            Op::Select(c, x, y) => {
                let (c, x, y) = (child(c)?, child(x)?, child(y)?);
                state.add("Select", (c, x, y))?
            }
            // A reduction has a unique binder with immutable bounds and
            // parts. All parts are published in topological order.
            Op::Constant(_) => match g.constant_value(n) {
                Some(Literal::Float(k)) if !k.is_nan() => {
                    state.add("FloatLiteral", (key, F::new(f64::from(*k).into())))?
                }
                _ => state.add("Atom", (key,))?,
            },
            Op::Context(_)
            | Op::Neighbor
            | Op::Param(_)
            | Op::ParamIntegral(_)
            | Op::LoopIndex(_)
            | Op::Reduce(_)
            // Without a factor the tap has no child whose class identifies
            // this body. Its implicit loop number is only locally unique.
            | Op::Tap { weight: None, scale: None, pixel: None, .. }
            | Op::Read {
                pixel: SignalPixel::Current,
                ..
            } => state.add("Atom", (key,))?,
            ref op => {
                let code = match *op {
                    Op::Quaternary(op, ..) => Operator::Quaternary(op),
                    Op::Read {
                        input,
                        pixel: SignalPixel::Local(_),
                    } => Operator::Local(input),
                    Op::Read {
                        input,
                        pixel: SignalPixel::Shifted(_, edges),
                    } => Operator::Shifted(input, edges),
                    Op::Switch { .. } => Operator::Switch,
                    Op::Pick { .. } => Operator::Pick,
                    Op::Items(..) => Operator::Items,
                    Op::Scan {
                        direction, input, ..
                    } => Operator::Scan(direction, input),
                    Op::Tap {
                        id,
                        input,
                        edges,
                        weight,
                        scale,
                        pixel,
                    } => Operator::Tap(
                        id,
                        input,
                        edges,
                        [weight.is_some(), scale.is_some(), pixel.is_some()],
                    ),
                    _ => unreachable!("compound operator"),
                };
                let data = op
                    .children(g)
                    .into_iter()
                    .map(child)
                    .collect::<Result<Vec<_>, _>>()?;
                let children = state.container_to_value(egglog::sort::VecContainer {
                    do_rebuild: true,
                    data,
                });
                let code = state.base_to_value(code);
                state.add("Compound", (code, children))?
            }
        };
        state.set("member", (key,), id)?;
        self.published += usize::from(n.index() >= self.source_len);
        self.ids[n.index()] = Some(id);
        Ok(id)
    }
}

/// Build one system of prices over independent components. A tie is
/// resolved by the original term order within the respective binder.
fn choose(eg: &mut EGraph, bodies: &[Scope]) -> Vec<Vec<Option<Node>>> {
    let mut members = bodies
        .iter()
        .map(|b| vec![None; b.nodes().len()])
        .collect::<Vec<_>>();
    engine::checked(eg.function_entries("member", |row| {
        let t = eg.value_to_base::<Address>(row.inputs[0]);
        members[t.body][t.node.index()] = Some(row.output);
    }));
    let mut contested = IndexSet::default();
    engine::checked(eg.update(|mut state| {
        for (body, rows) in bodies.iter().zip(&members) {
            price(&mut state, body, rows, &mut contested)?;
        }
        Ok(())
    }));
    let mut winners = IndexMap::default();
    if !contested.is_empty() {
        engine::select(eg, |class, id, _| {
            winners.insert(class, id);
        });
    }
    bodies
        .iter()
        .zip(members)
        .map(|(g, rows)| {
            g.nodes()
                .zip(rows)
                .map(|(n, class)| {
                    let class = class.filter(|c| contested.contains(c))?;
                    let winner = g
                        .nodes()
                        .nth(winners[&class])
                        .unwrap_or_else(|| unreachable!("missing witness"));
                    assert_eq!(g.ty(n), g.ty(winner));
                    (n != winner).then_some(winner)
                })
                .collect()
        })
        .collect()
}

fn price(
    state: &mut FullState<'_, '_>,
    g: &Graph,
    members: &[Option<Value>],
    contested: &mut IndexSet<Value>,
) -> Result<(), egglog::Error> {
    let class_of =
        |n: Node| members[n.index()].unwrap_or_else(|| unreachable!("operand outside scope"));
    // Every singleton already has its winner. Only choices and their
    // full dependency closure can affect a cost comparison. Seed all
    // alternatives, including cyclic ones, before following operands.
    let mut first = IndexMap::default();
    let mut work = Vec::new();
    for (n, &class) in g.nodes().zip(members) {
        if let Some(class) = class
            && let Some(previous) = first.insert(class, n)
        {
            if contested.insert(class) {
                work.push(previous);
            }
            work.push(n);
        }
    }
    if work.is_empty() {
        return Ok(());
    }

    // A fixed subtree contributes the same scalar to every derivation.
    // Contract it into its parent's weight, once per edge. Keep the
    // arbitrary-precision equation if even a subtotal would overflow.
    let mut fixed = vec![None; g.nodes().len()];
    for (n, &class) in g.nodes().zip(members) {
        if class.is_some_and(|c| !contested.contains(&c)) {
            fixed[n.index()] = structural_operands(g, n)
                .into_iter()
                .try_fold(super::node_weight(g, n), |sum, child| {
                    sum.checked_add(fixed[child.index()]?)
                });
        }
    }
    let mut priced = vec![false; g.nodes().len()];
    while let Some(n) = work.pop() {
        if std::mem::replace(&mut priced[n.index()], true) {
            continue;
        }
        let mut operands = structural_operands(g, n);
        let mut weight = super::node_weight(g, n);
        operands.retain(|child| {
            if let Some(sum) = fixed[child.index()].and_then(|v| weight.checked_add(v)) {
                weight = sum;
                false
            } else {
                true
            }
        });
        work.extend_from_slice(&operands);
        engine::price(
            state,
            Some(n.index()),
            class_of(n),
            operands.into_iter().map(&class_of),
            weight,
        )?;
    }
    Ok(())
}

/// Work and limits are per lexical body, even when the same query
/// processes a batch of unrelated functions.
struct Search {
    root: Node,
    original: Vec<Node>,
    source_len: usize,
    fuel: usize,
    room: usize,
    pairs: Vec<(i64, Node, Node)>,
}

impl Search {
    fn new(g: &mut Scope, root: Node) -> Self {
        let mut pairs = Vec::new();
        let source_len = g.nodes().len();
        let original = affine::alternatives(g, root, &mut pairs, LIMIT);
        Self {
            root,
            original,
            source_len,
            fuel: LIMIT,
            // Charge new ground terms on admission. Existing terms, even
            // if unreachable in the source, cannot spend the growth budget.
            room: 8 * LIMIT,
            pairs: pairs.into_iter().map(|(a, b)| (0, a, b)).collect(),
        }
    }
}

#[derive(Clone)]
struct Database {
    eg: EGraph,
    // Only empty tables accept per-scope data. The rest declare operator sets.
    dynamic: Vec<String>,
    binder: Binder,
    used: usize,
}

impl Database {
    fn new() -> Self {
        let mut eg = engine::cost_engine();
        let binder = Binder::default();
        binder.register(&mut eg);
        let program = super::directed::tagged(&mut eg, include_str!("scope.egg"));
        engine::checked(eg.run_program(program));
        engine::prime(&mut eg, &["analyze", "shapes", "", "proofs", "validate"]);
        let mut dynamic = eg.get_function_names();
        dynamic.retain(|name| eg.get_size(name) == 0);
        Self {
            eg,
            dynamic,
            binder,
            used: 0,
        }
    }

    fn admit(&mut self, searches: &mut [Search], initial: bool) -> bool {
        let mut changed = false;
        engine::checked(self.eg.update(|mut state| {
            // Drop the guard before egglog merges Ref entries.
            let bodies = self.binder.storage();
            for (body, (g, search)) in bodies.iter().zip(searches).enumerate() {
                if !initial && search.pairs.is_empty() {
                    continue;
                }
                let mut batch = Batch {
                    body,
                    ids: vec![None; g.nodes().len()],
                    initial,
                    source_len: search.source_len,
                    published: 0,
                };
                if initial {
                    for n in search.original.drain(..) {
                        batch.publish(&mut state, g, n)?;
                    }
                } else {
                    search.pairs.sort_unstable();
                }
                for (_, a, b) in search.pairs.drain(..) {
                    if search.fuel == 0 || (!initial && batch.published >= search.room) {
                        break;
                    }
                    assert_eq!(g.ty(a), g.ty(b));
                    let x = batch.publish(&mut state, g, a)?;
                    let y = batch.publish(&mut state, g, b)?;
                    if x != y {
                        state.union(x, y)?;
                        search.fuel -= 1;
                        changed = true;
                    }
                }
                search.room = search.room.saturating_sub(batch.published);
            }
            Ok(())
        }));
        changed
    }

    fn run(&mut self, inputs: Vec<(Scope, Node)>) -> Vec<Extraction> {
        let mut searches = Vec::with_capacity(inputs.len());
        {
            let mut bodies = self.binder.storage();
            assert!(
                bodies.is_empty(),
                "an active binder cannot serve a second batch"
            );
            for (mut graph, root) in inputs {
                searches.push(Search::new(&mut graph, root));
                bodies.push(graph);
            }
        }
        self.admit(&mut searches, true);
        for _ in 0..ROUNDS {
            engine::checked(self.eg.step_rules("analyze"));
            engine::checked(self.eg.step_rules("shapes"));
            let changed = engine::checked(self.eg.step_rules("")).updated;
            // These recursions decrease the exponent or the remaining
            // depth. Finish them before charging an equality round.
            while engine::checked(self.eg.step_rules("proofs")).updated {}
            engine::checked(self.eg.step_rules("validate"));
            let mut pending = false;
            self.eg.read(|db| {
                engine::checked(db.constructor_enodes("Candidate", |row| {
                    let [class, rhs, rank] = *row.children else {
                        unreachable!("equation columns")
                    };
                    if engine::checked(db.lookup("member", (rhs,))) == Some(class) {
                        return;
                    }
                    let candidate = db.value_to_base::<Address>(rhs);
                    let search = &mut searches[candidate.body];
                    if search.fuel == 0 || search.room == 0 {
                        return;
                    }
                    let first = engine::checked(db.lookup("Ref", (class,)))
                        .unwrap_or_else(|| unreachable!("unknown equation source"));
                    let origin = db.value_to_base::<Address>(first);
                    assert_eq!(origin.body, candidate.body);
                    search
                        .pairs
                        .push((db.value_to_base::<i64>(rank), origin.node, candidate.node));
                    pending = true;
                }));
            });
            if !(pending && self.admit(&mut searches, false)) && !changed {
                break;
            }
        }
        let bodies = std::mem::take(&mut *self.binder.storage());
        let chosen = choose(&mut self.eg, &bodies);
        bodies
            .into_iter()
            .zip(searches)
            .zip(chosen)
            .map(|((body, search), chosen)| {
                self.used += body.nodes().len();
                Extraction {
                    graph: body,
                    root: search.root,
                    chosen,
                }
            })
            .collect()
    }
}

thread_local! {
    // A schema holds compiled rules and shared base tables. CLEAN also
    // reuses query indexes and the union-find between small batches.
    static SCHEMA: engine::Schema<Database> = const { engine::Schema::new(64, Database::new) };
    static CLEAN: std::cell::Cell<Option<Database>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn solve(inputs: Vec<(Scope, Node)>) -> Vec<Extraction> {
    let mut db = CLEAN
        .take()
        .unwrap_or_else(|| SCHEMA.with(engine::Schema::instance));
    let solution = db.run(inputs);
    // Clear every relation containing batch-local references before
    // reusing their addresses. Periodically retire the union-find too.
    if db.used < 16 * 1024 {
        for name in &db.dynamic {
            if db.eg.get_size(name) != 0 {
                engine::checked(db.eg.clear_function(name));
            }
        }
        CLEAN.set(Some(db));
    }
    solution
}
