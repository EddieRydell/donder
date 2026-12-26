//! Lightweight environment handle bridge between [`Arena`] and the show `EGraph`
//! (plus test-only `Term` import/export for the legacy `optimize::native` unit tests).
use super::{Arena, EnvId, EnvSpec};
use crate::optimize::native::{self, Term, Ty};
use egglog::prelude::*;
use std::collections::HashMap;

/// Map between `egglog` `Env` handles and [`Arena`] [`EnvId`]s.
#[derive(Default)]
pub(crate) struct EnvBridge {
    #[cfg(test)]
    to_arena: HashMap<Term, EnvId>,
    to_eg: HashMap<EnvId, Term>,
}

impl EnvBridge {
    pub(crate) fn export_env(
        &mut self,
        arena: &Arena,
        env: EnvId,
        db: &mut FullState<'_, '_>,
    ) -> Result<Term, egglog::Error> {
        if let Some(&term) = self.to_eg.get(&env) {
            return Ok(term);
        }
        let spec = arena.env_spec(env);
        let params = match spec {
            EnvSpec::Local { params, .. } | EnvSpec::Interface { params } => params,
        };
        let mut fields = Vec::with_capacity(params.len());
        for p in params.iter() {
            let ty = db.base_to_value(Ty(p.ty.clone()));
            let band = db.base_to_value(p.bounds);
            fields.push(db.add("SlotType", (ty, i64::from(p.domain.bits()), band))?);
        }
        let formals = native::vector(db, fields);
        let term = match *spec {
            EnvSpec::Local { scope, .. } => db.add("Local", (i64::from(scope), formals))?,
            EnvSpec::Interface { .. } => db.add("Interface", (formals,))?,
        };
        self.to_eg.insert(env, term);
        #[cfg(test)]
        self.to_arena.insert(term, env);
        Ok(term)
    }

    #[cfg(test)]
    pub(crate) fn import_env(
        &mut self,
        eg: &egglog::EGraph,
        env: Term,
        arena: &mut Arena,
    ) -> EnvId {
        use super::ParamKey;
        use crate::equations::checked;
        use crate::optimize::native::Band;
        use donder_language::ir::Domain;
        if let Some(&id) = self.to_arena.get(&env) {
            return id;
        }
        let formals = native::terms(eg, "formals", env);
        let params: Box<[ParamKey]> = eg.read(|db| {
            (0..formals.len() as i64)
                .map(|i| {
                    let ty = db
                        .value_to_base::<Ty>(
                            checked(db.lookup("param-type", (env, i)))
                                .unwrap_or_else(|| unreachable!("missing param-type")),
                        )
                        .0;
                    let domain = Domain::from_bits(
                        db.value_to_base::<i64>(
                            checked(db.lookup("param-domain", (env, i)))
                                .unwrap_or_else(|| unreachable!("missing param-domain")),
                        ) as u8,
                    );
                    let bounds = db.value_to_base::<Band>(
                        checked(db.lookup("param-bounds", (env, i)))
                            .unwrap_or_else(|| unreachable!("missing param-bounds")),
                    );
                    ParamKey { ty, domain, bounds }
                })
                .collect()
        });
        let mut local_scope = None;
        eg.read(|db| {
            checked(db.enodes_for_eclass("Local", env, |row| {
                local_scope = Some(db.value_to_base::<i64>(row.children[0]) as u32);
            }))
        });
        let spec = if let Some(scope) = local_scope {
            EnvSpec::Local { scope, params }
        } else {
            EnvSpec::Interface { params }
        };
        let id = arena.intern_env(spec);
        self.to_arena.insert(env, id);
        self.to_eg.insert(id, env);
        id
    }
}

#[cfg(test)]
fn name_to_read_mode(n: native::Name) -> super::ReadMode {
    use donder_language::Edges;
    match n {
        native::Name::Current => super::ReadMode::Current,
        native::Name::Local => super::ReadMode::Local,
        native::Name::Skip => super::ReadMode::Shifted(Edges::Skip),
        native::Name::Extend => super::ReadMode::Shifted(Edges::Extend),
        native::Name::Mirror => super::ReadMode::Shifted(Edges::Mirror),
        _ => unreachable!("invalid read mode {n:?}"),
    }
}

#[cfg(test)]
fn read_mode_to_name(m: super::ReadMode) -> native::Name {
    match m {
        super::ReadMode::Current => native::Name::Current,
        super::ReadMode::Local => native::Name::Local,
        super::ReadMode::Shifted(e) => e.into(),
    }
}

