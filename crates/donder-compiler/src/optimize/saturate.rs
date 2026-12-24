//! Scoped equations run in egglog; concrete witnesses keep typed IR and binders.
use super::{affine, directed::Fact, recipe, rules};
use crate::{equations as engine, semantics::Graph, show::Head};
use donder_language::ir::{Binary, Node, Op, Ternary, Unary, structural_operands};
use donder_language::values::{Type, Value as IrValue};
use egglog::Value;
use egglog::add_primitive;
use egglog::prelude::*;
use egglog::sort::F;
use indexmap::IndexSet;
use std::collections::{HashMap, HashSet};

const ROUNDS: usize = 20;
const LIMIT: usize = 64;

#[derive(Default)]
struct Witnesses {
    ids: Vec<Option<Value>>,
    heads: IndexSet<Head>,
    types: IndexSet<Type>,
}

impl Witnesses {
    fn intern(
        &mut self,
        state: &mut FullState<'_, '_>,
        g: &Graph,
        n: Node,
    ) -> Result<Value, egglog::Error> {
        if let Some(&Some(id)) = self.ids.get(n.index()) {
            return Ok(id);
        }
        let children = g
            .op(n)
            .children(g)
            .into_iter()
            .map(|x| self.intern(state, g, x))
            .collect::<Result<Vec<_>, _>>()?;
        let head = Head::of(g, n);
        let (head_id, _) = self.heads.insert_full(head);
        let constructor = match head {
            Head::Binary(Binary::Power) => Some("Power"),
            Head::Ternary(Ternary::Mix) => Some("Mix"),
            Head::Ternary(Ternary::Clamp) => Some("Clamp"),
            Head::Binary(Binary::Min) => Some("Min"),
            Head::Binary(Binary::Max) => Some("Max"),
            Head::Binary(Binary::Less) => Some("Less"),
            Head::Binary(Binary::Greater) => Some("Greater"),
            Head::Select => Some("Select"),
            Head::Binary(Binary::GradientSample) => Some("GradientSample"),
            Head::Binary(Binary::Add) => Some("Add"),
            Head::Binary(Binary::Subtract) => Some("Subtract"),
            Head::Binary(Binary::Multiply) => Some("Multiply"),
            _ => None,
        };
        let id = if let Some(constructor) = constructor {
            state.add(constructor, egglog::RawValues(children))?
        } else {
            engine::opaque(state, head_id, children)?
        };
        let (ty, _) = self.types.insert_full(g.ty(n).clone());
        state.add(
            "Analysis",
            (
                id,
                ty as i64,
                g.annotation(n).is_finite(),
                g.domain(n).per_pixel(),
            ),
        )?;
        if g.ty(n) == &Type::Float {
            let range = g.annotation(n);
            if range.min == 0.0 && range.max == 0.0 {
                state.add("Zero", (id, n.index() as i64))?;
            }
        }
        match *g.op(n) {
            Op::Unary(f, x)
                if (Fact::LiftUnary {
                    op: f.into(),
                    ty: g.ty(x).into(),
                })
                .admitted() =>
            {
                state.add("UnaryForm", (id, head_id as i64, self.id(x)))?;
            }
            Op::Binary(f, x, y) if (Fact::LiftBinary { op: f.into() }).admitted() => {
                state.add("BinaryForm", (id, head_id as i64, self.id(x), self.id(y)))?;
            }
            _ => {}
        }
        if let Op::Unary(Unary::Exp, x) = *g.op(n) {
            let (numerator, denominator, coefficient) = rules::exponential_scale(g, x);
            state.add("Exponential", (id, numerator, denominator, coefficient))?;
        }
        if let Some(IrValue::Float(k)) = g.constant_value(n)
            && !k.is_nan()
        {
            state.add("FloatConstant", (id, f64::from(*k)))?;
        }
        if let Op::Param(i) = *g.op(n)
            && let Some((lo, hi)) = g.params()[i as usize].range
            && !lo.is_nan()
            && !hi.is_nan()
        {
            state.add("ParameterRange", (id, lo, hi))?;
        }
        state.set("witness", (n.index() as i64,), id)?;
        self.ids.resize(g.nodes().len(), None);
        self.ids[n.index()] = Some(id);
        Ok(id)
    }

    // Rebuild canonicalizes the values stored in the witness table. Never
    // keep pre-union values as keys when processing the next rule iteration.
    fn refresh(&mut self, eg: &EGraph) {
        engine::witnesses(eg, |index, value| self.ids[index] = Some(value));
    }

    fn id(&self, n: Node) -> Value {
        self.ids[n.index()].unwrap_or_else(|| unreachable!("unregistered witness"))
    }

    fn representatives(&self, g: &Graph) -> HashMap<Value, Node> {
        let mut first = HashMap::new();
        for (n, &id) in g.nodes().zip(&self.ids) {
            if let Some(id) = id {
                first.entry(id).or_insert(n);
            }
        }
        first
    }

