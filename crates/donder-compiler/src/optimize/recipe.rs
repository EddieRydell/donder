//! Reify egglog recipes through the same typed constructors as lowering.
use super::rules;
use crate::{equations, semantics::Graph, show::Head};
use donder_language::ir::{Binary, Node, Unary};
use donder_language::values::Type;
use egglog::{EGraph, Value};
use indexmap::IndexSet;
use std::collections::HashMap;

#[derive(Clone, Copy)]
enum Form {
    Ref,
    One,
    Unary,
    Binary,
    Choose,
    Fixed(Binary),
    IntegerPower,
    RequireFinite,
    Scale,
    DropZero,
    Tail,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Recipe {
    Ref(Node),
    One,
    Unary(Unary, Box<Recipe>),
    Binary(Binary, Box<[Recipe; 2]>),
    Choose(Box<[Recipe; 3]>),
    IntegerPower(Box<Recipe>, u32),
    RequireFinite(Box<Recipe>),
    Scale(Box<[Recipe; 2]>),
    DropZero(Box<Recipe>, Node),
    Tail(Binary, [Node; 4]),
}

impl Recipe {
    pub(super) fn build(&self, g: &mut Graph) -> Option<Node> {
        Some(match self {
            Self::Ref(n) => *n,
            Self::One => g.float(1.0),
            Self::Unary(op, a) => {
                let a = a.build(g)?;
                g.unary(*op, a)
            }
            Self::Binary(op, args) => {
                let a = args[0].build(g)?;
                let b = args[1].build(g)?;
                g.binary(*op, a, b)
            }
            Self::Choose(args) => {
                let c = args[0].build(g)?;
                let a = args[1].build(g)?;
                let b = args[2].build(g)?;
                g.select(c, a, b)
            }
            Self::IntegerPower(base, k) => {
                let base = base.build(g)?;
                rules::power(g, base, *k)
            }
            Self::RequireFinite(recipe) => {
                let n = recipe.build(g)?;
                return g.annotation(n).is_finite().then_some(n);
            }
            Self::Scale(args) => {
                let mut common = args[0].build(g)?;
                let mut factor = args[1].build(g)?;
                if g.ty(common) == &Type::Float && g.ty(factor) == &Type::Color {
                    std::mem::swap(&mut common, &mut factor);
                }
                g.binary(Binary::Multiply, common, factor)
            }
            Self::DropZero(value, zero) => {
                let value = value.build(g)?;
                return rules::defined(g, *zero, value).then_some(value);
            }
            Self::Tail(side, [value, bound, outside, inside]) => {
                return (rules::at_edge(g, *inside, *value, *side, *bound, 4) == Some(*outside))
                    .then_some(*inside);
            }
        })
    }
}

pub(super) fn proposals(
    eg: &EGraph,
    classes: &HashMap<Value, Node>,
    nodes: &[Node],
    heads: &IndexSet<Head>,
) -> Vec<(i64, Node, Recipe)> {
    let mut offers = Vec::new();
    equations::checked(eg.constructor_enodes("Rewrite", |row| {
        let [root, recipe, priority] = *row.children else {
            unreachable!("rewrite columns")
        };
        offers.push((eg.value_to_base::<i64>(priority), classes[&root], recipe));
    }));
    if offers.is_empty() {
        return Vec::new();
    }

    let mut recipes = HashMap::new();
    for (name, form) in [
        ("Ref", Form::Ref),
        ("One", Form::One),
        ("DoUnary", Form::Unary),
        ("DoBinary", Form::Binary),
        ("Choose", Form::Choose),
        ("Plus", Form::Fixed(Binary::Add)),
        ("Minus", Form::Fixed(Binary::Subtract)),
        ("Times", Form::Fixed(Binary::Multiply)),
        ("Gradient", Form::Fixed(Binary::GradientSample)),
        ("IntegerPower", Form::IntegerPower),
        ("RequireFinite", Form::RequireFinite),
        ("ScaleValue", Form::Scale),
        ("DropZero", Form::DropZero),
        ("CheckTail", Form::Tail),
    ] {
        equations::checked(eg.constructor_enodes(name, |row| {
            recipes.insert(row.eclass, (form, Box::from(row.children)));
        }));
    }
    let decoder = Decoder {
        eg,
        classes,
        nodes,
        heads,
        recipes,
    };
    let mut proposals = offers
        .into_iter()
        .map(|(priority, root, recipe)| (priority, root, decoder.decode(recipe)))
        .collect::<Vec<_>>();
    proposals.sort_unstable();
    proposals.dedup();
    proposals
}

struct Decoder<'a> {
    eg: &'a EGraph,
    classes: &'a HashMap<Value, Node>,
    nodes: &'a [Node],
    heads: &'a IndexSet<Head>,
    recipes: HashMap<Value, (Form, Box<[Value]>)>,
}

impl Decoder<'_> {
    fn decode(&self, id: Value) -> Recipe {
        let (form, args) = &self.recipes[&id];
        let index = |i: usize| self.eg.value_to_base::<i64>(args[i]) as usize;
        let node = |i: usize| self.classes[&args[i]];
        let recipe = |i: usize| self.decode(args[i]);
        match form {
            Form::Ref => Recipe::Ref(node(0)),
            Form::One => Recipe::One,
            Form::Unary => {
                let Head::Unary(op) = self.heads[index(0)] else {
                    unreachable!("unary recipe")
                };
                Recipe::Unary(op, Box::new(recipe(1)))
            }
            Form::Binary => {
                let Head::Binary(op) = self.heads[index(0)] else {
                    unreachable!("binary recipe")
                };
                Recipe::Binary(op, Box::new([recipe(1), recipe(2)]))
            }
            Form::Choose => Recipe::Choose(Box::new([recipe(0), recipe(1), recipe(2)])),
            Form::Fixed(op) => Recipe::Binary(*op, Box::new([recipe(0), recipe(1)])),
            Form::IntegerPower => Recipe::IntegerPower(Box::new(recipe(0)), index(1) as u32),
            Form::RequireFinite => Recipe::RequireFinite(Box::new(recipe(0))),
            Form::Scale => Recipe::Scale(Box::new([recipe(0), recipe(1)])),
            Form::DropZero => Recipe::DropZero(Box::new(recipe(0)), self.nodes[index(1)]),
            Form::Tail => {
                let side = if self.eg.value_to_base::<bool>(args[0]) {
                    Binary::Less
                } else {
                    Binary::Greater
                };
                Recipe::Tail(side, [node(1), node(2), node(3), node(4)])
            }
        }
    }
}