#[cfg(test)]
fn enode_children(eg: &egglog::EGraph, table: &str, eclass: Term) -> Vec<Term> {
    let mut out = None;
    eg.read(|db| {
        crate::equations::checked(db.enodes_for_eclass(table, eclass, |row| {
            out = Some(row.children.to_vec());
        }))
    });
    out.unwrap_or_else(|| unreachable!("missing {table} enode"))
}

#[cfg(test)]
pub(crate) fn import_term(
    eg: &egglog::EGraph,
    root: Term,
    arena: &mut Arena,
    envs: &mut EnvBridge,
    memo: &mut HashMap<Term, super::TermId>,
) -> super::TermId {
    use super::Op;
    use crate::optimize::native::{Datum, Name, form, operands, read, tag};
    use donder_language::{
        Direction,
        ir::{Binary, Context, Quaternary, Reducer, Ternary, Unary},
    };
    if let Some(&id) = memo.get(&root) {
        return id;
    }
    let op = match form(eg, root) {
        Name::Absent => Op::Absent,
        Name::Const => Op::Const(read::<Datum>(eg, "datum", root).0),
        Name::Param => {
            let cs = enode_children(eg, "Param", root);
            let env = envs.import_env(eg, cs[0], arena);
            let slot = eg.value_to_base::<i64>(cs[1]) as u32;
            Op::Param(env, slot)
        }
        Name::Integral => {
            let cs = enode_children(eg, "Integral", root);
            let env = envs.import_env(eg, cs[0], arena);
            let slot = eg.value_to_base::<i64>(cs[1]) as u32;
            Op::Integral(env, slot)
        }
        Name::Context => Op::Context(Context::from(tag(eg, root))),
        Name::Unary => {
            let args = operands(eg, root);
            let a = import_term(eg, args[0], arena, envs, memo);
            Op::Unary(Unary::from(tag(eg, root)), a)
        }
        Name::Binary => {
            let args = operands(eg, root);
            let a = import_term(eg, args[0], arena, envs, memo);
            let b = import_term(eg, args[1], arena, envs, memo);
            Op::Binary(Binary::from(tag(eg, root)), a, b)
        }
        Name::Ternary => {
            let args = operands(eg, root);
            let a = import_term(eg, args[0], arena, envs, memo);
            let b = import_term(eg, args[1], arena, envs, memo);
            let c = import_term(eg, args[2], arena, envs, memo);
            Op::Ternary(Ternary::from(tag(eg, root)), a, b, c)
        }
        Name::Quaternary => {
            let args = operands(eg, root);
            let a = import_term(eg, args[0], arena, envs, memo);
            let b = import_term(eg, args[1], arena, envs, memo);
            let c = import_term(eg, args[2], arena, envs, memo);
            let d = import_term(eg, args[3], arena, envs, memo);
            Op::Quaternary(Quaternary::from(tag(eg, root)), a, b, c, d)
        }
        Name::Choose => {
            let args = operands(eg, root);
            let c = import_term(eg, args[0], arena, envs, memo);
            let a = import_term(eg, args[1], arena, envs, memo);
            let b = import_term(eg, args[2], arena, envs, memo);
            Op::Choose(c, a, b)
        }
        Name::Switch => {
            let args = operands(eg, root);
            let i = import_term(eg, args[0], arena, envs, memo);
            let xs: Box<[super::TermId]> = args[1..]
                .iter()
                .map(|&x| import_term(eg, x, arena, envs, memo))
                .collect();
            Op::Switch(i, xs)
        }
        Name::Items => {
            let args = operands(eg, root);
            let xs: Box<[super::TermId]> = args
                .iter()
                .map(|&x| import_term(eg, x, arena, envs, memo))
                .collect();
            Op::Items(xs)
        }
        Name::Pick => {
            let args = operands(eg, root);
            let i = import_term(eg, args[0], arena, envs, memo);
            let xs: Box<[super::TermId]> = args[1..]
                .iter()
                .map(|&x| import_term(eg, x, arena, envs, memo))
                .collect();
            Op::Pick(i, xs)
        }
        Name::Binder => {
            let cs = enode_children(eg, "Index", root);
            let scope = eg.value_to_base::<i64>(cs[0]) as u32;
            let binder = eg.value_to_base::<i64>(cs[1]) as u32;
            let start = import_term(eg, cs[2], arena, envs, memo);
            let end = import_term(eg, cs[3], arena, envs, memo);
            let shared = eg.value_to_base::<bool>(cs[4]);
            let limit = eg.value_to_base::<i64>(cs[5]) as u32;
            Op::Index {
                scope,
                binder,
                start,
                end,
                shared,
                limit,
            }
        }
        Name::Fold => {
            let args = operands(eg, root);
            let index = import_term(eg, args[0], arena, envs, memo);
            let body = import_term(eg, args[1], arena, envs, memo);
            let filter = import_term(eg, args[2], arena, envs, memo);
            let default = import_term(eg, args[3], arena, envs, memo);
            Op::Fold {
                reducer: Reducer::from(tag(eg, root)),
                index,
                body,
                filter,
                default,
            }
        }
        Name::Read => {
            let cs = enode_children(eg, "Read", root);
            let env = envs.import_env(eg, cs[0], arena);
            let port = eg.value_to_base::<i64>(cs[1]) as u32;
            let mode = name_to_read_mode(Name::at(eg.value_to_base::<i64>(cs[2])));
            let index = import_term(eg, cs[3], arena, envs, memo);
            Op::Read {
                env,
                port,
                mode,
                index,
            }
        }
        Name::Neighbor => {
            let cs = enode_children(eg, "Neighbor", root);
            let env = envs.import_env(eg, cs[0], arena);
            Op::Neighbor(env)
        }
        Name::Scan => {
            let cs = enode_children(eg, "Scan", root);
            let env = envs.import_env(eg, cs[0], arena);
            let port = eg.value_to_base::<i64>(cs[1]) as u32;
            let direction = Direction::from(Name::at(eg.value_to_base::<i64>(cs[2])));
            let decay = import_term(eg, cs[3], arena, envs, memo);
            let body = import_term(eg, cs[4], arena, envs, memo);
            Op::Scan {
                env,
                port,
                direction,
                decay,
                body,
            }
        }
        Name::Tap => {
            let cs = enode_children(eg, "Tap", root);
            let env = envs.import_env(eg, cs[0], arena);
            let port = eg.value_to_base::<i64>(cs[1]) as u32;
            let mode = name_to_read_mode(Name::at(eg.value_to_base::<i64>(cs[2])));
            let index = import_term(eg, cs[3], arena, envs, memo);
            let weight = import_term(eg, cs[4], arena, envs, memo);
            let shift = import_term(eg, cs[5], arena, envs, memo);
            let value = import_term(eg, cs[6], arena, envs, memo);
            Op::Tap {
                env,
                port,
                mode,
                index,
                weight,
                shift,
                value,
            }
        }
        other => unreachable!("unexpected Term form {other:?}"),
    };
    let id = arena.intern(op);
    memo.insert(root, id);
    id
}