    /// Price concrete, typed witnesses. The initial reachable set includes
    /// structural operands such as index bounds. Scoped recipes add no binders.
    fn choose(&mut self, eg: &mut EGraph, g: &Graph) -> Vec<Option<Node>> {
        let mut chosen = vec![None; g.nodes().len()];
        // Every singleton already has its winner. Only choices and their
        // full dependency closure can affect a cost comparison. Seed all
        // alternatives, including cyclic ones, before following operands.
        let mut first = HashMap::new();
        let mut contested = HashSet::new();
        let mut work = Vec::new();
        for (n, &class) in g.nodes().zip(&self.ids) {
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
            return chosen;
        }
        let nodes: Vec<_> = g.nodes().collect();
        let mut priced = vec![false; nodes.len()];
        engine::checked(eg.update(|mut state| {
            while let Some(n) = work.pop() {
                if std::mem::replace(&mut priced[n.index()], true) {
                    continue;
                }
                let operands = structural_operands(g, n);
                work.extend_from_slice(&operands);
                engine::price(
                    &mut state,
                    n.index(),
                    self.id(n),
                    operands.into_iter().map(|n| self.id(n)),
                    super::node_weight(g, n),
                )?;
            }
            Ok(())
        }));
        let mut winners = HashMap::new();
        engine::select(eg, |class, id| {
            winners.insert(class, nodes[id]);
        });
        for (n, &class) in g.nodes().zip(&self.ids) {
            if let Some(class) = class
                && contested.contains(&class)
            {
                let winner = winners[&class];
                assert_eq!(g.ty(n), g.ty(winner));
                if n != winner {
                    chosen[n.index()] = Some(winner);
                }
            }
        }
        chosen
    }

    fn union(
        &mut self,
        state: &mut FullState<'_, '_>,
        g: &Graph,
        pairs: &[(Node, Node)],
        fuel: &mut usize,
    ) -> Result<(), egglog::Error> {
        for &(a, b) in pairs {
            if *fuel == 0 {
                break;
            }
            assert_eq!(g.ty(a), g.ty(b));
            let x = self.intern(state, g, a)?;
            let y = self.intern(state, g, b)?;
            if x != y {
                state.union(x, y)?;
                *fuel -= 1;
            }
        }
        Ok(())
    }
}

thread_local! {
    // The program has no persistent facts. Reuse the compiled rules
    // after clearing every table, including all constructors.
    static CLEAN: std::cell::Cell<Option<(EGraph, usize)>> = const { std::cell::Cell::new(None) };
    static SCOPE: EGraph = {
        let mut eg = engine::cost_engine();
        add_primitive!(&mut eg, "integral-exponent" = |a: F| -?> i64 {{
            let k = a.0.0 as f32;
            ((2.0..=64.0).contains(&k) && k.round() == k).then_some(k as i64)
        }});
        engine::schema(&mut eg, include_str!("scope.egg"));
        engine::prime(&mut eg, &["shapes", ""]);
        eg
    };
}

pub(super) fn equations(mut g: Graph, root: Node) -> (Graph, Vec<Option<Node>>) {
    let (mut eg, used) = CLEAN
        .take()
        .unwrap_or_else(|| (SCOPE.with(Clone::clone), 0));
    // The first three keys are the numeric sorts used by scope.egg.
    let mut witnesses = Witnesses {
        types: IndexSet::from([Type::Float, Type::Color, Type::Int]),
        ..Witnesses::default()
    };
    let mut fuel = LIMIT;
    let max_nodes = g.nodes().len().saturating_add(8 * LIMIT);
    let (mut nodes, users) = affine::regions(&g, root);
    nodes.sort_by_key(|&n| std::cmp::Reverse((g.domain(n).per_pixel(), !g.loops_of(n).is_empty())));
    let mut pairs = Vec::new();
    affine::alternatives(&mut g, &nodes, users, &mut pairs, fuel);
    engine::checked(eg.update(|mut state| {
        for n in donder_language::ir::reachable(&g, root) {
            witnesses.intern(&mut state, &g, n)?;
        }
        witnesses.union(&mut state, &g, &pairs, &mut fuel)
    }));

    for _ in 0..ROUNDS {
        engine::checked(eg.step_rules("shapes"));
        engine::checked(eg.step_rules(""));
        witnesses.refresh(&eg);
        if fuel == 0 || g.nodes().len() >= max_nodes {
            break;
        }
        pairs.clear();
        let classes = witnesses.representatives(&g);
        let nodes = g.nodes().collect::<Vec<_>>();
        for (_, root, recipe) in recipe::proposals(&eg, &classes, &nodes, &witnesses.heads) {
            if pairs.len() >= fuel || g.nodes().len() >= max_nodes {
                break;
            }
            if let Some(n) = recipe.build(&mut g)
                && root != n
                && witnesses.ids.get(n.index()).copied().flatten() != witnesses.ids[root.index()]
            {
                pairs.push((root, n));
            }
        }
        if pairs.is_empty() {
            break;
        }
        engine::checked(eg.update(|mut state| witnesses.union(&mut state, &g, &pairs, &mut fuel)));
    }
    // A final admitted pair can be on the very last allowed round.
    if !pairs.is_empty() {
        witnesses.refresh(&eg);
    }
    let chosen = witnesses.choose(&mut eg, &g);

    // Clearing tables does not reclaim the backing union-find or literal
    // interner. Periodically retire those too, only between complete scopes.
    let used = used + g.nodes().len();
    if used < 16 * 1024 {
        for name in eg.get_function_names() {
            engine::checked(eg.clear_function(&name));
        }
        CLEAN.set(Some((eg, used)));
    }
    (g, chosen)
}
