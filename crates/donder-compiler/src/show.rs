//! Whole-show DAG, union-find congruence closure, and execution selection.
use crate::Compiler;
mod row;
pub(crate) use row::{ArgListId, ShowNode};

use crate::ProgramConstants;
use crate::vm::Choice;
use donder_language::ir::Constant;
use donder_language::surface::{CheckedDefinition, DeclarationKind, Invocation};
#[cfg(test)]
use donder_language::values::Value;
use donder_language::{Shared, time::SampleDuration, time::SampleTime, values::Color};
use indexmap::IndexSet;
use std::collections::HashMap;
use std::sync::Arc;

/// Logical observations of one live control. IDs are local to a show.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct LiveInput {
    pub(crate) value: u32,
    pub(crate) base: u32,
    pub(crate) since: u32,
    pub(crate) snapshot: Option<u32>,
}

/// Inputs to lowering one checked application.
pub(crate) struct Binding<'p> {
    pub(crate) invocation: &'p Invocation,
    pub(crate) constants: ProgramConstants,
    pub(crate) live: Vec<LiveInput>,
}

/// Target and event references are relocations: they belong to the
/// current builder, never to a shared definition or an e-class.
pub(crate) struct Site {
    pub(crate) id: Option<u32>,
    pub(crate) start: SampleTime,
    pub(crate) duration: SampleDuration,
    pub(crate) target: u32,
    pub(crate) snapshots: Vec<usize>,
    pub(crate) voice: bool,
}

/// A stable ID for a concrete show witness. Congruence closure groups
/// equivalent witnesses by their minimum member ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub(crate) struct Id(usize);

impl From<usize> for Id {
    fn from(index: usize) -> Self {
        Self(index)
    }
}
impl From<Id> for usize {
    fn from(id: Id) -> Self {
        id.0
    }
}
impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A bound invocation waiting for show-level routing, compaction, and fusion.
pub(crate) struct PendingCall {
    pub(crate) call: crate::store::bind::BoundCall,
    pub(crate) site: Id,
}

/// Builder-local show DAG, equivalence closure, and selected witnesses.
#[derive(Default)]
pub(crate) struct Addresses {
    pub(super) nodes: IndexSet<ShowNode>,
    pub(super) arg_lists: IndexSet<Arc<[Constant]>>,
    pub(crate) pending_calls: HashMap<Id, PendingCall>,
    pub(crate) equivalents: Vec<(Id, Id)>,
    pub(crate) close_calls: Vec<(Id, Id)>,
    pub(crate) positions: HashMap<Id, (Id, usize)>,
    pub(crate) group_ids: Vec<Id>,
    pub(crate) projections: HashMap<Id, (Id, usize)>,
    pub(crate) functions: HashMap<Id, Shared<Choice>>,
    pub(crate) choices: HashMap<Id, Id>,
    pub(crate) chosen: HashMap<Id, Id>,
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) -> bool {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return false;
        }
        if ra < rb {
            self.parent[rb] = ra;
        } else {
            self.parent[ra] = rb;
        }
        true
    }
}

impl Compiler {
    pub(crate) fn find(&self, id: Id) -> Id {
        self.show.group_ids.get(id.0).copied().unwrap_or(id)
    }

    pub(crate) fn members(&self, id: Id) -> Vec<Id> {
        let class = self.find(id);
        (0..self.show.nodes.len())
            .map(Id)
            .filter(|&t| self.find(t) == class)
            .collect()
    }

