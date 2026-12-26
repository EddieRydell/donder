//! Lower a checked surface definition directly into [`super::Arena`].
use super::{Arena, EnvId, EnvSpec, Op, ParamKey, ReadMode, TermId};
use crate::optimize::native::{Band, Interval};
use donder_language::{
    SignalPixel,
    ir::Param,
    surface::{
        CheckedDefinition,
        expressions::{Node, Op as SurfaceOp},
    },
};

pub(crate) fn param_keys(params: &[Param]) -> Box<[ParamKey]> {
    params
        .iter()
        .map(|p| ParamKey {
            ty: p.ty.clone(),
            domain: p.domain,
            bounds: Band::Scalar(
                p.range
                    .map_or(Interval::ANY, |(a, b)| Interval::new(a, b, false)),
            ),
        })
        .collect()
}

pub(crate) fn lower(
    arena: &mut Arena,
    scope: u32,
    def: &CheckedDefinition,
) -> (TermId, EnvId, u32) {
    let body = def.body();
    let g = body.graph;
    let env = arena.intern_env(EnvSpec::Local {
        scope,
        params: param_keys(g.params()),
    });
    let empty = arena.common.absent;
    let mut values = Vec::with_capacity(g.nodes().len());
    let mut indices = Vec::new();
    for n in g.nodes() {
        let get = |x: Node, vals: &[TermId]| vals[x.index()];
        let op = match *g.op(n) {
            SurfaceOp::Call { body, .. } => {
                let id = get(body, &values);
                values.push(id);
                continue;
            }
            SurfaceOp::Constant(ref c) => Op::Const(c.clone()),
            SurfaceOp::Param(i) => Op::Param(env, i),
            SurfaceOp::ParamIntegral(i) => Op::Integral(env, i),
            SurfaceOp::Context(k) => Op::Context(k),
            SurfaceOp::Unary(k, a) => Op::Unary(k, get(a, &values)),
            SurfaceOp::Binary(k, a, b) => Op::Binary(k, get(a, &values), get(b, &values)),
            SurfaceOp::Ternary(k, a, b, c) => {
                Op::Ternary(k, get(a, &values), get(b, &values), get(c, &values))
            }
            SurfaceOp::Quaternary(k, a, b, c, d) => Op::Quaternary(
                k,
                get(a, &values),
                get(b, &values),
                get(c, &values),
                get(d, &values),
            ),
            SurfaceOp::Select(c, a, b) => {
                Op::Choose(get(c, &values), get(a, &values), get(b, &values))
            }
            SurfaceOp::Switch { index, ref arms } => {
                let xs: Box<[TermId]> = arms.iter().map(|&a| get(a, &values)).collect();
                Op::Switch(get(index, &values), xs)
            }
            SurfaceOp::Items(ref items) => {
                let xs: Box<[TermId]> = items.iter().map(|&a| get(a, &values)).collect();
                Op::Items(xs)
            }
            SurfaceOp::LoopIndex(id) => {
                let r = g.loop_(id);
                let j = arena.intern(Op::Index {
                    scope,
                    binder: id.index() as u32,
                    start: get(r.start, &values),
                    end: get(r.end, &values),
                    shared: false,
                    limit: u32::MAX,
                });
                debug_assert_eq!(indices.len(), id.index());
                indices.push(j);
                values.push(j);
                continue;
            }
            SurfaceOp::Reduce(id) => {
                let r = g.loop_(id);
                Op::Fold {
                    reducer: r.reducer,
                    index: indices[id.index()],
                    body: get(r.body, &values),
                    filter: r.filter.map_or(empty, |f| get(f, &values)),
                    default: r.default.map_or(empty, |d| get(d, &values)),
                }
            }
            SurfaceOp::Read { input, pixel } => {
                let (mode, index) = match pixel {
                    SignalPixel::Current => (ReadMode::Current, empty),
                    SignalPixel::Local(i) => (ReadMode::Local, get(i, &values)),
                    SignalPixel::Shifted(i, edges) => (ReadMode::Shifted(edges), get(i, &values)),
                };
                Op::Read {
                    env,
                    port: input,
                    mode,
                    index,
                }
            }
            SurfaceOp::Neighbor => Op::Neighbor(env),
            SurfaceOp::Scan {
                input,
                direction,
                decay,
                contribution,
            } => Op::Scan {
                env,
                port: input,
                direction,
                decay: get(decay, &values),
                body: get(contribution, &values),
            },
        };
        let t = arena.intern(op);
        values.push(t);
    }
    (values[body.root.index()], env, g.inputs())
}
