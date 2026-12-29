//! Port compaction, black substitution, exclusive-producer fusion, and static
//! color observation directly over [`crate::store::TermStore`].
use super::{BoundCall, collect_reachable_roots, freeze::settle_bound, normalize_with_ctx};
use crate::{
    optimize::{Band, Name},
    store::{EnvSpec, TermStore, eval::TheoryEvaluator},
};
use donder_esat::{
    engine::{
        Env, ShapeEnode, Term, TermEnode, binary_range_impl, context_bounds_impl, expand_term_list,
        expand_term_list_readonly, ternary_range_impl, unary_range_impl,
    },
    runtime::Applied,
};
use donder_language::{
    ir::{Constant, Domain, Reducer},
    values::{Color, Type, Value},
};
use std::collections::HashMap;

fn port_sites(store: &TermStore, root: Applied<Term>, arity: u32) -> Vec<Vec<Term>> {
    let mut sites: Vec<Vec<Term>> = vec![Vec::new(); arity as usize];
    for r in collect_reachable_roots(store, root) {
        let port = match store.shape_enode_by_root(r) {
            Some(ShapeEnode {
                node: TermEnode::Read(_, port, ..) | TermEnode::Scan(_, port, ..),
                ..
            }) => Some(port as usize),
            _ => None,
        };
        if let Some(p) = port
            && let Some(slot) = sites.get_mut(p)
        {
            slot.push(r);
        }
    }
    sites
}

pub(crate) fn direct_port(store: &TermStore, root: Applied<Term>) -> Option<usize> {
    match store.shape_enode(root) {
        Some(ShapeEnode {
            node: TermEnode::Read(_, port, Name::Current, _),
            ..
        }) => Some(port as usize),
        _ => None,
    }
}

fn inlineable(store: &TermStore, root: Applied<Term>, arity: u32, port: u32) -> bool {
    let sites = port_sites(store, root, arity);
    let Some(list) = sites.get(port as usize) else {
        return false;
    };
    list.len() == 1 && direct_port(store, Applied::closed(list[0])) == Some(port as usize)
}

