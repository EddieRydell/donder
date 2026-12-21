//! Bounded, incremental product for a wide node. The retained prefixes at
//! each depth own just two back-pointers, to a parent and to its new operand.
//! This keeps an N-clip root linear in N instead of copying all earlier
//! operands on every extension. Only survivors get complete operand vectors.
use super::{Choices, Plan, Rc, reserve};

pub(super) fn merge<'a>(
    seed: Plan,
    inputs: impl Iterator<Item = &'a Choices>,
    duration: u32,
    limit: usize,
    pruned: &mut usize,
) -> Choices {
    let mut paths = Vec::new();
    let mut prefixes = vec![(None, seed)];
    for children in inputs {
        let mut next = Vec::new();
        // Prefixes arrive in structural order. Extending each with the
        // structurally sorted child choices gives a lexicographic path rank.
        let mut children = children.clone();
        children.sort();
        for (tail, prefix) in &prefixes {
            for child in &children {
                if let Some(mut plan) = prefix.append(child, duration) {
                    // Only the first four operands can affect how a later
                    // operand is costed (fold bounds, branch or layer guard).
                    plan.inputs.truncate(4);
                    next.push((next.len(), *tail, child.clone(), plan));
                }
            }
        }
        if next.is_empty() {
            return Vec::new();
        }
        next.sort_by_key(|(rank, _, _, p)| (p.estimate().0, p.work, p.direct, p.compact, *rank));
        // Every prefix and every child list was structurally distinct.
        reserve(&mut next, limit, pruned, |(.., p)| p);
        next.sort_by_key(|(rank, ..)| *rank);
        prefixes.clear();
        for (_, tail, child, p) in next {
            paths.push((tail, child));
            prefixes.push((Some(paths.len() - 1), p));
        }
    }
    prefixes
        .into_iter()
        .map(|(mut tail, mut plan)| {
            plan.inputs.clear();
            while let Some(id) = tail {
                let (prev, child) = &paths[id];
                plan.inputs.push(child.clone());
                tail = *prev;
            }
            plan.inputs.reverse();
            Rc::new(plan)
        })
        .collect()
}
