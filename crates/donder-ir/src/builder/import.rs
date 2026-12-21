//! Import a library once, preserving its DAG and freshening every local
//! identity. Assets and playback roots are supplied by the enclosing show.
use super::{Builder, Definitions, Error};
use crate::{Domain, EnumId, ExprId, Literal, Op, Type};
use std::collections::BTreeSet;

fn portable(domain: &Domain) -> bool {
    match domain {
        Domain::Target(_) => false,
        Domain::Product(a, b) => portable(a) && portable(b),
        _ => true,
    }
}
fn translate(t: &Type, enums: &[EnumId]) -> Result<Type, Error> {
    Ok(match t {
        Type::Enum(id) => Type::Enum(enums[id.index]),
        Type::Field(d, item) if portable(d) => {
            Type::Field(d.clone(), Box::new(translate(item, enums)?))
        }
        Type::Opt(t) => Type::Opt(Box::new(translate(t, enums)?)),
        Type::Product(fields) => Type::Product(
            fields
                .iter()
                .map(|t| translate(t, enums))
                .collect::<Result<_, _>>()?,
        ),
        Type::Function(x, y) => Type::Function(
            Box::new(translate(x, enums)?),
            Box::new(translate(y, enums)?),
        ),
        Type::Scalar(_)
        | Type::Pixel
        | Type::Query
        | Type::Unit
        | Type::Resource(_)
        | Type::Text => t.clone(),
        _ => return Err(Error::InvalidType),
    })
}
impl Builder {
    /// Import closed library definitions in root order. Local functions
    /// remain shared. Only reachable expressions are copied.
    pub fn import(&mut self, library: &Definitions) -> Result<Vec<ExprId>, Error> {
        let arena = &library.arena;
        let mut reachable = BTreeSet::new();
        let mut pending = library.roots.clone();
        while let Some(id) = pending.pop() {
            if reachable.insert(id.index) {
                pending.extend(&arena.node(id)?.term.children);
            }
        }
        let mut enums = vec![];
        for options in &arena.enums {
            let fields = options
                .iter()
                .map(|case| {
                    case.iter()
                        .map(|t| translate(t, &enums))
                        .collect::<Result<Vec<_>, _>>()
                })
                .collect::<Result<Vec<_>, _>>()?;
            enums.push(self.enumeration(fields)?);
        }
        let binders = arena
            .binders
            .iter()
            .map(|t| self.binder(translate(t, &enums)?))
            .collect::<Result<Vec<_>, _>>()?;
        let mut resources = std::collections::BTreeMap::new();
        let mut nodes = vec![None; arena.nodes.len()];
        for index in reachable {
            let term = &arena.nodes[index].term;
            let op = match &term.op {
                Op::Var(x) => Op::Var(binders[x.index]),
                Op::Variant(id, k) => Op::Variant(enums[id.index], *k),
                Op::Skip(t) => Op::Skip(translate(t, &enums)?),
                Op::Tabulate(d, _) | Op::Fold(d, ..) | Op::Scan(d, ..) if !portable(d) => {
                    return Err(Error::ForeignId);
                }
                Op::Clip(..) | Op::Layer | Op::Show(_) => return Err(Error::InvalidRoot),
                Op::Literal(Literal::Resource(id)) => {
                    let resource = if let Some(&r) = resources.get(id) {
                        r
                    } else {
                        let r = self.asset(arena.resources[id.index].clone())?;
                        resources.insert(*id, r);
                        r
                    };
                    Op::Literal(Literal::Resource(resource))
                }
                op => op.each_binder(|x| Ok(binders[x.index]))?,
            };
            let args = term
                .children
                .iter()
                .map(|c| nodes[c.index].ok_or(Error::ForeignId))
                .collect::<Result<Vec<_>, _>>()?;
            nodes[index] = Some(self.add(op, args)?);
        }
        library
            .roots
            .iter()
            .map(|id| nodes[id.index].ok_or(Error::ForeignId))
            .collect()
    }
}
