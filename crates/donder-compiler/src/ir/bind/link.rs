//! Port compaction, black substitution, exclusive-producer fusion, and static
//! color observation over [`crate::ir::Arena`].
use super::{BoundCall, collect_reachable, freeze::settle_bound, is_closed};
use crate::ir::{
    Arena, EnvId, EnvSpec, Op, ReadMode, TermId,
    eval::Evaluator,
    normalize::{normalize, normalize_with_ctx, substitute},
};
#[cfg(any(test, feature = "tooling"))]
use crate::{ir::analysis, optimize::Band};
use donder_language::{
    ir::{Binary, Constant, Domain},
    values::{Color, Type, Value},
};
use std::collections::HashMap;
/// Port usage sites per port index across reachable nodes.
fn port_sites(arena: &Arena, root: TermId, arity: u32) -> Vec<Vec<TermId>> {
    let mut sites: Vec<Vec<TermId>> = vec![Vec::new(); arity as usize];
    for id in collect_reachable(arena, root) {
        let port = match *arena.op(id) {
            Op::Read { port, .. } | Op::Scan { port, .. } | Op::Tap { port, .. } => Some(port),
            _ => None,
        };
        if let Some(p) = port
            && let Some(slot) = sites.get_mut(p as usize)
        {
            slot.push(id);
        }
    }
    sites
}

pub(crate) fn direct_port(arena: &Arena, root: TermId) -> Option<usize> {
    match *arena.op(root) {
        Op::Read {
            port,
            mode: ReadMode::Current,
            ..
        } => Some(port as usize),
        _ => None,
    }
}

/// True if `port` has exactly one reachable use and it is a `Current` read.
pub(crate) fn inlineable(arena: &Arena, root: TermId, arity: u32, port: u32) -> bool {
    let sites = port_sites(arena, root, arity);
    let Some(list) = sites.get(port as usize) else {
        return false;
    };
    list.len() == 1 && direct_port(arena, list[0]) == Some(port as usize)
}

fn scope_offset(arena: &Arena, root: TermId) -> u32 {
    let mut offset = 0u32;
    for id in collect_reachable(arena, root) {
        if let Op::Index { scope, .. } = *arena.op(id) {
            offset = offset.max(scope + 1);
        }
    }
    offset
}

