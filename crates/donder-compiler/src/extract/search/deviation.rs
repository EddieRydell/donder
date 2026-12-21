//! Shared-producer deviations are ordered by the local change in work and
//! storage. Recompute the exact aggregate only along affected back-pointers.
//! Pointer identity is used to memoize a traversal, never to order candidates.
use super::{BTreeMap, Choices, Key, Plan, Rc, Ready, Saturated};

const BUDGET: usize = 16;

pub(super) fn explore(
    complete: &mut Choices,
    ready: &Ready,
    sat: &Saturated,
    pixels: u32,
    duration: u32,
    pruned: &mut usize,
) {
    let mut tasks = Vec::new();
    for base in complete.iter() {
        let mut uses = BTreeMap::<&Key, (&Rc<Plan>, bool, bool)>::new();
        let mut visited = BTreeMap::new();
        let mut pending = vec![base];
        while let Some(node) = pending.pop() {
            let count = visited.entry(Rc::as_ptr(node)).or_insert(0u8);
            // Two incoming paths also make every nested input shared.
            if *count == 2 {
                continue;
            }
            *count += 1;
            uses.entry(&node.key)
                .and_modify(|(first, repeated, same)| {
                    *repeated = true;
                    *same &= Rc::ptr_eq(first, node);
                })
                .or_insert((node, false, true));
            pending.extend(node.inputs.iter().rev());
        }
        for (key, (current, repeated, same)) in uses {
            if !repeated {
                continue;
            }
            let (work, size) = current.estimate();
            for other in ready.get(key).into_iter().flatten() {
                if same && Rc::ptr_eq(current, other) {
                    continue;
                }
                let (w, s) = other.estimate();
                let delta = (
                    i128::from(w) - i128::from(work),
                    i128::from(s) - i128::from(size),
                );
                tasks.push((delta, Rc::clone(base), Rc::clone(other)));
            }
        }
    }
    tasks.sort_by_key(|(delta, ..)| *delta);
    let mut tasks = tasks.into_iter();
    while complete.len() < BUDGET {
        let Some((_, base, alternate)) = tasks.next() else {
            break;
        };
        if let Some(changed) = replace(
            &base,
            &alternate,
            sat,
            pixels,
            duration,
            &mut BTreeMap::new(),
        ) && !complete.contains(&changed)
        {
            complete.push(changed);
        }
    }
    *pruned += tasks.len();
    super::retain(complete, BUDGET, pruned);
}

fn replace(
    plan: &Rc<Plan>,
    alternate: &Rc<Plan>,
    sat: &Saturated,
    pixels: u32,
    duration: u32,
    memo: &mut BTreeMap<*const Plan, Rc<Plan>>,
) -> Option<Rc<Plan>> {
    if plan.key == alternate.key {
        return Some(alternate.clone());
    }
    let ptr = Rc::as_ptr(plan);
    if let Some(prev) = memo.get(&ptr) {
        return Some(prev.clone());
    }
    let mut changed = None;
    for (index, input) in plan.inputs.iter().enumerate() {
        let new = replace(input, alternate, sat, pixels, duration, memo)?;
        if changed.is_none() && !Rc::ptr_eq(&new, input) {
            if alternate.contains(&plan.key) {
                return None;
            }
            let mut update = Plan::seed(&plan.key, &plan.witness, sat, pixels);
            for earlier in &plan.inputs[..index] {
                update.push(earlier, duration)?;
            }
            changed = Some(update);
        }
        if let Some(previous) = &mut changed {
            previous.push(&new, duration)?;
        }
    }
    let result = changed.map_or_else(|| plan.clone(), Rc::new);
    memo.insert(ptr, result.clone());
    Some(result)
}