#[cfg(test)]
pub(crate) fn export_term(
    arena: &Arena,
    root: super::TermId,
    envs: &mut EnvBridge,
    db: &mut FullState<'_, '_>,
    memo: &mut HashMap<super::TermId, Term>,
) -> Result<Term, egglog::Error> {
    use super::Op;
    use crate::optimize::native::{Datum, code};
    use egglog::sort::VecContainer;
    if let Some(&val) = memo.get(&root) {
        return Ok(val);
    }
    let val = match arena.op(root) {
        Op::Absent => db.add("Absent", egglog::RawValues(vec![]))?,
        Op::Const(c) => {
            let datum = db.base_to_value(Datum(c.clone()));
            db.add("Const", (datum,))?
        }
        Op::Param(env, slot) => {
            let e = envs.export_env(arena, *env, db)?;
            db.add("Param", (e, i64::from(*slot)))?
        }
        Op::Integral(env, slot) => {
            let e = envs.export_env(arena, *env, db)?;
            db.add("Integral", (e, i64::from(*slot)))?
        }
        Op::Context(k) => db.add("Context", (code(*k),))?,
        Op::Unary(k, a) => {
            let ea = export_term(arena, *a, envs, db, memo)?;
            db.add("Unary", (code(*k), ea))?
        }
        Op::Binary(k, a, b) => {
            let ea = export_term(arena, *a, envs, db, memo)?;
            let eb = export_term(arena, *b, envs, db, memo)?;
            db.add("Binary", (code(*k), ea, eb))?
        }
        Op::Ternary(k, a, b, c) => {
            let ea = export_term(arena, *a, envs, db, memo)?;
            let eb = export_term(arena, *b, envs, db, memo)?;
            let ec = export_term(arena, *c, envs, db, memo)?;
            db.add("Ternary", (code(*k), ea, eb, ec))?
        }
        Op::Quaternary(k, a, b, c, d) => {
            let ea = export_term(arena, *a, envs, db, memo)?;
            let eb = export_term(arena, *b, envs, db, memo)?;
            let ec = export_term(arena, *c, envs, db, memo)?;
            let ed = export_term(arena, *d, envs, db, memo)?;
            db.add("Quaternary", (code(*k), ea, eb, ec, ed))?
        }
        Op::Choose(c, a, b) => {
            let ec = export_term(arena, *c, envs, db, memo)?;
            let ea = export_term(arena, *a, envs, db, memo)?;
            let eb = export_term(arena, *b, envs, db, memo)?;
            db.add("Choose", (ec, ea, eb))?
        }
        Op::Switch(i, xs) => {
            let ei = export_term(arena, *i, envs, db, memo)?;
            let mut exs = Vec::with_capacity(xs.len());
            for &x in xs.iter() {
                exs.push(export_term(arena, x, envs, db, memo)?);
            }
            let vec = db.container_to_value(VecContainer {
                do_rebuild: true,
                data: exs,
            });
            db.add("Switch", (ei, vec))?
        }
        Op::Items(xs) => {
            let mut exs = Vec::with_capacity(xs.len());
            for &x in xs.iter() {
                exs.push(export_term(arena, x, envs, db, memo)?);
            }
            let vec = db.container_to_value(VecContainer {
                do_rebuild: true,
                data: exs,
            });
            db.add("Items", (vec,))?
        }
        Op::Pick(i, xs) => {
            let ei = export_term(arena, *i, envs, db, memo)?;
            let mut exs = Vec::with_capacity(xs.len());
            for &x in xs.iter() {
                exs.push(export_term(arena, x, envs, db, memo)?);
            }
            let vec = db.container_to_value(VecContainer {
                do_rebuild: true,
                data: exs,
            });
            db.add("Pick", (ei, vec))?
        }
        Op::Index {
            scope,
            binder,
            start,
            end,
            shared,
            limit,
        } => {
            let es = export_term(arena, *start, envs, db, memo)?;
            let ee = export_term(arena, *end, envs, db, memo)?;
            db.add(
                "Index",
                (
                    i64::from(*scope),
                    i64::from(*binder),
                    es,
                    ee,
                    *shared,
                    i64::from(*limit),
                ),
            )?
        }
        Op::Fold {
            reducer,
            index,
            body,
            filter,
            default,
        } => {
            let ej = export_term(arena, *index, envs, db, memo)?;
            let eb = export_term(arena, *body, envs, db, memo)?;
            let ef = export_term(arena, *filter, envs, db, memo)?;
            let ed = export_term(arena, *default, envs, db, memo)?;
            db.add("Fold", (code(*reducer), ej, eb, ef, ed))?
        }
        Op::Read {
            env,
            port,
            mode,
            index,
        } => {
            let e = envs.export_env(arena, *env, db)?;
            let ei = export_term(arena, *index, envs, db, memo)?;
            db.add(
                "Read",
                (e, i64::from(*port), code(read_mode_to_name(*mode)), ei),
            )?
        }
        Op::Neighbor(env) => {
            let e = envs.export_env(arena, *env, db)?;
            db.add("Neighbor", (e,))?
        }
        Op::Scan {
            env,
            port,
            direction,
            decay,
            body,
        } => {
            let e = envs.export_env(arena, *env, db)?;
            let ed = export_term(arena, *decay, envs, db, memo)?;
            let eb = export_term(arena, *body, envs, db, memo)?;
            db.add("Scan", (e, i64::from(*port), code(*direction), ed, eb))?
        }
        Op::Tap {
            env,
            port,
            mode,
            index,
            weight,
            shift,
            value,
        } => {
            let e = envs.export_env(arena, *env, db)?;
            let ei = export_term(arena, *index, envs, db, memo)?;
            let ew = export_term(arena, *weight, envs, db, memo)?;
            let es = export_term(arena, *shift, envs, db, memo)?;
            let ev = export_term(arena, *value, envs, db, memo)?;
            db.add(
                "Tap",
                (
                    e,
                    i64::from(*port),
                    code(read_mode_to_name(*mode)),
                    ei,
                    ew,
                    es,
                    ev,
                ),
            )?
        }
    };
    memo.insert(root, val);
    Ok(val)
}
