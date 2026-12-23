//! Scoped equations run in egglog; concrete witnesses keep typed IR and binders.
use super::{affine, recipe, rules};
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
            let args = engine::arguments(state, children.into_iter())?;
            state.add("Opaque", (head_id as i64, args))?
        };
        let (ty, _) = self.types.insert_full(g.ty(n).clone());
        state.add("TypeOf", (id, ty as i64))?;
        if g.annotation(n).is_finite() {
            state.add("Finite", (id,))?;
        }
        if g.domain(n).per_pixel() {
            state.add("Pixel", (id,))?;
        } else {
            state.add("Uniform", (id,))?;
        }
        if matches!(g.ty(n), Type::Float | Type::Int | Type::Color) {
            state.add("FloatIntColor", (id,))?;
        }
        if g.ty(n) == &Type::Color {
            state.add("ColorType", (id,))?;
        }
        if g.ty(n) == &Type::Float {
            state.add("FloatType", (id,))?;
            let range = g.annotation(n);
            if range.min == 0.0 && range.max == 0.0 {
                state.add("Zero", (id, n.index() as i64))?;
            }
        }
        // Only pure pointwise operations can be lifted through a choice.
        match *g.op(n) {
            Op::Unary(f, x)
                if matches!(g.ty(x), Type::Float | Type::Int | Type::Color | Type::Bool)
                    && !matches!(f, Unary::GroupMin | Unary::GroupMax | Unary::Live) =>
            {
                state.add("UnaryForm", (id, head_id as i64, self.id(x)))?;
            }
            Op::Binary(f, x, y)
                if matches!(
                    f,
                    Binary::Add
                        | Binary::Subtract
                        | Binary::Multiply
                        | Binary::Divide
                        | Binary::Min
                        | Binary::Max
                        | Binary::GradientSample
                        | Binary::CurveSample
                        | Binary::Power
                        | Binary::ValueOr
                        | Binary::Atan2
                ) =>
            {
                state.add("BinaryForm", (id, head_id as i64, self.id(x), self.id(y)))?;
            }
            _ => {}
        }
        if matches!(g.ty(n), Type::Float | Type::Color) {
            state.add("FloatOrColor", (id,))?;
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

    /// Price concrete, typed witnesses rather than unrestricted syntax trees.
    /// Structural operands include binder dependencies not present in the term encoding.
    fn choose(&mut self, eg: &mut EGraph, g: &Graph) -> Vec<Option<Node>> {
        let mut chosen = vec![None; g.nodes().len()];
        if self.representatives(g).len() == self.ids.iter().flatten().count() {
            return chosen;
        }

        let nodes: Vec<_> = g.nodes().collect();
        let mut work: Vec<_> = nodes
            .iter()
            .copied()
            .filter(|n| self.ids.get(n.index()).is_some_and(Option::is_some))
            .collect();
        let mut registered: HashSet<_> = work.iter().copied().collect();
        let mut i = 0;
        while i < work.len() {
            for child in structural_operands(g, work[i]) {
                if registered.insert(child) {
                    work.push(child);
                }
            }
            i += 1;
        }

        engine::checked(eg.update(|mut state| {
            for &n in &work {
                self.intern(&mut state, g, n)?;
            }
            for &n in &work {
                engine::price(
                    &mut state,
                    n.index(),
                    self.id(n),
                    structural_operands(g, n).into_iter().map(|n| self.id(n)),
                    super::node_weight(g, n),
                )?;
            }
            Ok(())
        }));
        let mut winners = HashMap::new();
        engine::select(eg, |class, id| {
            winners.insert(class, nodes[id]);
        });
        self.refresh(eg);
        for (n, &class) in g.nodes().zip(&self.ids) {
            if let Some(class) = class {
                let winner = winners[&class];
                assert_eq!(g.ty(n), g.ty(winner));
                if n != winner {
                    chosen[n.index()] = Some(winner);
                }
            }
        }
        chosen
    }

    fn add_pairs(&mut self, eg: &mut EGraph, g: &Graph, pairs: &[(Node, Node)], fuel: &mut usize) {
        engine::checked(eg.update(|mut state| {
            for &(a, b) in pairs {
                if *fuel == 0 {
                    break;
                }
                assert_eq!(g.ty(a), g.ty(b));
                let x = self.intern(&mut state, g, a)?;
                let y = self.intern(&mut state, g, b)?;
                if x != y {
                    state.union(x, y)?;
                    *fuel -= 1;
                }
            }
            Ok(())
        }));
    }
}

thread_local! {
    // The programs are fixed. Clone an empty rule database for each scope
    // so no lexical identity, analysis fact or equality can escape it.
    static SCOPE: EGraph = {
        let mut eg = engine::engine();
        add_primitive!(&mut eg, "integral-exponent" = |a: F| -?> i64 {{
            let k = a.0.0 as f32;
            ((2.0..=64.0).contains(&k) && k.round() == k).then_some(k as i64)
        }});
        engine::schema(&mut eg, include_str!("scope.egg"));
        engine::cost_schema(&mut eg);
        eg
    };
}

pub(super) fn equations(mut g: Graph, root: Node) -> (Graph, Vec<Option<Node>>) {
    let mut eg = SCOPE.with(Clone::clone);
    let mut witnesses = Witnesses::default();
    engine::checked(eg.update(|mut state| {
        for n in donder_language::ir::reachable(&g, root) {
            witnesses.intern(&mut state, &g, n)?;
        }
        Ok(())
    }));
    let mut fuel = LIMIT;
    let max_nodes = g.nodes().len().saturating_add(8 * LIMIT);
    let (mut nodes, users) = affine::regions(&g, root);
    nodes.sort_by_key(|&n| std::cmp::Reverse((g.domain(n).per_pixel(), !g.loops_of(n).is_empty())));
    let mut pairs = Vec::new();
    affine::alternatives(&mut g, &nodes, users, &mut pairs, fuel);
    witnesses.add_pairs(&mut eg, &g, &pairs, &mut fuel);

    for _ in 0..ROUNDS {
        engine::schema(&mut eg, "(run-schedule (run shapes) (run))");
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
        witnesses.add_pairs(&mut eg, &g, &pairs, &mut fuel);
    }
    let chosen = witnesses.choose(&mut eg, &g);
    (g, chosen)
}
