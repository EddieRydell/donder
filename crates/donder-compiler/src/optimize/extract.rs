//! Price a whole show after saturation. Signals can refer to other signals.
//! Each demanded tuple is a separate root whose projections move together.
use crate::show::{Head, Id};
use crate::{TargetError, equations};
use donder_language::surface::DeclarationKind;
use egglog::sort::Z;
use std::collections::{BTreeSet, HashMap, HashSet};

fn z_u128(n: u128) -> Z {
    Z::new(n.into())
}

fn z_add(a: &Z, b: &Z) -> Z {
    Z::new(&**a + &**b)
}

fn consider(best: &mut HashMap<Id, (Z, Id)>, group: Id, cost: Z, id: Id) -> bool {
    match best.get(&group) {
        Some((cur_cost, cur_id)) if (&cost, id) >= (cur_cost, *cur_id) => false,
        _ => {
            best.insert(group, (cost, id));
            true
        }
    }
}

struct SignalEdge {
    id: Id,
    group: Id,
    base_cost: Option<u128>,
    child_groups: Vec<Id>,
    is_execute: bool,
}

impl crate::Compiler {
    pub(crate) fn extract(&mut self, root: Id) -> Result<Z, TargetError> {
        let engine = &self.db.eg;

        // 1. Compute admissibility and additive fees for all candidate functions.
        let mut fee: HashMap<Id, u128> = HashMap::with_capacity(self.show.functions.len());
        for (&id, choice) in &self.show.functions {
            if choice.infer(engine).is_ok() {
                fee.insert(id, choice.simple_score(engine));
            }
        }

        // 2. Cache group representative and decoded row for every indexed show node.
        let count = self.nodes().len();
        let mut group_of: Vec<Id> = Vec::with_capacity(count);
        let mut black_group: Option<Id> = None;
        let mut rows = Vec::with_capacity(count);
        for i in 0..count {
            let id = Id::from(i);
            let group = self.find(id);
            let row = self.node(id);
            if row.head == Head::Black {
                black_group = Some(group);
            }
            group_of.push(group);
            rows.push(row);
        }

        // 3. Collect root groups and required tuple indices from Show(out, decls).
        let show_row = &rows[usize::from(root)];
        let out_id = show_row.children[0];
        let mut roots: BTreeSet<Id> = BTreeSet::new();
        roots.insert(group_of[usize::from(out_id)]);

        let mut required: HashMap<Id, BTreeSet<usize>> = HashMap::new();
        for &decl_id in &show_row.children[1..] {
            let decl = &rows[usize::from(decl_id)];
            if let Head::Clip(..) = decl.head {
                let call = decl.children[0];
                if let Some((tuple_group, idx)) = self.projection(call) {
                    roots.insert(tuple_group);
                    required.entry(tuple_group).or_default().insert(idx);
                }
            }
        }

        // 4. Classify candidate witnesses and signal edges.
        let mut best: HashMap<Id, (Z, Id)> = HashMap::new();

        let mut signal_edges: Vec<SignalEdge> = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let id = Id::from(i);
            let group = group_of[i];
            match row.head {
                Head::Black => {
                    consider(&mut best, group, z_u128(1), id);
                }
                Head::Layer(_, true) if !row.children.is_empty() => {
                    if Some(group) != black_group {
                        consider(&mut best, group, z_u128(1), id);
                    }
                }
                Head::Calls => {
                    if let Some(req_indices) = required.get(&group) {
                        let mut sum = 0u128;
                        let mut ok = true;
                        for &j in req_indices {
                            let app = row.children[j];
                            let exec = rows[usize::from(app)].children[0];
                            if let Some(&w) = fee.get(&exec) {
                                sum = sum.saturating_add(w);
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        if ok {
                            consider(&mut best, group, z_u128(sum), id);
                        }
                    }
                }
                Head::Mix => {
                    if Some(group) != black_group {
                        let child_groups: Vec<Id> = row
                            .children
                            .iter()
                            .map(|&c| group_of[usize::from(c)])
                            .collect();
                        if !child_groups.iter().any(|&g| Some(g) == black_group) {
                            let base_cost = (child_groups.len() == 2).then_some(1);
                            signal_edges.push(SignalEdge {
                                id,
                                group,
                                base_cost,
                                child_groups,
                                is_execute: false,
                            });
                        }
                    }
                }
                Head::Invoke => {
                    if Some(group) == black_group {
                        continue;
                    }
                    let argv = &rows[usize::from(row.children[1])];
                    let is_operator = argv.children.first().is_some_and(|&site| {
                        matches!(
                            rows[usize::from(site)].head,
                            Head::Placement(_, _, _, DeclarationKind::Operator)
                        )
                    });
                    if !is_operator {
                        continue;
                    }
                    let child_groups: Vec<Id> = row
                        .signals()
                        .iter()
                        .map(|&c| group_of[usize::from(c)])
                        .collect();
                    if child_groups.iter().any(|&g| Some(g) == black_group) {
                        continue;
                    }
                    let func_id = row.children[0];
                    let is_execute = matches!(rows[usize::from(func_id)].head, Head::Execute(_));
                    let base_cost = fee.get(&func_id).map(|&w| w.saturating_add(1));
                    signal_edges.push(SignalEdge {
                        id,
                        group,
                        base_cost,
                        child_groups,
                        is_execute,
                    });
                }
                _ => {}
            }
        }

        // 5. Bellman-Ford over signal edges until fixpoint.
        let priced_edges: Vec<&SignalEdge> = signal_edges
            .iter()
            .filter(|e| e.base_cost.is_some())
            .collect();
        loop {
            let mut changed = false;
            for edge in &priced_edges {
                let Some(base) = edge.base_cost else {
                    continue;
                };
                let mut total = z_u128(base);
                let mut ready = true;
                for &cg in &edge.child_groups {
                    if let Some((child_cost, _)) = best.get(&cg) {
                        total = z_add(&total, child_cost);
                    } else {
                        ready = false;
                        break;
                    }
                }
                if ready && consider(&mut best, edge.group, total, edge.id) {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        // 6. Verify all roots are priced; if not, attribute the admission error.
        let mut total_score = z_u128(0);
        for &r in &roots {
            let Some((cost, _)) = best.get(&r) else {
                return Err(self.admission_error(
                    out_id,
                    &group_of,
                    &rows,
                    &required,
                    &best,
                    &fee,
                    &signal_edges,
                ));
            };
            total_score = z_add(&total_score, cost);
        }

        // 7. BFS selected groups from roots and populate choices/chosen maps.
        let mut choices: HashMap<Id, Id> = HashMap::new();
        let mut queue: Vec<Id> = roots.iter().copied().collect();
        while let Some(g) = queue.pop() {
            if choices.contains_key(&g) {
                continue;
            }
            let winner = best
                .get(&g)
                .unwrap_or_else(|| unreachable!("unpriced reachable group"))
                .1;
            choices.insert(g, winner);
            for &child in rows[usize::from(winner)].signals() {
                queue.push(group_of[usize::from(child)]);
            }
        }

        let mut chosen: HashMap<Id, Id> = HashMap::new();
        for (i, &g) in group_of.iter().enumerate() {
            if let Some(&winner) = choices.get(&g) {
                chosen.insert(Id::from(i), winner);
            }
        }
        let mut projected_calls: Vec<Id> = Vec::new();
        equations::checked(self.db.eg.function_entries("tuple-of", |row| {
            projected_calls.push(self.id(row.inputs[0]));
        }));
        for call_id in projected_calls {
            if let Some((tuple_group, idx)) = self.projection(call_id)
                && let Some(&winner) = choices.get(&tuple_group)
            {
                let app = rows[usize::from(winner)].children[idx];
                chosen.insert(call_id, app);
            }
        }

        self.show.choices = choices;
        self.show.chosen = chosen;
        Ok(total_score)
    }

    #[allow(clippy::too_many_arguments)]
    fn admission_error(
        &self,
        out_id: Id,
        group_of: &[Id],
        rows: &[crate::show::Row],
        required: &HashMap<Id, BTreeSet<usize>>,
        best: &HashMap<Id, (Z, Id)>,
        fee: &HashMap<Id, u128>,
        signal_edges: &[SignalEdge],
    ) -> TargetError {
        let engine = &self.db.eg;

        // 1. Check for an infeasible demanded tuple attributed to a clip.
        let mut calls_by_group: HashMap<Id, Vec<Id>> = HashMap::new();
        for (i, row) in rows.iter().enumerate() {
            if row.head == Head::Calls {
                calls_by_group
                    .entry(group_of[i])
                    .or_default()
                    .push(Id::from(i));
            }
        }

        let mut failed_clip: Option<(Id, Id)> = None;
        for (i, row) in rows.iter().enumerate() {
            let Head::Clip(..) = row.head else {
                continue;
            };
            let clip_id = Id::from(i);
            let call = row.children[0];
            let Some((tuple_group, idx)) = self.projection(call) else {
                continue;
            };
            if !required.contains_key(&tuple_group) || best.contains_key(&tuple_group) {
                continue;
            }
            if let Some(tuples) = calls_by_group.get(&tuple_group) {
                for &tuple_id in tuples {
                    let app = rows[usize::from(tuple_id)].children[idx];
                    let exec_id = rows[usize::from(app)].children[0];
                    if !fee.contains_key(&exec_id) {
                        let candidate = (clip_id, exec_id);
                        if failed_clip.is_none_or(|prior| candidate < prior) {
                            failed_clip = Some(candidate);
                        }
                    }
                }
            }
        }

        if let Some((clip, f)) = failed_clip {
            let e = &rows[usize::from(clip)];
            let Head::Clip(_, event, _) = e.head else {
                unreachable!("failed clip")
            };
            let definition = self
                .declared(rows[usize::from(e.children[0])].children[0])
                .unwrap_or_else(|| unreachable!("source definition"));
            let Err(error) = self.show.functions[&f].infer(engine) else {
                unreachable!("admitted component")
            };
            return TargetError::limit(definition, error).at(event);
        }

        // 2. Traverse SignalWitness edges reachable from the show output.
        let mut edges_by_group: HashMap<Id, Vec<&SignalEdge>> = HashMap::new();
        for edge in signal_edges {
            edges_by_group.entry(edge.group).or_default().push(edge);
        }
        let mut needed: HashSet<Id> = HashSet::new();
        let mut queue: Vec<Id> = vec![group_of[usize::from(out_id)]];
        let mut required_ops: Vec<Id> = Vec::new();
        while let Some(g) = queue.pop() {
            if !needed.insert(g) {
                continue;
            }
            if let Some(edges) = edges_by_group.get(&g) {
                for edge in edges {
                    for &cg in &edge.child_groups {
                        queue.push(cg);
                    }
                    if edge.is_execute {
                        required_ops.push(edge.id);
                    }
                }
            }
        }

        let mut failed = None;
        for id in required_ops {
            let choice = &self.show.functions[&rows[usize::from(id)].children[0]];
            if let Err(error) = choice.infer(engine) {
                let key = (group_of[usize::from(id)], std::cmp::Reverse(id));
                if failed.is_none_or(|(k, _)| key < k) {
                    failed = Some((key, error));
                }
            }
        }
        let Some(((class, _), error)) = failed else {
            return TargetError::capacity(&self.target);
        };
        let definition = self
            .members(class)
            .iter()
            .find_map(|&id| {
                let expr = &rows[usize::from(id)];
                (expr.head == Head::Invoke)
                    .then(|| self.declared(expr.children[0]))
                    .flatten()
            })
            .unwrap_or_else(|| unreachable!("no source for invalid function"));
        TargetError::limit(definition, error)
    }
}