#[allow(clippy::too_many_arguments)]
fn wire_rec(
    arena: &mut Arena,
    id: TermId,
    dest_env: EnvId,
    base: u32,
    delta: u32,
    ports: &[i32],
    source: TermId,
    frame: &[Constant],
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let op = arena.op(id).clone();
    let black = arena.common.black;
    let out = match op {
        Op::Absent | Op::Const(_) | Op::Context(_) => id,
        Op::Integral(e, i) => arena.intern(Op::Integral(e, i)),
        Op::Param(_, i) => {
            if source == black && arena.domain(id) == Domain::PARAM && *arena.ty(id) == Type::Int {
                arena.intern(Op::Const(frame[i as usize].clone()))
            } else {
                arena.intern(Op::Param(dest_env, i + base))
            }
        }
        Op::Neighbor(_) => arena.intern(Op::Neighbor(dest_env)),
        Op::Read {
            port, mode, index, ..
        } => {
            let ni = wire_rec(
                arena, index, dest_env, base, delta, ports, source, frame, memo,
            );
            let mapped_port = ports[port as usize];
            if mapped_port >= 0 {
                arena.intern(Op::Read {
                    env: dest_env,
                    port: mapped_port as u32,
                    mode,
                    index: ni,
                })
            } else {
                source
            }
        }
        Op::Scan {
            port,
            direction,
            decay,
            body,
            ..
        } => {
            let nd = wire_rec(
                arena, decay, dest_env, base, delta, ports, source, frame, memo,
            );
            let nb = wire_rec(
                arena, body, dest_env, base, delta, ports, source, frame, memo,
            );
            let mapped_port = ports[port as usize];
            if mapped_port >= 0 {
                arena.intern(Op::Scan {
                    env: dest_env,
                    port: mapped_port as u32,
                    direction,
                    decay: nd,
                    body: nb,
                })
            } else {
                let mut sub = HashMap::new();
                let nb_var = arena.intern(Op::Neighbor(dest_env));
                sub.insert(nb_var, black);
                let y = substitute(arena, nb, &sub);
                let prod = arena.intern(Op::Binary(Binary::Multiply, black, nd));
                arena.intern(Op::Binary(Binary::Add, prod, y))
            }
        }
        Op::Tap {
            port,
            mode,
            index,
            weight,
            shift,
            value,
            ..
        } => {
            let ni = wire_rec(
                arena, index, dest_env, base, delta, ports, source, frame, memo,
            );
            let nw = wire_rec(
                arena, weight, dest_env, base, delta, ports, source, frame, memo,
            );
            let ns = wire_rec(
                arena, shift, dest_env, base, delta, ports, source, frame, memo,
            );
            let nv = wire_rec(
                arena, value, dest_env, base, delta, ports, source, frame, memo,
            );
            let mapped_port = ports[port as usize];
            arena.intern(Op::Tap {
                env: dest_env,
                port: mapped_port.max(0) as u32,
                mode,
                index: ni,
                weight: nw,
                shift: ns,
                value: nv,
            })
        }
        Op::Index {
            scope,
            binder,
            start,
            end,
            shared,
            limit,
        } => {
            let ns = wire_rec(
                arena, start, dest_env, base, delta, ports, source, frame, memo,
            );
            let ne = wire_rec(
                arena, end, dest_env, base, delta, ports, source, frame, memo,
            );
            let cap = if ns == start && ne == end {
                limit
            } else {
                arena.index_capacity(id)
            };
            arena.intern(Op::Index {
                scope: scope + delta,
                binder,
                start: ns,
                end: ne,
                shared,
                limit: cap,
            })
        }
        Op::Unary(k, a) => {
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            let nb = wire_rec(arena, b, dest_env, base, delta, ports, source, frame, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            let nb = wire_rec(arena, b, dest_env, base, delta, ports, source, frame, memo);
            let nc = wire_rec(arena, c, dest_env, base, delta, ports, source, frame, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            let nb = wire_rec(arena, b, dest_env, base, delta, ports, source, frame, memo);
            let nc = wire_rec(arena, c, dest_env, base, delta, ports, source, frame, memo);
            let nd = wire_rec(arena, d, dest_env, base, delta, ports, source, frame, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = wire_rec(arena, c, dest_env, base, delta, ports, source, frame, memo);
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            let nb = wire_rec(arena, b, dest_env, base, delta, ports, source, frame, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = wire_rec(arena, i, dest_env, base, delta, ports, source, frame, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| wire_rec(arena, x, dest_env, base, delta, ports, source, frame, memo))
                .collect();
            if ni == i && nxs == xs {
                id
            } else {
                arena.intern(Op::Switch(ni, nxs))
            }
        }
        Op::Items(xs) => {
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| wire_rec(arena, x, dest_env, base, delta, ports, source, frame, memo))
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = wire_rec(arena, i, dest_env, base, delta, ports, source, frame, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| wire_rec(arena, x, dest_env, base, delta, ports, source, frame, memo))
                .collect();
            if ni == i && nxs == xs {
                id
            } else {
                arena.intern(Op::Pick(ni, nxs))
            }
        }
        Op::Fold {
            reducer,
            index,
            body,
            filter,
            default,
        } => {
            let nj = wire_rec(
                arena, index, dest_env, base, delta, ports, source, frame, memo,
            );
            let nb = wire_rec(
                arena, body, dest_env, base, delta, ports, source, frame, memo,
            );
            let nf = wire_rec(
                arena, filter, dest_env, base, delta, ports, source, frame, memo,
            );
            let nd = wire_rec(
                arena, default, dest_env, base, delta, ports, source, frame, memo,
            );
            if nj == index && nb == body && nf == filter && nd == default {
                id
            } else {
                arena.intern(Op::Fold {
                    reducer,
                    index: nj,
                    body: nb,
                    filter: nf,
                    default: nd,
                })
            }
        }
    };
    memo.insert(id, out);
    out
}

/// Compact black, unused, and duplicate ports to a fixed point.
/// Returns the compacted call and the original port indices retained.
/// that remain live, in order.
pub(crate) fn connect(
    arena: &mut Arena,
    call: &BoundCall,
    labels: &[i32],
) -> (BoundCall, Vec<usize>) {
    let mut root = call.root;
    let mut cur_labels: Vec<i32> = labels.to_vec();
    loop {
        let sites = port_sites(arena, root, cur_labels.len() as u32);
        let mut seen: HashMap<i32, i32> = HashMap::new();
        let mut port_map: Vec<i32> = Vec::with_capacity(cur_labels.len());
        let mut live: Vec<i32> = Vec::new();
        for (i, &lbl) in cur_labels.iter().enumerate() {
            if lbl == -1 || sites[i].is_empty() {
                port_map.push(-1);
            } else if let Some(&existing) = seen.get(&lbl) {
                port_map.push(existing);
            } else {
                let k = live.len() as i32;
                seen.insert(lbl, k);
                port_map.push(k);
                live.push(lbl);
            }
        }
        if live.len() == cur_labels.len() {
            let out_ports = live.into_iter().map(|x| x as usize).collect::<Vec<_>>();
            return (
                BoundCall {
                    root,
                    env: call.env,
                    arity: out_ports.len() as u32,
                    frame: call.frame.clone(),
                    ctx: call.ctx.clone(),
                },
                out_ports,
            );
        }
        let source = if cur_labels.contains(&-1) {
            arena.common.black
        } else {
            arena.common.absent
        };
        let mut memo = HashMap::new();
        let wired = wire_rec(
            arena,
            root,
            call.env,
            0,
            0,
            &port_map,
            source,
            &call.frame,
            &mut memo,
        );
        let ctx_ref = call.ctx.as_deref();
        let norm = normalize_with_ctx(arena, wired, true, ctx_ref);
        root = settle_bound(arena, norm, call.env, &call.frame, ctx_ref);
        cur_labels = live;
    }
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
pub(crate) fn supply_black(arena: &mut Arena, call: &BoundCall, port: i32) -> BoundCall {
    if port == -1 && call.arity == 0 {
        return call.clone();
    }
    let ps = relocated(call.arity, 0, port);
    let black = arena.common.black;
    let mut memo = HashMap::new();
    let wired = wire_rec(
        arena,
        call.root,
        call.env,
        0,
        0,
        &ps,
        black,
        &call.frame,
        &mut memo,
    );
    let ctx_ref = call.ctx.as_deref();
    let norm = normalize_with_ctx(arena, wired, true, ctx_ref);
    let settled = settle_bound(arena, norm, call.env, &call.frame, ctx_ref);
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
    arena: &mut Arena,
    consumer: &BoundCall,
    port: usize,
    producer: &BoundCall,
) -> Option<BoundCall> {
    if port >= consumer.arity as usize
        || !inlineable(arena, consumer.root, consumer.arity, port as u32)
    {
        return None;
    }
    let mut params = Vec::with_capacity(
        arena.env_params(consumer.env).len() + arena.env_params(producer.env).len(),
    );
    params.extend_from_slice(arena.env_params(consumer.env));
    params.extend_from_slice(arena.env_params(producer.env));
    let dest_env = arena.intern_env(EnvSpec::Interface {
        params: params.into_boxed_slice(),
    });

    let mut frame = Vec::with_capacity(consumer.frame.len() + producer.frame.len());
    frame.extend_from_slice(&consumer.frame);
    frame.extend_from_slice(&producer.frame);

    let shift = scope_offset(arena, consumer.root);
    let prod_ports = relocated(
        producer.arity,
        (consumer.arity - 1) as i32,
        producer.arity as i32,
    );
    let absent = arena.common.absent;
    let mut prod_memo = HashMap::new();
    let wired_prod = wire_rec(
        arena,
        producer.root,
        dest_env,
        consumer.frame.len() as u32,
        shift,
        &prod_ports,
        absent,
        &producer.frame,
        &mut prod_memo,
    );

    let cons_ports = relocated(consumer.arity, 0, port as i32);
    let mut cons_memo = HashMap::new();
    let wired_cons = wire_rec(
        arena,
        consumer.root,
        dest_env,
        0,
        0,
        &cons_ports,
        wired_prod,
        &consumer.frame,
        &mut cons_memo,
    );

    let norm = normalize(arena, wired_cons, true);
    let settled = settle_bound(arena, norm, dest_env, &frame, None);

    Some(BoundCall {
        root: settled,
        env: dest_env,
        arity: (consumer.arity - 1) + producer.arity,
        frame,
        ctx: None,
    })
}

/// Inline a binary `Mix(a, b)` (`max(a, b)`) into `consumer`'s `Current`-only `port`.
///
/// The remaining ports of `consumer` (excluding `port`) stay at `0..consumer.arity - 1`,
/// and the two mixed inputs occupy `consumer.arity - 1` and `consumer.arity`.
pub(crate) fn fuse_mix(arena: &mut Arena, consumer: &BoundCall, port: usize) -> Option<BoundCall> {
    if port >= consumer.arity as usize
        || !inlineable(arena, consumer.root, consumer.arity, port as u32)
    {
        return None;
    }
    let dest_env = consumer.env;
    let p_a = consumer.arity - 1;
    let p_b = consumer.arity;
    let absent = arena.common.absent;
    let read_a = arena.intern(Op::Read {
        env: dest_env,
        port: p_a,
        mode: ReadMode::Current,
        index: absent,
    });
    let read_b = arena.intern(Op::Read {
        env: dest_env,
        port: p_b,
        mode: ReadMode::Current,
        index: absent,
    });
    let mixed = arena.intern(Op::Binary(Binary::Max, read_a, read_b));

    let cons_ports = relocated(consumer.arity, 0, port as i32);
    let mut cons_memo = HashMap::new();
    let wired = wire_rec(
        arena,
        consumer.root,
        dest_env,
        0,
        0,
        &cons_ports,
        mixed,
        &consumer.frame,
        &mut cons_memo,
    );

    let norm = normalize(arena, wired, true);
    let settled = settle_bound(arena, norm, dest_env, &consumer.frame, None);

    Some(BoundCall {
        root: settled,
        env: dest_env,
        arity: consumer.arity + 1,
        frame: consumer.frame.clone(),
        ctx: None,
    })
}

/// Evaluate `root` under `frame` if it is a closed constant color.
pub(crate) fn observed_color_root(
    arena: &Arena,
    root: TermId,
    frame: &[Constant],
) -> Option<Color> {
    if !is_closed(arena, root) {
        return None;
    }
    let mut eval = Evaluator::new(arena, frame);
    match eval.eval(root)?.value {
        Value::Color(c) => Some(c),
        _ => None,
    }
}

/// Evaluate `call.root` under `call.frame` if it is a closed constant color.
pub(crate) fn observed_color(arena: &Arena, call: &BoundCall) -> Option<Color> {
    observed_color_root(arena, call.root, &call.frame)
}

/// Check for a direct bypass (`Some(port >= 0)`) or constant black (`Some(-1)`).
pub(crate) fn response(arena: &Arena, call: &BoundCall) -> Option<i32> {
    if let Some(p) = direct_port(arena, call.root) {
        return Some(p as i32);
    }
    if observed_color(arena, call) == Some(Color::BLACK) {
        return Some(-1);
    }
    None
}

/// Constant color assuming plain `Read` signals produce finite channels.
#[cfg(any(test, feature = "tooling"))]
pub(crate) fn finite_color(arena: &Arena, call: &BoundCall) -> Option<Color> {
    if let Some(c) = observed_color(arena, call) {
        return Some(c);
    }
    let mut hypotheses = HashMap::new();
    for id in collect_reachable(arena, call.root) {
        if matches!(arena.op(id), Op::Read { .. }) {
            hypotheses.insert(id, Band::real());
        }
    }
    let b = analysis::bounds_under(arena, call.root, &hypotheses);
    if b.zero_range() && b.is_finite() {
        Some(Color::BLACK)
    } else {
        None
    }
}