fn replace_neighbor(
    store: &mut TermStore,
    t: Applied<Term>,
    target_env: Env,
    replacement: Applied<Term>,
    memo: &mut HashMap<Applied<Term>, Applied<Term>>,
) -> Applied<Term> {
    let ct = store.find(t);
    if let Some(&mapped) = memo.get(&ct) {
        return mapped;
    }
    let Some(node) = store.enode_mut(ct) else {
        return ct;
    };
    let out = match node {
        TermEnode::Neighbor(e) if e == target_env => replacement,
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => ct,
        TermEnode::Unary(k, a) => {
            let na = replace_neighbor(store, a, target_env, replacement, memo);
            if na == store.find(a) {
                ct
            } else {
                store.theory.make_unary(k, na)
            }
        }
        TermEnode::Binary(k, a, b) => {
            let na = replace_neighbor(store, a, target_env, replacement, memo);
            let nb = replace_neighbor(store, b, target_env, replacement, memo);
            if na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_binary(k, na, nb)
            }
        }
        TermEnode::Ternary(k, a, b, c) => {
            let na = replace_neighbor(store, a, target_env, replacement, memo);
            let nb = replace_neighbor(store, b, target_env, replacement, memo);
            let nc = replace_neighbor(store, c, target_env, replacement, memo);
            if na == store.find(a) && nb == store.find(b) && nc == store.find(c) {
                ct
            } else {
                store.theory.make_ternary(k, na, nb, nc)
            }
        }
        TermEnode::Quaternary(k, a, b, c, d) => {
            let na = replace_neighbor(store, a, target_env, replacement, memo);
            let nb = replace_neighbor(store, b, target_env, replacement, memo);
            let nc = replace_neighbor(store, c, target_env, replacement, memo);
            let nd = replace_neighbor(store, d, target_env, replacement, memo);
            if na == store.find(a)
                && nb == store.find(b)
                && nc == store.find(c)
                && nd == store.find(d)
            {
                ct
            } else {
                store.theory.make_quaternary(k, na, nb, nc, nd)
            }
        }
        TermEnode::Choose(c, a, b) => {
            let nc = replace_neighbor(store, c, target_env, replacement, memo);
            let na = replace_neighbor(store, a, target_env, replacement, memo);
            let nb = replace_neighbor(store, b, target_env, replacement, memo);
            if nc == store.find(c) && na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_choose(nc, na, nb)
            }
        }
        TermEnode::Switch(i, xs) => {
            let ni = replace_neighbor(store, i, target_env, replacement, memo);
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| replace_neighbor(store, x, target_env, replacement, memo))
                .collect();
            if ni == store.find(i)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_switch(ni, &nxs)
            }
        }
        TermEnode::Items(xs) => {
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| replace_neighbor(store, x, target_env, replacement, memo))
                .collect();
            if nxs
                .iter()
                .zip(elems.iter())
                .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_items(&nxs)
            }
        }
        TermEnode::Pick(i, xs) => {
            let ni = replace_neighbor(store, i, target_env, replacement, memo);
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| replace_neighbor(store, x, target_env, replacement, memo))
                .collect();
            if ni == store.find(i)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_pick(ni, &nxs)
            }
        }
        TermEnode::Index(s, start, end, shared, _limit) => {
            let ns = replace_neighbor(store, start, target_env, replacement, memo);
            let ne = replace_neighbor(store, end, target_env, replacement, memo);
            if ns == store.find(start) && ne == store.find(end) {
                ct
            } else {
                let cap = store.index_capacity(ct);
                store.theory.make_index(s, ns, ne, shared, i64::from(cap))
            }
        }
        TermEnode::Fold(op, s, j, body, filter, default) => {
            let nj = replace_neighbor(store, j, target_env, replacement, memo);
            let nb = replace_neighbor(store, body, target_env, replacement, memo);
            let nf = replace_neighbor(store, filter, target_env, replacement, memo);
            let nd = replace_neighbor(store, default, target_env, replacement, memo);
            if nj == store.find(j)
                && nb == store.find(body)
                && nf == store.find(filter)
                && nd == store.find(default)
            {
                ct
            } else {
                store.make_fold(Reducer::from(op), s, nj, nb, nf, nd)
            }
        }
        TermEnode::Read(e, port, mode, index) => {
            let ni = replace_neighbor(store, index, target_env, replacement, memo);
            if ni == store.find(index) {
                ct
            } else {
                store.theory.make_read(e, port, mode, ni)
            }
        }
        TermEnode::Scan(e, port, dir, decay, body) => {
            let nd = replace_neighbor(store, decay, target_env, replacement, memo);
            let nb = replace_neighbor(store, body, target_env, replacement, memo);
            if nd == store.find(decay) && nb == store.find(body) {
                ct
            } else {
                store.theory.make_scan(e, port, dir, nd, nb)
            }
        }
        _ => ct,
    };
    memo.insert(ct, out);
    out
}

