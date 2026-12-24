//! Stable compaction of an ordered fold with an index-only guard.
//! For j in 0..n, P[j] counts accepted indices before j. P[0] = 0
//! and P[j+1] - P[j] is zero or one. For r < P[n], the last j with
//! P[j] <= r is exactly the r-th accepted index. Partition returns j+1.
//! The prefix, including its seed, fits one strip, so f32 counts are exact.
use super::directed::{Fact, Kind, Plan};
use crate::optimize::Scope;
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::Graph;
use donder_language::ir::{Node, Op, Reducer, TooManyLoops, reachable};
use donder_language::{values::Value, vm::STRIP};

pub(super) fn compact(graph: &Graph, root: Node) -> Result<Option<(Scope, Node)>, TooManyLoops> {
    if !graph
        .nodes()
        .any(|n| matches!(graph.op(n), Op::Reduce(id) if graph.loop_(*id).filter.is_some()))
    {
        return Ok(None);
    }
    let mut changes = Rebuild::new(graph);
    let mut target = crate::optimize::normalize::graph(graph.params().to_vec(), graph.inputs());
    struct Identity;
    impl Substitute for Identity {}
    for owner in reachable(graph, root) {
        let Op::Reduce(id) = *graph.op(owner) else {
            continue;
        };
        let data = graph.loop_(id);
        let fold = Fact::PackFilter {
            reducer: data.reducer.into(),
            free: graph.loops_of(owner).is_empty(),
            default: data.default.is_some(),
        };
        if !fold.admitted() {
            continue;
        }
        let (Some(Value::Int(lo)), Some(Value::Int(hi)), Some(filter)) = (
            graph.constant_value(data.start),
            graph.constant_value(data.end),
            data.filter,
        ) else {
            continue;
        };
        let span = hi.saturating_sub(*lo);
        let Op::Select(test, yes, no) = *graph.op(filter) else {
            continue;
        };
        let arms = Fact::PackArms {
            yes: Kind::literal(graph.constant_value(yes)),
            no: Kind::literal(graph.constant_value(no)),
        }
        .plan();
        let Plan::Pack(rest, flag) = arms else {
            continue;
        };
        let rest = match **rest {
            Plan::B => yes,
            Plan::C => no,
            _ => unreachable!("remaining predicate"),
        };
        let domain = Fact::PackDomain {
            small: (2..STRIP as i32).contains(&span),
            pixel: graph.domain(rest).per_pixel(),
            local: graph.loops_of(test).only() == Some(id),
            early: graph.domain(test).stage() <= 2,
            ordered: reachable(graph, owner).iter().any(|&n| {
                n != owner
                    && matches!(
                        graph.op(n),
                        Op::Reduce(_) | Op::Tap { .. } | Op::Scan { .. }
                    )
            }),
        }
        .plan();
        let Plan::Prefix(count, index) = domain else {
            continue;
        };
        let start = target.int(*lo);
        let end = target.int(*hi);
        let (prefix, i) = target.begin_loop(start, end, false)?;
        let mut predicate = Rebuild::new(graph);
        predicate.bind(data.index, i);
        let test = predicate.node(&mut target, test, &mut Identity)?;
        let zero = target.float(0.);
        let one = target.float(1.);
        let bit = flag.build(&mut target, &[test, zero, one]);
        let prefix = target.finish_loop(prefix, Reducer::RunningSum, bit, None, None);
        let n = target.int(span);
        let count = count.build(&mut target, &[prefix, n]);
        let zero = target.int(0);
        let (fold, rank) = target.begin_loop(zero, count, false)?;
        target.bound_loop(fold, span as u32);
        let old_index = index.build(&mut target, &[prefix, n, start, rank]);
        let mut consumer = Rebuild::new(graph);
        consumer.bind(data.index, old_index);
        let body = consumer.node(&mut target, data.body, &mut Identity)?;
        let filter = consumer.node(&mut target, rest, &mut Identity)?;
        let result = target.finish_loop(fold, data.reducer, body, Some(filter), None);
        changes.bind(owner, result);
    }
    if !changes.has_bindings() {
        return Ok(None);
    }
    let root = changes.node(&mut target, root, &mut Identity)?;
    Ok(Some((target, root)))
}
