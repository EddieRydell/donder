//! Logical shapes contain no locations. A variable can acquire an array
//! extent only from its own binding. Loop backedges and joins must preserve
//! the complete shape, including the lower bound of each embedded row.
use super::{Graph, literal};
use donder_ir::{Definitions, Domain, Op, Type};
use donder_machine::Row;
use donder_values::{Kind, Scalar};
use egg::Id;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub(crate) enum Shape {
    Scalar(Kind),
    Row(Row),
    Product(Vec<Shape>),
    Procedure(Kind, Kind),
    Deferred,
}

impl Shape {
    fn wrap(inner: Shape) -> Self {
        Self::Product(vec![inner, Self::Scalar(Kind::Bool)])
    }
    // A concrete sum carries a separate presence flag for each payload.
    fn template(ty: &Type, defs: &Definitions) -> Option<Self> {
        let int = Self::Scalar(Kind::Int);
        Some(match ty {
            Type::Unit | Type::Query => Self::Product(vec![]),
            Type::Pixel | Type::Resource(_) => int,
            Type::Scalar(k) => Self::Scalar(*k),
            Type::Text => Self::Product(vec![int; donder_values::TEXT_LIMIT + 1]),
            Type::Product(fields) => Self::Product(
                fields
                    .iter()
                    .map(|t| Self::template(t, defs))
                    .collect::<Option<_>>()?,
            ),
            Type::Opt(t) => Self::wrap(Self::template(t, defs)?),
            Type::Enum(id) => Self::Product(
                defs.variants(*id)?
                    .iter()
                    .map(|fields| {
                        Self::template(&Type::Product(fields.clone()), defs).map(Self::wrap)
                    })
                    .collect::<Option<_>>()?,
            ),
            Type::Field(Domain::Layout, t)
                if matches!(**t, Type::Scalar(_)) && !defs.pixels().is_empty() =>
            {
                let Type::Scalar(kind) = **t else {
                    unreachable!()
                };
                Self::Row(Row {
                    lo: 0,
                    hi: defs.pixels().len() as i32,
                    kind,
                })
            }
            Type::Field(Domain::Range, t) if matches!(**t, Type::Scalar(_)) => Self::Deferred,
            _ => return None,
        })
    }
    pub(crate) fn row(&self) -> Option<Row> {
        if let Self::Row(r) = self {
            Some(*r)
        } else {
            None
        }
    }
}

pub(super) type Shapes = BTreeMap<Id, Shape>;

// Partial shapes contain a hole for each row. A join, projection or
// parameter passing operation identifies the corresponding holes in its
// operands, even if a particular constructor supplies no payload.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Path(Id, Vec<usize>);
impl Path {
    fn part(&self, i: usize) -> Self {
        let mut p = self.clone();
        p.1.push(i);
        p
    }
    fn get<'a>(&self, templates: &'a Shapes) -> Option<&'a Shape> {
        let mut s = templates.get(&self.0)?;
        for &i in &self.1 {
            let Shape::Product(parts) = s else {
                return None;
            };
            s = parts.get(i)?;
        }
        Some(s)
    }
}

type Links = BTreeMap<Path, Vec<Path>>;

fn link(templates: &Shapes, links: &mut Links, p: Path, q: Path) {
    match (p.get(templates), q.get(templates)) {
        (Some(Shape::Deferred), Some(Shape::Deferred)) => {
            links.entry(p.clone()).or_default().push(q.clone());
            links.entry(q).or_default().push(p);
        }
        (Some(Shape::Product(parts)), Some(Shape::Product(_))) => {
            for i in 0..parts.len() {
                link(templates, links, p.part(i), q.part(i))
            }
        }
        _ => {}
    }
}

fn fill(s: &mut Shape, p: Path, rows: &BTreeMap<Path, Row>) -> bool {
    match s {
        Shape::Deferred => {
            let Some(&r) = rows.get(&p) else { return false };
            *s = Shape::Row(r);
            true
        }
        Shape::Product(parts) => parts
            .iter_mut()
            .enumerate()
            .all(|(i, item)| fill(item, p.part(i), rows)),
        _ => true,
    }
}