#[allow(clippy::too_many_arguments)]
fn wire_rec(
    store: &mut TermStore,
    t: Applied<Term>,
    dest_env: Env,
    base: u32,
    ports: &[i32],
    source: Applied<Term>,
    frame: &[Constant],
    memo: &mut HashMap<Applied<Term>, Applied<Term>>,
) -> Applied<Term> {
    let ct = store.find(t);
    if let Some(&mapped) = memo.get(&ct) {
        return mapped;
    }
    let Some(node) = store.enode_mut(ct) else {
        return ct;
    };
    let black = store.theory.global_black();
    let out = match node {
        TermEnode::Absent() | TermEnode::Const(_) | TermEnode::Context(_) => ct,
        TermEnode::Integral(e, i) => store.theory.make_integral(e, i),
        TermEnode::Param(e, i) => {
            let pk = store.param_key(e, i as u32);
            if source == black && pk.domain == Domain::PARAM && pk.ty == Type::Int {
                store.make_const(&frame[i as usize])
            } else {
                store.theory.make_param(dest_env, i + i64::from(base))
            }
        }
        TermEnode::Neighbor(_) => store.theory.make_neighbor(dest_env),
        TermEnode::Read(_, port, mode, index) => {
            let ni = wire_rec(store, index, dest_env, base, ports, source, frame, memo);
            let mapped_port = ports[port as usize];
            if mapped_port >= 0 {
                store
                    .theory
                    .make_read(dest_env, i64::from(mapped_port), mode, ni)
            } else {
                source
            }
        }
        TermEnode::Scan(_, port, dir, decay, body) => {
            let nd = wire_rec(store, decay, dest_env, base, ports, source, frame, memo);
            let nb = wire_rec(store, body, dest_env, base, ports, source, frame, memo);
            let mapped_port = ports[port as usize];
            if mapped_port >= 0 {
                store
                    .theory
                    .make_scan(dest_env, i64::from(mapped_port), dir, nd, nb)
            } else {
                store.canonicalize();
                let mut sub_memo = HashMap::new();
                let y = replace_neighbor(store, nb, dest_env, black, &mut sub_memo);
                let prod = store.theory.make_binary(Name::Multiply, black, nd);
                store.theory.make_binary(Name::Add, prod, y)
            }
        }
        TermEnode::Index(s, start, end, shared, limit) => {
            let ns = wire_rec(store, start, dest_env, base, ports, source, frame, memo);
            let ne = wire_rec(store, end, dest_env, base, ports, source, frame, memo);
            let cap = if ns == store.find(start) && ne == store.find(end) {
                limit
            } else {
                i64::from(store.index_capacity(ct))
            };
            if ns == store.find(start) && ne == store.find(end) {
                ct
            } else {
                store.theory.make_index(s, ns, ne, shared, cap)
            }
        }
        TermEnode::Unary(k, a) => {
            let na = wire_rec(store, a, dest_env, base, ports, source, frame, memo);
            if na == store.find(a) {
                ct
            } else {
                store.theory.make_unary(k, na)
            }
        }
        TermEnode::Binary(k, a, b) => {
            let na = wire_rec(store, a, dest_env, base, ports, source, frame, memo);
            let nb = wire_rec(store, b, dest_env, base, ports, source, frame, memo);
            if na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_binary(k, na, nb)
            }
        }
        TermEnode::Ternary(k, a, b, c) => {
            let na = wire_rec(store, a, dest_env, base, ports, source, frame, memo);
            let nb = wire_rec(store, b, dest_env, base, ports, source, frame, memo);
            let nc = wire_rec(store, c, dest_env, base, ports, source, frame, memo);
            if na == store.find(a) && nb == store.find(b) && nc == store.find(c) {
                ct
            } else {
                store.theory.make_ternary(k, na, nb, nc)
            }
        }
        TermEnode::Quaternary(k, a, b, c, d) => {
            let na = wire_rec(store, a, dest_env, base, ports, source, frame, memo);
            let nb = wire_rec(store, b, dest_env, base, ports, source, frame, memo);
            let nc = wire_rec(store, c, dest_env, base, ports, source, frame, memo);
            let nd = wire_rec(store, d, dest_env, base, ports, source, frame, memo);
            if na == store.find(a)
                && nb == store.find(b)
                && nc == store.find(c)
                && nd == store.find(d)
            {
                ct
            } else {
                store.theory.make_quaternary(k, na, nb, nc, nd)
            }
        }
        TermEnode::Choose(c, a, b) => {
            let nc = wire_rec(store, c, dest_env, base, ports, source, frame, memo);
            let na = wire_rec(store, a, dest_env, base, ports, source, frame, memo);
            let nb = wire_rec(store, b, dest_env, base, ports, source, frame, memo);
            if nc == store.find(c) && na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_choose(nc, na, nb)
            }
        }
        TermEnode::Switch(i, xs) => {
            let ni = wire_rec(store, i, dest_env, base, ports, source, frame, memo);
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| wire_rec(store, x, dest_env, base, ports, source, frame, memo))
                .collect();
            if ni == store.find(i)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_switch(ni, &nxs)
            }
        }
        TermEnode::Items(xs) => {
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| wire_rec(store, x, dest_env, base, ports, source, frame, memo))
                .collect();
            if nxs
                .iter()
                .zip(elems.iter())
                .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_items(&nxs)
            }
        }
        TermEnode::Pick(i, xs) => {
            let ni = wire_rec(store, i, dest_env, base, ports, source, frame, memo);
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| wire_rec(store, x, dest_env, base, ports, source, frame, memo))
                .collect();
            if ni == store.find(i)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_pick(ni, &nxs)
            }
        }
        TermEnode::Fold(op, s, j, body, filter, default) => {
            let nj = wire_rec(store, j, dest_env, base, ports, source, frame, memo);
            let nb = wire_rec(store, body, dest_env, base, ports, source, frame, memo);
            let nf = wire_rec(store, filter, dest_env, base, ports, source, frame, memo);
            let nd = wire_rec(store, default, dest_env, base, ports, source, frame, memo);
            if nj == store.find(j)
                && nb == store.find(body)
                && nf == store.find(filter)
                && nd == store.find(default)
            {
                ct
            } else {
                store.make_fold(Reducer::from(op), s, nj, nb, nf, nd)
            }
        }
        _ => ct,
    };
    memo.insert(ct, out);
    out
}

