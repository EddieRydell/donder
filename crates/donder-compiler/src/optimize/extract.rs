//! Price a whole show after saturation. Signals can refer to other signals.
//! Each demanded tuple is a separate root whose projections move together.
use crate::TargetError;
use crate::show::{Id, ShowNode};
use donder_language::surface::DeclarationKind;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

/// Exact nonnegative additive score. Fits inline in `u128` for normal shows
/// and widens automatically for deeply shared DAGs whose tree cost exceeds `u128::MAX`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Score {
    Small(u128),
    /// Little-endian base-2^64 limbs; invariant: `len >= 3` and top limb != 0.
    Big(Vec<u64>),
}

impl Score {
    fn from_u128(v: u128) -> Self {
        Self::Small(v)
    }

    fn limbs(&self) -> Vec<u64> {
        match self {
            Self::Small(v) => {
                let lo = *v as u64;
                let hi = (*v >> 64) as u64;
                if hi == 0 {
                    if lo == 0 { vec![] } else { vec![lo] }
                } else {
                    vec![lo, hi]
                }
            }
            Self::Big(xs) => xs.clone(),
        }
    }

    fn from_limbs(mut xs: Vec<u64>) -> Self {
        while xs.last() == Some(&0) {
            xs.pop();
        }
        match xs.len() {
            0 => Self::Small(0),
            1 => Self::Small(u128::from(xs[0])),
            2 => Self::Small(u128::from(xs[0]) | (u128::from(xs[1]) << 64)),
            _ => Self::Big(xs),
        }
    }

    fn add(&self, other: &Self) -> Self {
        if let (Self::Small(a), Self::Small(b)) = (self, other)
            && let Some(sum) = a.checked_add(*b)
        {
            return Self::Small(sum);
        }
        let a = self.limbs();
        let b = other.limbs();
        let n = a.len().max(b.len());
        let mut out = Vec::with_capacity(n + 1);
        let mut carry = 0u128;
        for i in 0..n {
            let av = u128::from(a.get(i).copied().unwrap_or(0));
            let bv = u128::from(b.get(i).copied().unwrap_or(0));
            let s = av + bv + carry;
            out.push(s as u64);
            carry = s >> 64;
        }
        if carry != 0 {
            out.push(carry as u64);
        }
        Self::from_limbs(out)
    }

    #[cfg(test)]
    pub(crate) fn as_u128(&self) -> Option<u128> {
        match *self {
            Self::Small(v) => Some(v),
            Self::Big(_) => None,
        }
    }
}

impl Ord for Score {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => a.cmp(b),
            (Self::Small(_), Self::Big(_)) => Ordering::Less,
            (Self::Big(_), Self::Small(_)) => Ordering::Greater,
            (Self::Big(a), Self::Big(b)) => a
                .len()
                .cmp(&b.len())
                .then_with(|| a.iter().rev().cmp(b.iter().rev())),
        }
    }
}

impl PartialOrd for Score {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Score {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Small(v) => write!(f, "{v}"),
            Self::Big(limbs) => {
                let mut cur = limbs.clone();
                let mut chunks: Vec<u32> = Vec::new();
                while !cur.is_empty() {
                    let mut rem = 0u128;
                    for limb in cur.iter_mut().rev() {
                        let val = (rem << 64) | u128::from(*limb);
                        *limb = (val / 1_000_000_000) as u64;
                        rem = val % 1_000_000_000;
                    }
                    chunks.push(rem as u32);
                    while cur.last() == Some(&0) {
                        cur.pop();
                    }
                }
                if let Some((&top, rest)) = chunks.split_last() {
                    write!(f, "{top}")?;
                    for &c in rest.iter().rev() {
                        write!(f, "{c:09}")?;
                    }
                } else {
                    f.write_str("0")?;
                }
                Ok(())
            }
        }
    }
}