pub(super) fn infer(graph: &Graph, sorts: &BTreeMap<Id, Type>, defs: &Definitions) -> Shapes {
    let root = |id| Path(id, vec![]);
    let mut shapes = Shapes::new();
    let mut bindings = BTreeMap::new();
    let mut given = BTreeMap::new();
    for class in graph.classes() {
        let id = class.id;
        if let Some(s) = Shape::template(&sorts[&id], defs) {
            shapes.insert(id, s);
        }
        for n in &class.nodes {
            let t = n.term();
            let c = &t.children;
            match t.op {
                Op::Fold(_, a, _) | Op::Scan(_, a, _) => {
                    bindings.insert(a, root(c[c.len() - 2]));
                }
                Op::Let(x) => {
                    bindings.insert(x, root(c[0]));
                }
                Op::CaseOpt(x) => {
                    bindings.insert(x, root(c[0]).part(0));
                }
                Op::Tabulate(Domain::Range, _) => {
                    if let Type::Field(_, item) = &sorts[&id]
                        && let Type::Scalar(kind) = **item
                        && let Some(Scalar::Int(lo)) = literal(graph, c[0])
                        && let Some(Scalar::Int(hi)) = literal(graph, c[1])
                        && hi > lo
                    {
                        given.insert(root(id), Row { lo, hi, kind });
                    }
                }
                _ => {}
            }
        }
    }
    let mut links = Links::new();
    let mut connect = |p, q| link(&shapes, &mut links, p, q);
    for class in graph.classes() {
        let p = root(class.id);
        for n in &class.nodes {
            let t = n.term();
            let c = &t.children;
            match t.op {
                Op::Tuple | Op::Variant(..) => {
                    let dest = if let Op::Variant(_, tag) = t.op {
                        p.part(tag).part(0)
                    } else {
                        p.clone()
                    };
                    for (j, &arg) in c.iter().enumerate() {
                        connect(dest.part(j), root(arg))
                    }
                }
                Op::Project(j) | Op::Payload(j) => connect(p.clone(), root(c[0]).part(j)),
                Op::Keep => connect(p.part(0), root(c[0])),
                Op::Fold(..) | Op::Scan(..) => {
                    let z = root(c[c.len() - 2]);
                    connect(z.clone(), root(c[c.len() - 1]));
                    if matches!(t.op, Op::Fold(..)) {
                        connect(p.clone(), z)
                    }
                }
                Op::At => {
                    for producer in &graph[c[0]].nodes {
                        let source = producer.term();
                        if matches!(source.op, Op::Scan(..)) {
                            connect(p.clone(), root(source.children[source.children.len() - 2]))
                        }
                    }
                }
                Op::If | Op::CaseOpt(_) => {
                    connect(p.clone(), root(c[1]));
                    connect(p.clone(), root(c[2]))
                }
                Op::Let(_) => connect(p.clone(), root(c[1])),
                Op::Var(x) => {
                    if let Some(q) = bindings.get(&x) {
                        connect(p.clone(), q.clone())
                    }
                }
                _ => {}
            }
        }
    }
    // Only a unique, known extent can justify storage for a component.
    let mut resolved = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for (p, &r) in &given {
        if !seen.insert(p.clone()) {
            continue;
        }
        let mut component = vec![p.clone()];
        let mut i = 0;
        while i < component.len() {
            if let Some(next) = links.get(&component[i]) {
                let extra = next.iter().filter(|q| seen.insert((*q).clone())).cloned();
                component.extend(extra);
            }
            i += 1;
        }
        if component
            .iter()
            .all(|q| given.get(q).is_none_or(|other| *other == r))
        {
            resolved.extend(component.into_iter().map(|q| (q, r)));
        }
    }
    shapes.retain(|&id, s| fill(s, root(id), &resolved));
    shapes
}