fn relocated(n: u32, start: i32, omit: i32) -> Vec<i32> {
    (0..n as i32)
        .map(|i| {
            if omit == -1 || i == omit {
                -1
            } else if i < omit {
                start + i
            } else {
                start + i - 1
            }
        })
        .collect()
}

/// Supply black on `port` (or on all ports when `port == -1`).
pub(crate) fn supply_black(store: &mut TermStore, call: &BoundCall, port: i32) -> BoundCall {
    if port == -1 && call.arity == 0 {
        return call.clone();
    }
    let ps = relocated(call.arity, 0, port);
    let black = store.theory.global_black();
    let mut memo = HashMap::new();
    let wired = wire_rec(
        store,
        call.root,
        call.env,
        0,
        &ps,
        black,
        &call.frame,
        &mut memo,
    );
    let ctx_ref = call.ctx.as_deref();
    let norm = normalize_with_ctx(store, wired, ctx_ref);
    let settled = settle_bound(store, norm, call.env, &call.frame, ctx_ref);
    let arity = if port == -1 { 0 } else { call.arity - 1 };
    BoundCall {
        root: settled,
        env: call.env,
        arity,
        frame: call.frame.clone(),
        ctx: call.ctx.clone(),
    }
}

/// Inline `producer` into `consumer`'s single `Current` read at `port`.
pub(crate) fn fuse(
    store: &mut TermStore,
    consumer: &BoundCall,
    port: usize,
    producer: &BoundCall,
) -> Option<BoundCall> {
    if port >= consumer.arity as usize
        || !inlineable(store, consumer.root, consumer.arity, port as u32)
    {
        return None;
    }
    let mut params = Vec::with_capacity(
        store.env_params(consumer.env).len() + store.env_params(producer.env).len(),
    );
    params.extend_from_slice(store.env_params(consumer.env));
    params.extend_from_slice(store.env_params(producer.env));
    let dest_env = store.intern_env(EnvSpec::Interface {
        params: params.into_boxed_slice(),
        curves: Box::new([]),
        gradients: Box::new([]),
    });

    let mut frame = Vec::with_capacity(consumer.frame.len() + producer.frame.len());
    frame.extend_from_slice(&consumer.frame);
    frame.extend_from_slice(&producer.frame);

    let prod_ports = relocated(
        producer.arity,
        (consumer.arity - 1) as i32,
        producer.arity as i32,
    );
    let absent = store.theory.global_none();
    let mut prod_memo = HashMap::new();
    let wired_prod = wire_rec(
        store,
        producer.root,
        dest_env,
        consumer.frame.len() as u32,
        &prod_ports,
        absent,
        &producer.frame,
        &mut prod_memo,
    );

    let cons_ports = relocated(consumer.arity, 0, port as i32);
    let mut cons_memo = HashMap::new();
    let wired_cons = wire_rec(
        store,
        consumer.root,
        dest_env,
        0,
        &cons_ports,
        wired_prod,
        &consumer.frame,
        &mut cons_memo,
    );

    let norm = normalize_with_ctx(store, wired_cons, None);
    let settled = settle_bound(store, norm, dest_env, &frame, None);

    Some(BoundCall {
        root: settled,
        env: dest_env,
        arity: (consumer.arity - 1) + producer.arity,
        frame,
        ctx: None,
    })
}