    pub(crate) fn close(&mut self) {
        let n = self.show.nodes.len();
        let mut argc: Vec<Option<usize>> = vec![None; n];
        let mut ports: Vec<Option<usize>> = vec![None; n];
        let mut effect: Vec<Option<bool>> = vec![None; n];
        let mut is_call = vec![false; n];
        let mut is_signal = vec![false; n];
        let mut signature_of: Vec<Option<i64>> = vec![None; n];
        let mut well_formed = vec![false; n];

        // 1. Validate show node signatures (fixed point over DAG nodes).
        let mut changed = true;
        while changed {
            changed = false;
            for i in 0..n {
                match self.raw_node(Id(i)) {
                    ShowNode::Execute { arity, argc: a, .. } => {
                        if !well_formed[i] {
                            argc[i] = Some(*a);
                            ports[i] = Some(*arity as usize);
                            well_formed[i] = true;
                            changed = true;
                        }
                    }
                    ShowNode::Lambda { env, ports: p, .. } => {
                        if !well_formed[i] {
                            argc[i] = Some(self.db.store.env_params(*env).len());
                            ports[i] = Some(*p as usize);
                            well_formed[i] = true;
                            changed = true;
                        }
                    }
                    ShowNode::Timing(..) | ShowNode::Snapshot(..) | ShowNode::Placement { .. } => {
                        if !well_formed[i] {
                            well_formed[i] = true;
                            changed = true;
                        }
                    }
                    ShowNode::BoundArguments { arity, site, .. } => {
                        if !well_formed[i]
                            && let ShowNode::Placement { kind, .. } = self.raw_node(*site)
                        {
                            argc[i] = Some(*arity as usize);
                            effect[i] = Some(*kind == DeclarationKind::Effect);
                            well_formed[i] = true;
                            changed = true;
                        }
                    }
                    ShowNode::Slots { site, args, .. } => {
                        if !well_formed[i]
                            && let ShowNode::Placement { kind, .. } = self.raw_node(*site)
                        {
                            argc[i] = Some(self.arg_constants(*args).len());
                            effect[i] = Some(*kind == DeclarationKind::Effect);
                            well_formed[i] = true;
                            changed = true;
                        }
                    }
                    ShowNode::Invoke {
                        func,
                        argv,
                        signals,
                    } => {
                        let f = func.0;
                        let a = argv.0;
                        if let (Some(fa), Some(aa), Some(fp), Some(eff)) =
                            (argc[f], argc[a], ports[f], effect[a])
                            && fa == aa
                        {
                            if eff && fp == 0 && signals.is_empty() && !is_call[i] {
                                is_call[i] = true;
                                well_formed[i] = true;
                                changed = true;
                            } else if !eff && fp == signals.len() && !is_signal[i] {
                                is_signal[i] = true;
                                signature_of[i] = Some(-1);
                                well_formed[i] = true;
                                changed = true;
                            }
                        }
                    }
                    ShowNode::Clip { app, timing, .. } => {
                        if !well_formed[i]
                            && is_call[app.0]
                            && matches!(self.raw_node(*timing), ShowNode::Timing(..))
                        {
                            well_formed[i] = true;
                            changed = true;
                        }
                    }
                    ShowNode::Layer { .. } | ShowNode::Mix(..) | ShowNode::Black => {
                        if !is_signal[i] {
                            is_signal[i] = true;
                            signature_of[i] = Some(-1);
                            well_formed[i] = true;
                            changed = true;
                        }
                    }
                    ShowNode::Calls(xs) => {
                        if !well_formed[i] && !xs.is_empty() {
                            signature_of[i] = Some(xs.len() as i64);
                            well_formed[i] = true;
                            changed = true;
                        }
                    }
                    ShowNode::Show { output, .. } => {
                        if !well_formed[i] && is_signal[output.0] {
                            well_formed[i] = true;
                            changed = true;
                        }
                    }
                }
            }
        }
        for (i, &ok) in well_formed.iter().enumerate() {
            assert!(ok, "invalid show signature {i}");
        }

        // 2. Union declared equivalents with matching signatures and close under congruence.
        let mut uf = UnionFind::new(n);
        for &(a, b) in &self.show.equivalents {
            if signature_of[a.0].is_some() && signature_of[a.0] == signature_of[b.0] {
                uf.union(a.0, b.0);
            }
        }

        let mut mix_nodes: Vec<usize> = Vec::new();
        let mut invoke_nodes: Vec<usize> = Vec::new();
        for i in 0..n {
            match self.raw_node(Id(i)) {
                ShowNode::Mix(xs) if xs.iter().all(|c| is_signal[c.0]) => {
                    mix_nodes.push(i);
                }
                ShowNode::Invoke { signals, .. }
                    if is_signal[i] && signals.iter().all(|c| is_signal[c.0]) =>
                {
                    invoke_nodes.push(i);
                }
                _ => {}
            }
        }

        let mut mix_table: HashMap<Box<[usize]>, usize> = HashMap::new();
        let mut invoke_table: HashMap<(Id, Id, Box<[usize]>), usize> = HashMap::new();
        loop {
            let mut merged = false;
            mix_table.clear();
            for &i in &mix_nodes {
                let ShowNode::Mix(xs) = self.raw_node(Id(i)) else {
                    continue;
                };
                let key: Box<[usize]> = xs.iter().map(|c| uf.find(c.0)).collect();
                if let Some(&prev) = mix_table.get(&key) {
                    merged |= uf.union(prev, i);
                } else {
                    mix_table.insert(key, i);
                }
            }
            invoke_table.clear();
            for &i in &invoke_nodes {
                let ShowNode::Invoke {
                    func,
                    argv,
                    signals,
                } = self.raw_node(Id(i))
                else {
                    continue;
                };
                let key: Box<[usize]> = signals.iter().map(|c| uf.find(c.0)).collect();
                let full_key = (*func, *argv, key);
                if let Some(&prev) = invoke_table.get(&full_key) {
                    merged |= uf.union(prev, i);
                } else {
                    invoke_table.insert(full_key, i);
                }
            }
            if !merged {
                break;
            }
        }

        // 3. Assign stable external IDs (minimum node ID in each equivalence class).
        let mut min_id = vec![usize::MAX; n];
        for i in 0..n {
            let r = uf.find(i);
            min_id[r] = min_id[r].min(i);
        }
        self.show.group_ids = (0..n).map(|i| Id(min_id[uf.find(i)])).collect();

        // 4. Resolve demanded clip projections into closed bundle groups.
        self.show.projections.clear();
        for &(source, call) in &self.show.close_calls {
            if let Some(&(bundle, index)) = self.show.positions.get(&call) {
                let group = self.show.group_ids[bundle.0];
                self.show.projections.insert(source, (group, index));
            }
        }
    }
}

