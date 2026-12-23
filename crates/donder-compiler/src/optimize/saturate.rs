//! Scoped equations run in egglog; concrete witnesses keep typed IR and binders.
use super::{affine, rules};
use crate::{semantics::Graph, show::Head};
use donder_language::ir::{Binary, Node, Op, Ternary, Unary, structural_operands};
use donder_language::values::{Type, Value as IrValue};
use egglog::Value;
use egglog::prelude::*;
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
            let mut args = state.add("Nil", egglog::RawValues(vec![]))?;
            for child in children.into_iter().rev() {
                args = state.add("Cons", (child, args))?;
            }
            state.add("Opaque", (head_id as i64, args))?
        };
        let (ty, _) = self.types.insert_full(g.ty(n).clone());
        state.add("TypeOf", (id, ty as i64))?;
        if g.annotation(n).is_finite() {
            state.add("Finite", (id,))?;
        }
        if g.domain(n).per_pixel() {
            state.add("Pixel", (id,))?;
        }
        if matches!(g.ty(n), Type::Float | Type::Int | Type::Color) {
            state.add("FloatIntColor", (id,))?;
        }
        if g.ty(n) == &Type::Color {
            state.add("ColorType", (id,))?;
        }
        if g.ty(n) == &Type::Float {
            state.add("FloatType", (id,))?;
        }
        // Only pure pointwise operations can be lifted through a choice.
        match *g.op(n) {
            Op::Unary(f, x)
                if matches!(g.ty(x), Type::Float | Type::Int | Type::Color | Type::Bool)
                    && !matches!(f, Unary::GroupMin | Unary::GroupMax | Unary::Live) =>
            {
                state.add(
                    "UnaryForm",
                    (id, head_id as i64, self.ids[x.index()].unwrap()),
                )?;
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
                state.add(
                    "BinaryForm",
                    (
                        id,
                        head_id as i64,
                        self.ids[x.index()].unwrap(),
                        self.ids[y.index()].unwrap(),
                    ),
                )?;
            }
            _ => {}
        }
        if matches!(g.ty(n), Type::Float | Type::Color) {
            state.add("FloatOrColor", (id,))?;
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
    fn classes(&mut self, eg: &EGraph, g: &Graph) -> HashMap<Value, Vec<Node>> {
        let nodes: Vec<_> = g.nodes().collect();
        let mut classes = HashMap::<Value, Vec<Node>>::new();
        eg.function_entries("witness", |row| {
            let index = eg.value_to_base::<i64>(row.inputs[0]) as usize;
            self.ids[index] = Some(row.output);
            classes.entry(row.output).or_default().push(nodes[index]);
        })
        .expect("witness table");
        for members in classes.values_mut() {
            members.sort_unstable();
        }
        classes
    }

    /// Price concrete, typed witnesses rather than unrestricted syntax trees.
    /// Structural operands include binder dependencies not present in the term encoding.
    fn choose(&mut self, eg: &mut EGraph, g: &Graph) -> Vec<Option<Node>> {
        let classes = self.classes(eg, g);
        let mut chosen = vec![None; g.nodes().len()];
        if classes.values().all(|members| members.len() == 1) {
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

        eg.parse_and_run_program(None, include_str!("extract.egg"))
            .expect("cost schema");
        eg.update(|mut state| {
            for &n in &work {
                self.intern(&mut state, g, n)?;
            }
            for &n in &work {
                let mut args = state.add("Nil", egglog::RawValues(vec![]))?;
                for child in structural_operands(g, n).into_iter().rev() {
                    let id = self.ids[child.index()].expect("structural operand");
                    args = state.add("Cons", (id, args))?;
                }
                let id = self.ids[n.index()].expect("priced witness");
                let weight = super::node_weight(g, n) as i64;
                state.add("Priced", (n.index() as i64, id, args, weight))?;
            }
            Ok(())
        })
        .expect("price witnesses");
        eg.parse_and_run_program(
            None,
            "(run-schedule (saturate (run price)) (run select-best))",
        )
        .expect("minimum additive cost");

        let classes = self.classes(eg, g);
        let mut winners = HashMap::new();
        eg.function_entries("winner", |row| {
            winners.insert(
                row.inputs[0],
                nodes[eg.value_to_base::<i64>(row.output) as usize],
            );
        })
        .expect("minimum witness");
        for (class, members) in classes {
            let winner = winners[&class];
            for n in members {
                assert_eq!(g.ty(n), g.ty(winner));
                if n != winner {
                    chosen[n.index()] = Some(winner);
                }
            }
        }
        chosen
    }

    fn add_pairs(&mut self, eg: &mut EGraph, g: &Graph, pairs: &[(Node, Node)], fuel: &mut usize) {
        eg.update(|mut state| {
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
        })
        .expect("typed equation");
    }
}

pub(super) fn equations(mut g: Graph, root: Node) -> (Graph, Vec<Option<Node>>) {
    let mut eg = EGraph::default();
    eg.parse_and_run_program(None, include_str!("term.egg"))
        .expect("term schema");
    eg.parse_and_run_program(None, include_str!("scope.egg"))
        .expect("scope equations");
    let mut witnesses = Witnesses::default();
    eg.update(|mut state| {
        for n in donder_language::ir::reachable(&g, root) {
            witnesses.intern(&mut state, &g, n)?;
        }
        Ok(())
    })
    .expect("intern typed scope");
    let mut fuel = LIMIT;
    let max_nodes = g.nodes().len().saturating_add(8 * LIMIT);
    let (mut nodes, users) = affine::regions(&g, root);
    nodes.sort_by_key(|&n| std::cmp::Reverse((g.domain(n).per_pixel(), !g.loops_of(n).is_empty())));
    let mut pairs = Vec::new();
    rules::seed(&mut g, &nodes, &mut pairs, fuel);
    affine::alternatives(&mut g, &nodes, users, &mut pairs, fuel);
    witnesses.add_pairs(&mut eg, &g, &pairs, &mut fuel);

    for _ in 0..ROUNDS {
        eg.parse_and_run_program(None, "(run-schedule (run shapes) (run))")
            .expect("scope saturation");
        let classes = witnesses.classes(&eg, &g);
        if fuel == 0 || g.nodes().len() >= max_nodes {
            break;
        }
        pairs.clear();
        for &(name, kind, guard) in rules::PROPOSALS {
            // The declarative matcher supplies equivalence classes, not a
            // single syntax tree. Bound Rust premise work as before.
            let mut matches = Vec::new();
            eg.constructor_enodes(name, |row| {
                let root = classes[&row.children[0]][0];
                let (operands, head) = if kind == rules::MatchKind::Headed {
                    let (head, operands) = row.children[1..].split_last().unwrap();
                    (
                        operands,
                        Some(witnesses.heads[eg.value_to_base::<i64>(*head) as usize]),
                    )
                } else {
                    (&row.children[1..], None)
                };
                let operands: Vec<_> = operands.iter().map(|id| &classes[id]).collect();
                let variants = if kind == rules::MatchKind::Guarded {
                    operands
                        .iter()
                        .fold(1, |count, values| (count * values.len().min(4)).min(16))
                } else {
                    1
                };
                for mut index in 0..variants {
                    let args = operands
                        .iter()
                        .map(|values| {
                            let count = values.len().min(4);
                            let value = values[index % count];
                            index /= count;
                            value
                        })
                        .collect::<Vec<_>>();
                    matches.push((root, head, args));
                }
            })
            .expect("guarded matches");
            matches.sort_unstable();
            matches.dedup();
            for (root, head, args) in matches {
                if pairs.len() >= fuel || g.nodes().len() >= max_nodes {
                    break;
                }
                if let Some(n) = guard(&mut g, root, &args, head) {
                    if root != n
                        && witnesses.ids.get(n.index()).copied().flatten()
                            != witnesses.ids[root.index()]
                    {
                        pairs.push((root, n));
                    }
                }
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