fn consider(best: &mut HashMap<Id, (Score, Id)>, group: Id, cost: Score, id: Id) -> bool {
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
    pub(crate) fn extract(&mut self, root: Id) -> Result<Score, TargetError> {
        self.extract_weighted(root, 0, 0)
    }

    pub(crate) fn extract_weighted(
        &mut self,
        root: Id,
        image_weight: u128,
        workspace_weight: u128,
    ) -> Result<Score, TargetError> {
        // 1. Compute admissibility and additive fees for all candidate functions.
        //    GPU targets compile directly from `Slots` to WGSL without VM limits,
        //    so skip CPU VM inference completely on `TargetProfile::GpuWgsl`.
        let is_gpu = self.db.profile == crate::TargetProfile::GpuWgsl;
        let mut fee: HashMap<Id, u128> = HashMap::with_capacity(self.show.functions.len());
        for (&id, choice) in &self.show.functions {
            if is_gpu {
                fee.insert(id, choice.simple_score());
            } else if let Ok(cost) = choice.infer() {
                let mut w = choice.simple_score();
                if image_weight != 0 {
                    w = w.saturating_add(image_weight.saturating_mul(cost.bytes() as u128));
                }
                if workspace_weight != 0 {
                    let ws_bytes = (cost.storage().arena_words as u128).saturating_mul(4);
                    w = w.saturating_add(workspace_weight.saturating_mul(ws_bytes));
                }
                fee.insert(id, w);
            }
        }

        // 2. Cache group representative for every indexed show node.
        let count = self.node_count();
        let mut group_of: Vec<Id> = Vec::with_capacity(count);
        let mut black_group: Option<Id> = None;
        for i in 0..count {
            let id = Id::from(i);
            let group = self.find(id);
            if matches!(self.raw_node(id), ShowNode::Black) {
                black_group = Some(group);
            }
            group_of.push(group);
        }

        // 3. Collect root groups and required tuple indices from Show(out, decls).
        let ShowNode::Show {
            output: out_id,
            declarations,
        } = self.raw_node(root)
        else {
            unreachable!("expected Show root");
        };
        let out_id = *out_id;
        let mut roots: BTreeSet<Id> = BTreeSet::new();
        roots.insert(group_of[usize::from(out_id)]);

        let mut required: HashMap<Id, BTreeSet<usize>> = HashMap::new();
        for &decl_id in declarations.iter() {
            if let ShowNode::Clip { app, .. } = *self.raw_node(decl_id)
                && let Some((tuple_group, idx)) = self.projection(app)
            {
                roots.insert(tuple_group);
                required.entry(tuple_group).or_default().insert(idx);
            }
        }

        // 4. Classify candidate witnesses and signal edges.
        let mut best: HashMap<Id, (Score, Id)> = HashMap::new();

        let mut signal_edges: Vec<SignalEdge> = Vec::new();
        for i in 0..count {
            let id = Id::from(i);
            let group = group_of[i];
            match self.raw_node(id) {
                ShowNode::Black => {
                    consider(&mut best, group, Score::from_u128(1), id);
                }
                ShowNode::Layer {
                    enabled: true,
                    sites,
                    ..
                } if !sites.is_empty() => {
                    if Some(group) != black_group {
                        consider(&mut best, group, Score::from_u128(1), id);
                    }
                }
                ShowNode::Calls(calls) => {
                    if let Some(req_indices) = required.get(&group) {
                        let mut sum = Score::from_u128(0);
                        let mut ok = true;
                        for &j in req_indices {
                            let app = calls[j];
                            let ShowNode::Invoke { func: exec, .. } = *self.raw_node(app) else {
                                unreachable!("expected Invoke in Calls");
                            };
                            if let Some(&w) = fee.get(&exec) {
                                sum = sum.add(&Score::from_u128(w));
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        if ok {
                            consider(&mut best, group, sum, id);
                        }
                    }
                }
                ShowNode::Mix(inputs) => {
                    if Some(group) != black_group {
                        let child_groups: Vec<Id> =
                            inputs.iter().map(|&c| group_of[usize::from(c)]).collect();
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
                ShowNode::Invoke {
                    func,
                    argv,
                    signals,
                } => {
                    if Some(group) == black_group {
                        continue;
                    }
                    let site = match *self.raw_node(*argv) {
                        ShowNode::BoundArguments { site, .. } | ShowNode::Slots { site, .. } => {
                            Some(site)
                        }
                        _ => None,
                    };
                    let is_operator = site.is_some_and(|s| {
                        matches!(
                            self.raw_node(s),
                            ShowNode::Placement {
                                kind: DeclarationKind::Operator,
                                ..
                            }
                        )
                    });
                    if !is_operator {
                        continue;
                    }
                    let child_groups: Vec<Id> =
                        signals.iter().map(|&c| group_of[usize::from(c)]).collect();
                    if child_groups.iter().any(|&g| Some(g) == black_group) {
                        continue;
                    }
                    let func_id = *func;
                    let is_execute = matches!(self.raw_node(func_id), ShowNode::Execute { .. });
                    // On GPU, each separate operator pass costs a barrier and full-frame
                    // VRAM round-trip (~16 per-pixel ALU ops), so prefer fused `Op(Op)`
                    // witnesses over multi-pass execution.
                    let pass_fee: u128 = if is_gpu { 4096 } else { 1 };
                    let base_cost = fee.get(&func_id).map(|&w| w.saturating_add(pass_fee));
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
                let mut total = Score::from_u128(base);
                let mut ready = true;
                for &cg in &edge.child_groups {
                    if let Some((child_cost, _)) = best.get(&cg) {
                        total = total.add(child_cost);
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
        let mut total_score = Score::from_u128(0);
        for &r in &roots {
            let Some((cost, _)) = best.get(&r) else {
                return Err(self.admission_error(
                    out_id,
                    &group_of,
                    &required,
                    &best,
                    &fee,
                    &signal_edges,
                ));
            };
            total_score = total_score.add(cost);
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
            for &child in self.raw_node(winner).signals() {
                queue.push(group_of[usize::from(child)]);
            }
        }

        let mut chosen: HashMap<Id, Id> = HashMap::new();
        for (i, &g) in group_of.iter().enumerate() {
            if let Some(&winner) = choices.get(&g) {
                chosen.insert(Id::from(i), winner);
            }
        }
        for (&call_id, &(tuple_group, idx)) in &self.show.projections {
            if let Some(&winner) = choices.get(&tuple_group) {
                let ShowNode::Calls(calls) = self.raw_node(winner) else {
                    unreachable!("expected Calls winner");
                };
                chosen.insert(call_id, calls[idx]);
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
        required: &HashMap<Id, BTreeSet<usize>>,
        best: &HashMap<Id, (Score, Id)>,
        fee: &HashMap<Id, u128>,
        signal_edges: &[SignalEdge],
    ) -> TargetError {
        let count = group_of.len();
        // 1. Check for an infeasible demanded tuple attributed to a clip.
        let mut calls_by_group: HashMap<Id, Vec<Id>> = HashMap::new();
        for (i, &group) in group_of.iter().enumerate() {
            if matches!(self.raw_node(Id::from(i)), ShowNode::Calls(_)) {
                calls_by_group.entry(group).or_default().push(Id::from(i));
            }
        }

        let mut failed_clip: Option<(Id, Id)> = None;
        for i in 0..count {
            let clip_id = Id::from(i);
            let ShowNode::Clip { app: call, .. } = *self.raw_node(clip_id) else {
                continue;
            };
            let Some((tuple_group, idx)) = self.projection(call) else {
                continue;
            };
            if !required.contains_key(&tuple_group) || best.contains_key(&tuple_group) {
                continue;
            }
            if let Some(tuples) = calls_by_group.get(&tuple_group) {
                for &tuple_id in tuples {
                    let ShowNode::Calls(calls) = self.raw_node(tuple_id) else {
                        continue;
                    };
                    let ShowNode::Invoke { func: exec_id, .. } = *self.raw_node(calls[idx]) else {
                        continue;
                    };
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
            let ShowNode::Clip { event, app, .. } = *self.raw_node(clip) else {
                unreachable!("failed clip")
            };
            let ShowNode::Invoke { func, .. } = *self.raw_node(app) else {
                unreachable!("failed clip call")
            };
            let definition = self
                .declared(func)
                .unwrap_or_else(|| unreachable!("source definition"));
            let Err(error) = self.show.functions[&f].infer() else {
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
            let ShowNode::Invoke { func, .. } = *self.raw_node(id) else {
                continue;
            };
            let choice = &self.show.functions[&func];
            if let Err(error) = choice.infer() {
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
            .find_map(|&id| match *self.raw_node(id) {
                ShowNode::Invoke { func, .. } => self.declared(func),
                _ => None,
            })
            .unwrap_or_else(|| unreachable!("no source for invalid function"));
        TargetError::limit(definition, error)
    }
}