impl Compiler {
    pub(crate) fn projection(&self, id: Id) -> Option<(Id, usize)> {
        self.show.projections.get(&id).copied()
    }

    pub(crate) fn declared(&self, id: Id) -> Option<&CheckedDefinition> {
        let ShowNode::Lambda { env, .. } = *self.raw_node(id) else {
            return None;
        };
        self.db.source(env)
    }

    pub(crate) fn domain(&self, app: Id) -> Id {
        let ShowNode::Invoke { argv, .. } = *self.raw_node(app) else {
            unreachable!("clip invoke")
        };
        match *self.raw_node(argv) {
            ShowNode::BoundArguments { site, .. } | ShowNode::Slots { site, .. } => site,
            _ => unreachable!("clip arguments"),
        }
    }

    pub(crate) fn target(&self, app: Id) -> u32 {
        let ShowNode::Placement {
            target: Some(i), ..
        } = *self.raw_node(self.domain(app))
        else {
            unreachable!("clip target")
        };
        i
    }

    pub(crate) fn timing(&self, id: Id) -> (SampleTime, SampleDuration) {
        let ShowNode::Clip { timing, .. } = *self.raw_node(id) else {
            unreachable!("clip node")
        };
        let ShowNode::Timing(start, duration) = *self.raw_node(timing) else {
            unreachable!("clip time")
        };
        (
            SampleTime::from_ticks(start),
            SampleDuration::from_ticks(duration),
        )
    }
}