/// Evaluate `root` under `frame` if it is a closed constant color.
pub(crate) fn observed_color_root(
    store: &TermStore,
    root: Applied<Term>,
    frame: &[Constant],
) -> Option<Color> {
    if !store.is_closed(root) {
        return None;
    }
    let mut eval = TheoryEvaluator::new(store, frame);
    match eval.eval(root)?.value {
        Value::Color(c) => Some(c),
        _ => None,
    }
}

/// Evaluate `call.root` under `call.frame` if it is a closed constant color.
pub(crate) fn observed_color(store: &TermStore, call: &BoundCall) -> Option<Color> {
    observed_color_root(store, call.root, &call.frame)
}

/// Constant color assuming plain `Read` signals produce finite channels.
pub(crate) fn finite_color(store: &TermStore, call: &BoundCall) -> Option<Color> {
    if let Some(c) = observed_color(store, call) {
        return Some(c);
    }
    let mut hypotheses = HashMap::new();
    for r in collect_reachable_roots(store, call.root) {
        if matches!(
            store.shape_enode_by_root(r),
            Some(ShapeEnode {
                node: TermEnode::Read(..),
                ..
            })
        ) {
            hypotheses.insert(r, Band::real());
        }
    }
    let root_r = store.theory.uf.term_.find_root_imm(call.root.id);
    let mut memo = HashMap::new();
    let b = bounds_under_rec(store, root_r, &hypotheses, &mut memo);
    if b.zero_range() && b.is_finite() {
        Some(Color::BLACK)
    } else {
        None
    }
}

