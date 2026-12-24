//! Culling. An iteration of a reduction whose filter no pixel of the strip
//! can pass contributes nothing, so the strip skips its per-pixel work. The
//! filter becomes `may && filter`, where `may`, one value per strip and
//! iteration, bounds the filter over the strip: the least and greatest of each
//! pixel input over the strip's pixels, carried through the filter's
//! arithmetic with the iteration's own values. Scheduling branches on it as on
//! any uniform condition. Bounds are rounded as the pixels' values are, so
//! they hold exactly; a missing bound never rules a strip out.
use super::{
    directed::{Arg, Fact, Kind, Plan},
    support,
};
use crate::optimize::Scope;
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::Graph;
use donder_language::ir::{Binary, Node, Op, Reducer, Ternary, TooManyLoops, Unary};
use donder_language::{values::Type, values::Value};

/// `graph` with each reduction's per-pixel filter culled by strip.
pub(super) fn cull(graph: &Graph, root: Node) -> Result<Option<(Scope, Node)>, TooManyLoops> {
    let filtered = graph.nodes().any(|node| {
        let Op::Reduce(id) = *graph.op(node) else {
            return false;
        };
        let data = graph.loop_(id);
        Fact::CullFold {
            pixel: data.filter.is_some_and(|n| graph.domain(n).per_pixel()),
            mask: support::mask(graph, data.reducer, data.body).is_some(),
            reducer: data.reducer.into(),
            tail: support(graph, data.body).is_some(),
        }
        .admitted()
    });
    if !filtered {
        return Ok(None);
    }
    let mut target = crate::optimize::normalize::graph(graph.params().to_vec(), graph.inputs());
    let root = Rebuild::new(graph).node(&mut target, root, &mut Cull)?;
    Ok(Some((target, root)))
}

/// A sufficient condition for a finite contribution to be zero. Products
/// inherit either factor's tail, sums require both tails on the same axis.
struct Tail {
    axis: Node,
    widths: Vec<Width>,
}

enum Width {
    Exponential(Node),
    Ramp(Node),
}

/// A ramp clipped at zero vanishes beyond its end. For positive w, x>w
/// implies round(x/w)>=1 by monotonicity. Equality stays in the support.
/// Missing or overflowing intermediates still need the finiteness proof.
fn ramp(g: &Graph, n: Node) -> Option<Tail> {
    let Op::Binary(Binary::Subtract, base, offset) = *g.op(n) else {
        return None;
    };
    if *g.ty(n) != Type::Float {
        return None;
    }
    let (axis, width) = match *g.op(offset) {
        Op::Binary(Binary::Divide, x, w) if g.constant_value(base) == Some(&Value::Float(1.0)) => {
            (x, w)
        }
        _ => (offset, base),
    };
    (!g.domain(width).per_pixel() && g.domain(axis).per_pixel()).then(|| Tail {
        axis,
        widths: vec![Width::Ramp(width)],
    })
}

fn support(g: &Graph, root: Node) -> Option<Tail> {
    use Binary::{Add, Divide, Multiply, Subtract};
    fn visit(g: &Graph, n: Node, fuel: &mut usize) -> Option<Tail> {
        *fuel = fuel.checked_sub(1)?;
        if !g.domain(n).per_pixel() {
            return None;
        }
        let zero = |v| g.constant_value(v) == Some(&Value::Float(0.0));
        match *g.op(n) {
            Op::Binary(Binary::Max, a, b) if zero(a) => ramp(g, b),
            Op::Binary(Binary::Max, a, b) if zero(b) => ramp(g, a),
            Op::Ternary(Ternary::Clamp, x, lo, hi) if zero(lo) && g.annotation(hi).min >= 0.0 => {
                ramp(g, x)
            }
            Op::Unary(Unary::Smoothstep, x) => ramp(g, x),
            Op::Unary(Unary::Exp, x) => {
                let Op::Binary(Divide, minus, width) = *g.op(x) else {
                    return None;
                };
                let Op::Unary(Unary::Negate, axis) = *g.op(minus) else {
                    return None;
                };
                (!g.domain(width).per_pixel()).then(|| Tail {
                    axis,
                    widths: vec![Width::Exponential(width)],
                })
            }
            Op::Binary(Multiply, a, b) => visit(g, a, fuel).or_else(|| visit(g, b, fuel)),
            Op::Binary(Add | Subtract, a, b) => {
                let mut lhs = visit(g, a, fuel)?;
                let rhs = visit(g, b, fuel)?;
                if lhs.axis != rhs.axis {
                    return None;
                }
                lhs.widths.extend(rhs.widths);
                Some(lhs)
            }
            _ => None,
        }
    }
    // Stop on large shared DAGs instead of expanding them into trees.
    let mut fuel = 64;
    visit(g, root, &mut fuel)
}