impl Compiler {
    /// Zero-copy playback arguments for VM binding and layout costing.
    pub(crate) fn slot_constants(&self, id: Id) -> (Option<Color>, &[Constant]) {
        let ShowNode::Invoke { argv, .. } = *self.raw_node(id) else {
            unreachable!("unbound function")
        };
        let ShowNode::Slots { dark, args, .. } = *self.raw_node(argv) else {
            unreachable!("unbound function")
        };
        (dark, self.arg_constants(args))
    }

    pub(crate) fn slot_black_ports(&self, id: Id) -> &[donder_runtime::builder::PortBlack] {
        let ShowNode::Invoke { argv, .. } = *self.raw_node(id) else {
            unreachable!("unbound function")
        };
        let ShowNode::Slots { black_ports, .. } = self.raw_node(argv) else {
            unreachable!("unbound function")
        };
        black_ports
    }

    #[cfg(test)]
    pub(crate) fn slots(&self, id: Id) -> (Option<Color>, Vec<Value>) {
        let (dark, args) = self.slot_constants(id);
        (dark, args.iter().map(|c| c.value.clone()).collect())
    }
}

impl Compiler {
    /// Only listings inspect rows outside the selected closure.
    pub(crate) fn selection(&self, id: Id) -> Option<Id> {
        self.show.chosen.get(&id).copied()
    }

    #[cfg(test)]
    pub(crate) fn show_choices(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        self.show.choices.iter().map(|(&g, &w)| (g, w))
    }

    pub(crate) fn chosen(&self, id: Id) -> Id {
        self.selection(id)
            .unwrap_or_else(|| unreachable!("no selection for demanded show term {id}"))
    }

    pub(crate) fn uses(&self, output: Id) -> Vec<(Id, usize)> {
        // Compute Sethi-Ullman buffer demand bottom-up so each node schedules
        // its highest-demand children first, minimizing peak live frame buffers
        // regardless of commutative mix or fused signal-port ordering.
        let mut demand: HashMap<Id, usize> = HashMap::new();
        let mut stack = vec![(output, false)];
        let mut seen = std::collections::HashSet::new();
        while let Some((id, exit)) = stack.pop() {
            if exit {
                let node = self.raw_node(id);
                let d = if matches!(node, ShowNode::Black) {
                    0
                } else {
                    let mut child_d: Vec<usize> = node
                        .signals()
                        .iter()
                        .map(|&input| demand[&self.chosen(input)])
                        .collect();
                    child_d.sort_unstable_by(|a, b| b.cmp(a));
                    let mut peak = child_d.len() + 1;
                    for (i, cd) in child_d.into_iter().enumerate() {
                        peak = peak.max(i + cd);
                    }
                    peak
                };
                demand.insert(id, d);
                continue;
            }
            if !seen.insert(id) {
                continue;
            }
            stack.push((id, true));
            for &input in self.raw_node(id).signals().iter().rev() {
                stack.push((self.chosen(input), false));
            }
        }

        // Rewriting can redirect an old edge to a newer representative.
        // Traverse the chosen DAG by edges, visiting higher-demand children
        // first (pushed in reverse onto the LIFO stack).
        let mut stack = vec![(output, false)];
        let mut uses = HashMap::new();
        let mut result = Vec::new();
        let mut ordered: Vec<(usize, Id)> = Vec::new();
        while let Some((id, exit)) = stack.pop() {
            if exit {
                result.push(id);
                continue;
            }
            let count = uses.entry(id).or_insert(0);
            *count += 1;
            if *count > 1 {
                continue;
            }
            stack.push((id, true));
            ordered.clear();
            for (idx, &input) in self.raw_node(id).signals().iter().enumerate() {
                ordered.push((idx, self.chosen(input)));
            }
            ordered.sort_by(|&(ia, a), &(ib, b)| {
                demand[&b].cmp(&demand[&a]).then_with(|| ia.cmp(&ib))
            });
            for &(_, child) in ordered.iter().rev() {
                stack.push((child, false));
            }
        }
        result.into_iter().map(|id| (id, uses[&id])).collect()
    }
}

