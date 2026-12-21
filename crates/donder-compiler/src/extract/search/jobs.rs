//! Demand the reachable implementation graph once, interning the execution
//! context on each edge. Kosaraju's algorithm gives a reverse dependency
//! order of components. Relaxation checks cycles and repeats work only within
//! one component, even when many thousands of consumers share a producer.
use super::{BTreeMap, Id, Impl, Key, Rc, Saturated, Target, alternatives, free::Free};

pub(super) struct Job<'a> {
    pub key: Rc<Key>,
    pub options: Vec<(&'a Impl<Id>, Vec<usize>)>,
    pub users: Vec<usize>,
    pub component: usize,
}

pub(super) fn build<'a>(
    sat: &'a Saturated,
    target: Target,
    root: Key,
) -> (Vec<Job<'a>>, Vec<usize>) {
    let free = Free::infer(sat);
    let mut jobs = Vec::new();
    let mut keys = BTreeMap::new();
    fn intern<'a>(key: Key, keys: &mut BTreeMap<Rc<Key>, usize>, jobs: &mut Vec<Job<'a>>) -> usize {
        if let Some(&id) = keys.get(&key) {
            return id;
        }
        let id = jobs.len();
        let key = Rc::new(key);
        keys.insert(key.clone(), id);
        jobs.push(Job {
            key,
            options: Vec::new(),
            users: Vec::new(),
            component: usize::MAX,
        });
        id
    }
    intern(root, &mut keys, &mut jobs);
    let mut current = 0;
    while current < jobs.len() {
        let key = jobs[current].key.clone();
        for w in alternatives(sat, key.class) {
            if !key.supports(w, target, &sat.projection) {
                continue;
            }
            // An acyclic derivation cannot use itself at the same
            // demand. Check before interning even its other operands.
            if w.inputs().iter().enumerate().any(|(i, &input)| {
                input == key.class && free.restrict(key.child(w, i, &sat.projection)) == *key
            }) {
                continue;
            }
            let mut inputs = Vec::with_capacity(w.inputs().len());
            for i in 0..w.inputs().len() {
                let child = free.restrict(key.child(w, i, &sat.projection));
                let id = intern(child, &mut keys, &mut jobs);
                if jobs[id].users.last() != Some(&current) {
                    jobs[id].users.push(current)
                }
                inputs.push(id);
            }
            jobs[current].options.push((w, inputs));
        }
        current += 1;
    }
    drop(keys);
    let mut seen = vec![false; jobs.len()];
    let mut done = Vec::with_capacity(jobs.len());
    let mut stack = vec![(0, false)];
    while let Some((id, exit)) = stack.pop() {
        if exit {
            done.push(id);
        } else if !std::mem::replace(&mut seen[id], true) {
            stack.push((id, true));
            for (_, inputs) in &jobs[id].options {
                stack.extend(inputs.iter().map(|&input| (input, false)));
            }
        }
    }
    let mut component = 0;
    for &root in done.iter().rev() {
        if jobs[root].component != usize::MAX {
            continue;
        }
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            if jobs[id].component == usize::MAX {
                jobs[id].component = component;
                pending.extend(&jobs[id].users);
            }
        }
        component += 1;
    }
    done.sort_by_key(|&id| std::cmp::Reverse(jobs[id].component));
    (jobs, done)
}