struct Cull;

impl Substitute for Cull {
    fn loop_filter(
        &mut self,
        target: &mut Scope,
        reducer: Reducer,
        body: Node,
        filter: Option<Node>,
    ) -> Option<Node> {
        use super::support::{Check, LIMIT};
        let mut filter = filter;
        let mask = support::mask(target, reducer, body);
        let mut keep = target.bool(true);
        let mut present = keep;
        let compact = mask.as_ref().and_then(|m| {
            let tail = support(target, m.weight)?;
            Some((tail, support::finite_when(target, body)?))
        });
        let proof = Fact::CullProof {
            reducer: reducer.into(),
            mask: mask.is_some(),
            compact: compact.is_some(),
        };
        let (tail, checks) = match (proof.plan(), compact, mask) {
            (Plan::WeightTail, Some((tail, checks)), _) => (Some(tail), checks),
            (Plan::Mask(active, known, color), _, Some(mask)) => {
                let args = [mask.weight, body];
                keep = active.build(target, &args);
                present = known.build(target, &args);
                let color = color.build(target, &args);
                (support(target, color), mask.checks)
            }
            (Plan::BodyTail, _, _) => {
                match support(target, body)
                    .and_then(|tail| Some((tail, support::finite_when(target, body)?)))
                {
                    Some((tail, checks)) => (Some(tail), checks),
                    None => (None, Vec::new()),
                }
            }
            (Plan::Keep, _, _) => (None, Vec::new()),
            _ => unreachable!("culling proof"),
        };
        let mut valid = target.bool(true);
        for check in checks {
            let (input, threshold) = match check {
                Check::Magnitude(n) => (n, LIMIT),
                Check::Positive(n) => (n, LIMIT.recip()),
            };
            let fact = Fact::CheckInput {
                magnitude: matches!(check, Check::Magnitude(_)),
                pixel: target.domain(input).per_pixel(),
            };
            let k = target.float(threshold);
            valid = fact.plan().build(target, &[input, k, valid]);
        }
        let yes = target.bool(true);
        let mask = Fact::ApplyMask {
            always: keep == yes,
            filtered: filter.is_some(),
        }
        .plan();
        if !matches!(*mask, Plan::Keep) {
            filter = Some(mask.build(target, &[valid, keep, filter.unwrap_or(yes)]));
        }
        if let Some(n) = filter {
            let guard = Fact::StripGuard {
                pixel: target.domain(n).per_pixel(),
            }
            .plan();
            if !matches!(*guard, Plan::Keep)
                && let Some(bound) = may(target, n)
            {
                filter = Some(guard.build(target, &[bound, n]));
            }
        }
        if let Some(tail) = tail {
            let mut end = None;
            for width in tail.widths {
                let w = match width {
                    Width::Ramp(w) | Width::Exponential(w) => w,
                };
                let plan = Fact::Width {
                    exponential: matches!(width, Width::Exponential(_)),
                }
                .plan();
                let Plan::Pair(test, limit) = plan else {
                    unreachable!("support width")
                };
                present = test.build(target, &[present, w]);
                let limit = limit.apply(
                    target,
                    &[
                        present.into(),
                        w.into(),
                        Arg::Float(1.0 - donder_language::sampling::EXP_ZERO),
                    ],
                );
                let extend = Fact::Extend {
                    prior: end.is_some(),
                    same: end == Some(limit),
                };
                end = Some(extend.plan().build(target, &[end.unwrap_or(limit), limit]));
            }
            let end = end.unwrap_or_else(|| unreachable!("nonempty support"));
            let cutoff = Fact::Cutoff {
                filtered: filter.is_some(),
            };
            filter = Some(cutoff.plan().build(
                target,
                &[tail.axis, end, present, valid, filter.unwrap_or(yes)],
            ));
        }
        filter
    }
}