#[test]
fn fusion_requires_an_exclusive_producer_and_retains_the_original() {
    let script = donder_frontend::check_script(
        "effect Solid { sample { rgb(time, 0.25, 0.5) } }
         operator Dim { param gain: float in 0.0..1.0; input x; sample { x * gain } }
         operator Tint { param gain: float in 0.0..1.0; input x; sample { x * rgb(gain, 1.0, 1.0) } }",
    )
    .unwrap()
    .script
    .into_definitions();
    let solid = &script[0];
    let dim = &script[1];
    let tint = &script[2];

    let mut m = Compiler::default();
    let solid_inv = solid.invoke(vec![], Box::default()).unwrap();
    let clip = m.clip(
        Binding {
            invocation: &solid_inv,
            constants: Default::default(),
            live: vec![],
        },
        Site {
            id: Some(1),
            start: SampleTime::from_ticks(0),
            duration: SampleDuration::from_ticks(1_000_000),
            target: 0,
            snapshots: vec![],
            voice: false,
        },
    );
    let layer = m.layer(0, true, [clip]);

    // Case 1: shared producer (`shared_in`) consumed by both `shared_fx` and `shared_mix`.
    let dim_inv = dim.invoke(vec![Value::Float(0.5)], Box::default()).unwrap();
    let tint_inv = tint
        .invoke(vec![Value::Float(0.75)], Box::default())
        .unwrap();
    let shared_in = m.apply(
        Binding {
            invocation: &dim_inv,
            constants: Default::default(),
            live: vec![],
        },
        None,
        vec![layer],
    );
    let shared_fx = m.apply(
        Binding {
            invocation: &tint_inv,
            constants: Default::default(),
            live: vec![],
        },
        None,
        vec![shared_in],
    );
    let shared_mix = m.add_node(ShowNode::Mix(Box::new([shared_fx, shared_in])));

    // Case 2: exclusive producer (`excl_source`) consumed only by `excl_op`.
    let excl_dim_inv = dim
        .invoke(vec![Value::Float(0.25)], Box::default())
        .unwrap();
    let excl_source = m.apply(
        Binding {
            invocation: &excl_dim_inv,
            constants: Default::default(),
            live: vec![],
        },
        None,
        vec![layer],
    );
    let excl_op = m.apply(
        Binding {
            invocation: &tint_inv,
            constants: Default::default(),
            live: vec![],
        },
        None,
        vec![excl_source],
    );
    let out = m.add_node(ShowNode::Mix(Box::new([shared_mix, excl_op])));
    m.root(out, [layer, clip]);
    m.saturate(None);

    // `shared_fx` must NOT have a fused alternative taking `layer` directly.
    let shared_members = m.members(shared_fx);
    assert!(
        !shared_members.iter().any(|&id| {
            matches!(m.raw_node(id), ShowNode::Invoke { signals, .. } if signals.as_ref() == [layer])
        }),
        "shared producer should not be fused"
    );

    // `excl_op` MUST have both the fused alternative (taking `layer` directly) AND retain the unfused original.
    let excl_members = m.members(excl_op);
    let has_fused = excl_members.iter().any(|&id| {
        matches!(m.raw_node(id), ShowNode::Invoke { signals, .. } if signals.as_ref() == [layer])
    });
    let has_unfused = excl_members.iter().any(|&id| {
        matches!(
            m.raw_node(id),
            ShowNode::Invoke { signals, .. }
                if signals.len() == 1 && m.find(signals[0]) == m.find(excl_source)
        )
    });
    assert!(
        has_fused,
        "exclusive producer should produce fused alternative"
    );
    assert!(has_unfused, "original unfused operator should be retained");
}