fn bounds_under_rec(
    store: &TermStore,
    id: Term,
    hypotheses: &HashMap<Term, Band>,
    memo: &mut HashMap<Term, Band>,
) -> Band {
    let r = store.theory.uf.term_.find_root_imm(id);
    if let Some(&b) = hypotheses.get(&r) {
        return b;
    }
    if let Some(&b) = memo.get(&r) {
        return b;
    }
    let Some(ShapeEnode { node, .. }) = store.shape_enode_by_root(r) else {
        return store.meta_of_root(r).bounds;
    };
    let meta = store.meta_of_root(r);
    let b = match node {
        TermEnode::Const(d) => Band::datum(&store.interner.datum_ref(d).value),
        TermEnode::Param(env, slot) => store.param_key(env, slot as u32).bounds,
        TermEnode::Context(k) => context_bounds_impl(k),
        TermEnode::Absent()
        | TermEnode::Integral(..)
        | TermEnode::Read(..)
        | TermEnode::Scan(..)
        | TermEnode::Neighbor(_)
        | TermEnode::Quaternary(..) => Band::ANY,
        TermEnode::Unary(k, a) => {
            let x = bounds_under_rec(store, a.id, hypotheses, memo);
            unary_range_impl(k, x, meta.ty)
        }
        TermEnode::Binary(k, a, b) => {
            let ar = store.theory.uf.term_.find_root_imm(a.id);
            let br = store.theory.uf.term_.find_root_imm(b.id);
            let x = bounds_under_rec(store, ar, hypotheses, memo);
            let y = bounds_under_rec(store, br, hypotheses, memo);
            let ty_a = store.meta_of_root(ar).ty;
            let mut res = binary_range_impl(k, x, y, ty_a, meta.ty);
            if k == Name::Subtract
                && matches!(
                    store.shape_enode_by_root(br),
                    Some(ShapeEnode {
                        node: TermEnode::Unary(Name::Floor, inner),
                        ..
                    }) if store.theory.uf.term_.find_root_imm(inner.id) == ar
                )
            {
                res = res.intersect(Band::scalar(0.0, 1.0, !x.is_finite()));
            }
            if k == Name::Multiply && ar == br && *store.ty_of_root(ar) != Type::Int {
                let abs = x.abs();
                res = res.intersect(abs.times(abs));
            }
            res
        }
        TermEnode::Ternary(k, a, b, c) => {
            let x = bounds_under_rec(store, a.id, hypotheses, memo);
            let y = bounds_under_rec(store, b.id, hypotheses, memo);
            let z = bounds_under_rec(store, c.id, hypotheses, memo);
            ternary_range_impl(k, x, y, z)
        }
        TermEnode::Choose(_, a, b) => {
            let x = bounds_under_rec(store, a.id, hypotheses, memo);
            let y = bounds_under_rec(store, b.id, hypotheses, memo);
            x.union(y)
        }
        TermEnode::Switch(_, xs) | TermEnode::Pick(_, xs) => {
            let elems =
                expand_term_list_readonly(&store.theory.uf.slots, &store.list_shapes, xs, &[]);
            let Some((&(first, _), rest)) = elems.split_first() else {
                return Band::ANY;
            };
            let init = bounds_under_rec(store, first, hypotheses, memo);
            rest.iter().fold(init, |acc, &(x, _)| {
                acc.union(bounds_under_rec(store, x, hypotheses, memo))
            })
        }
        TermEnode::Items(xs) => {
            let elems =
                expand_term_list_readonly(&store.theory.uf.slots, &store.list_shapes, xs, &[]);
            let Some((&(first, _), rest)) = elems.split_first() else {
                return Band::array(0, Band::ANY);
            };
            let init = bounds_under_rec(store, first, hypotheses, memo);
            let env = rest.iter().fold(init, |acc, &(x, _)| {
                acc.union(bounds_under_rec(store, x, hypotheses, memo))
            });
            Band::array(elems.len(), env)
        }
        TermEnode::Index(_, start, end, _, _) => {
            let lo = bounds_under_rec(store, start.id, hypotheses, memo);
            let hi = bounds_under_rec(store, end.id, hypotheses, memo);
            Band::half_open(lo, hi)
        }
        TermEnode::Fold(op, _, j, body, filter, _) => {
            let jr = store.theory.uf.term_.find_root_imm(j.id);
            let Some(ShapeEnode {
                node: TermEnode::Index(_, start, end, _, _),
                ..
            }) = store.shape_enode_by_root(jr)
            else {
                return Band::ANY;
            };
            let lo = bounds_under_rec(store, start.id, hypotheses, memo);
            let hi = bounds_under_rec(store, end.id, hypotheses, memo);
            let count = Band::cardinality(lo, hi);
            let contribs = if store.is_none_term(filter) {
                count
            } else if op == Name::Sum
                && store.includes_center(j, filter)
                && Band::includes_origin(lo, hi)
            {
                count.zero_to().intersect(count.one_to())
            } else {
                count.zero_to()
            };
            let x = bounds_under_rec(store, body.id, hypotheses, memo);
            let body_ty = store.ty_of_root(body.id);
            match Reducer::from(op) {
                Reducer::Sum if *body_ty == Type::Int && x.is_finite() => x.times(contribs).wrap(),
                Reducer::Min | Reducer::Max if *body_ty == Type::Float => {
                    if Band::scalar(1.0, 1.0, false).entirely_le(contribs) {
                        x
                    } else {
                        x.optional()
                    }
                }
                Reducer::Table => Band::list_range(count, x.union(Band::scalar(0.0, 0.0, false))),
                Reducer::RunningSum => {
                    let len = count.plus(Band::scalar(1.0, 1.0, false));
                    let entries = if *body_ty == Type::Int && x.is_finite() {
                        x.times(count.zero_to()).wrap()
                    } else {
                        Band::ANY
                    };
                    Band::list_range(len, entries)
                }
                _ => Band::ANY,
            }
        }
        _ => meta.bounds,
    };
    memo.insert(r, b);
    b
}