/// Whether some pixel of the strip may make the bool `node` true, or `None`
/// when nothing rules any out.
fn may(graph: &mut Scope, node: Node) -> Option<Node> {
    let (yes, no) = match *graph.op(node) {
        Op::Select(_, a, b) => (
            Kind::literal(graph.constant_value(a)),
            Kind::literal(graph.constant_value(b)),
        ),
        _ => (Kind::Other, Kind::Other),
    };
    let fact = Fact::May {
        pixel: graph.domain(node).per_pixel(),
        op: Kind::of(graph, node),
        yes,
        no,
    };
    match (fact.plan(), graph.op(node)) {
        (Plan::Keep, _) => None,
        (Plan::A, _) => Some(node),
        (Plan::BothBounds(expr), &Op::Binary(_, a, b)) => {
            let (al, ah) = bounds(graph, a)?;
            let (bl, bh) = bounds(graph, b)?;
            Some(expr.build(graph, &[al, ah, bl, bh]))
        }
        (Plan::Conjunction, &Op::Select(c, yes, _)) => {
            let (a, b) = (may(graph, c), may(graph, yes));
            let parts = Fact::MayBoth {
                left: a.is_some(),
                right: b.is_some(),
            };
            match parts.plan() {
                Plan::Keep => None,
                expr => Some(expr.build(graph, &[a.unwrap_or(node), b.unwrap_or(node)])),
            }
        }
        (Plan::Disjunction(expr), &Op::Select(c, _, no)) => {
            let (a, b) = (may(graph, c)?, may(graph, no)?);
            Some(expr.build(graph, &[a, b]))
        }
        _ => unreachable!("strip guard"),
    }
}

/// Apply the interval rule after visiting its requested children. All
/// arithmetic here becomes typed IR, with exactly the rounding of a lane.
fn bounds(g: &mut Scope, n: Node) -> Option<(Node, Node)> {
    let op = Kind::of(g, n);
    let (same, varying_rhs, pixel_test) = match *g.op(n) {
        Op::Binary(_, a, b) => (a == b, g.domain(b).per_pixel(), false),
        Op::Select(c, ..) => (false, false, g.domain(c).per_pixel()),
        _ => (false, false, false),
    };
    let fact = Fact::StripBounds {
        pixel: g.domain(n).per_pixel(),
        op,
        ty: g.ty(n).into(),
        same,
        varying_rhs,
        pixel_test,
    };
    match (fact.plan(), g.op(n)) {
        (Plan::Keep, _) => None,
        (plan @ Plan::Pair(..), _) => Some(plan.pair(g, &[n])),
        (Plan::UnaryBounds(expr), &Op::Unary(_, a))
        | (Plan::SquareBounds(expr), &Op::Binary(_, a, _)) => {
            let (low, high) = bounds(g, a)?;
            Some(expr.pair(g, &[low, high]))
        }
        (Plan::BothBounds(expr), &Op::Binary(_, a, b)) => {
            let (al, ah) = bounds(g, a)?;
            let (bl, bh) = bounds(g, b)?;
            Some(expr.pair(g, &[al, ah, bl, bh]))
        }
        (Plan::Corners, &Op::Binary(_, a, b)) => {
            let (al, ah) = bounds(g, a)?;
            let (bl, bh) = bounds(g, b)?;
            let plan = Fact::Endpoints {
                op,
                uniform: bl == bh,
            }
            .plan();
            let Plan::Extremes(corner, merge) = plan else {
                return None;
            };
            let values =
                [[al, bl], [al, bh], [ah, bl], [ah, bh]].map(|args| corner.build(g, &args));
            Some(
                values[1..]
                    .iter()
                    .fold((values[0], values[0]), |(lo, hi), &v| {
                        merge.pair(g, &[lo, hi, v])
                    }),
            )
        }
        (Plan::RemainderBounds(expr), &Op::Binary(_, a, b)) => {
            let (low, _) = bounds(g, a)?;
            Some(expr.pair(g, &[low, b]))
        }
        (Plan::ClampBounds(expr), &Op::Ternary(_, a, b, c)) => {
            let (al, ah) = bounds(g, a)?;
            let (bl, bh) = bounds(g, b)?;
            let (cl, ch) = bounds(g, c)?;
            Some(expr.pair(g, &[al, ah, bl, bh, cl, ch]))
        }
        (Plan::ChoiceBounds(expr), &Op::Select(c, a, b)) => {
            let (al, ah) = bounds(g, a)?;
            let (bl, bh) = bounds(g, b)?;
            Some(expr.pair(g, &[al, ah, bl, bh, c]))
        }
        _ => unreachable!("strip bounds"),
    }
}
