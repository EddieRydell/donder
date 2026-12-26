//! Pure-Rust show signal routing, port compaction, bypass elimination,
//! packaging, and 4-step exclusive-producer fusion over [`crate::ir::Arena`].
use crate::{
    Compiler,
    ir::{
        EnvId, TermId,
        bind::{self, BoundCall},
    },
    show::{Id, ShowNode},
};
use donder_language::{ir::Constant, values::Color};
use indexmap::IndexSet;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct NormId(usize);

#[derive(Clone, PartialEq, Eq, Hash)]
enum NormKey {
    Black,
    Layer(Id),
    Mix(NormId, NormId),
    Op {
        root: TermId,
        env: EnvId,
        arity: u32,
        dark: Option<Color>,
        site: Id,
        values: Box<[Constant]>,
        inputs: Box<[NormId]>,
    },
}

struct OpMeta {
    body: BoundCall,
    inlineable: Box<[bool]>,
    site: Id,
}

struct Router {
    nodes: IndexSet<NormKey>,
    ops: HashMap<NormId, OpMeta>,
    black: NormId,
}

impl Router {
    fn new() -> Self {
        let mut nodes = IndexSet::new();
        let (idx, _) = nodes.insert_full(NormKey::Black);
        Self {
            nodes,
            ops: HashMap::new(),
            black: NormId(idx),
        }
    }

    fn intern(&mut self, key: NormKey) -> NormId {
        let (idx, _) = self.nodes.insert_full(key);
        NormId(idx)
    }

    fn key(&self, id: NormId) -> &NormKey {
        self.nodes
            .get_index(id.0)
            .unwrap_or_else(|| unreachable!("invalid NormId"))
    }

    fn combine(&mut self, a: NormId, b: NormId) -> NormId {
        if a == self.black {
            b
        } else if b == self.black {
            a
        } else {
            self.intern(NormKey::Mix(a, b))
        }
    }

    fn resolve_site(
        &mut self,
        arena: &mut crate::ir::Arena,
        cache: &mut bind::BindCache,
        call: &BoundCall,
        site: Id,
        xs: &[NormId],
    ) -> NormId {
        let mut first_seen: HashMap<NormId, i32> = HashMap::new();
        let mut labels: Vec<i32> = Vec::with_capacity(xs.len());
        for (i, &x) in xs.iter().enumerate() {
            if x == self.black {
                labels.push(-1);
            } else if let Some(&pos) = first_seen.get(&x) {
                labels.push(pos);
            } else {
                first_seen.insert(x, i as i32);
                labels.push(i as i32);
            }
        }
        let (compacted, live_ports) = bind::connect(arena, call, &labels);
        let ys: Vec<NormId> = live_ports.into_iter().map(|p| xs[p]).collect();

        if let Some(resp) = bind::response(arena, &compacted) {
            return if resp < 0 {
                self.black
            } else {
                ys[resp as usize]
            };
        }

        let dark_call = bind::supply_black(arena, &compacted, -1);
        let dark = bind::observed_color(arena, &dark_call);
        let pkg = bind::package(arena, &compacted, cache);
        let inlineable: Box<[bool]> = (0..compacted.arity)
            .map(|p| bind::inlineable(arena, compacted.root, compacted.arity, p))
            .collect();

        let id = self.intern(NormKey::Op {
            root: pkg.root,
            env: pkg.env,
            arity: pkg.arity,
            dark,
            site,
            values: pkg.values.into_boxed_slice(),
            inputs: ys.into_boxed_slice(),
        });
        self.ops.entry(id).or_insert(OpMeta {
            body: compacted,
            inlineable,
            site,
        });
        id
    }
}

impl Compiler {
    pub(crate) fn saturate(&mut self, listing: Option<&mut String>) {
        // 1. Locate Show root.
        let mut show_output = None;
        for i in 0..self.node_count() {
            let id = Id::from(i);
            if let ShowNode::Show { output, .. } = *self.raw_node(id) {
                assert!(show_output.is_none(), "expected one show");
                show_output = Some(output);
            }
        }
        let output_id = show_output.unwrap_or_else(|| unreachable!("expected one show"));

        // 2. Resolve signal DAG bottom-up, then release remaining PendingCalls.
        let mut router = Router::new();
        let mut normal_of: HashMap<Id, NormId> = HashMap::new();
        let mut source_position: HashMap<NormId, usize> = HashMap::new();
        let root_norm =
            self.resolve_signal(output_id, &mut router, &mut normal_of, &mut source_position);
        self.show.pending_calls.clear();
        self.show.pending_calls.shrink_to_fit();

        // 4. Count distinct consumers on the live post-normalization DAG.
        let mut consumers: HashMap<NormId, HashSet<(NormId, usize)>> = HashMap::new();
        let mut visited: HashSet<NormId> = HashSet::new();
        let mut live_ops: Vec<NormId> = Vec::new();
        let mut stack = vec![root_norm];
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            match router.key(id).clone() {
                NormKey::Mix(a, b) => {
                    consumers.entry(a).or_default().insert((id, 0));
                    consumers.entry(b).or_default().insert((id, 1));
                    stack.push(a);
                    stack.push(b);
                }
                NormKey::Op { inputs, .. } => {
                    live_ops.push(id);
                    for (i, &child) in inputs.iter().enumerate() {
                        consumers.entry(child).or_default().insert((id, i));
                        stack.push(child);
                    }
                }
                NormKey::Black | NormKey::Layer(_) => {}
            }
        }

        // 5. Four-step exclusive-producer fusion.
        let mut current: HashMap<NormId, NormId> = live_ops.iter().map(|&id| (id, id)).collect();
        let mut fusion_equivalents: Vec<(NormId, NormId)> = Vec::new();
        let mut fusion_count = 0u32;

        for _step in 0..4 {
            let mut best: Option<(usize, usize, NormId, NormId, NormId)> = None;
            for &base_call in &live_ops {
                let Some(&cur_t) = current.get(&base_call) else {
                    continue;
                };
                let Some(meta_t) = router.ops.get(&cur_t) else {
                    continue;
                };
                let NormKey::Op { inputs, .. } = router.key(cur_t) else {
                    continue;
                };
                let site_pos = source_position
                    .get(&base_call)
                    .copied()
                    .unwrap_or(usize::MAX);
                for (i, &source) in inputs.iter().enumerate() {
                    if !meta_t.inlineable[i] {
                        continue;
                    }
                    if consumers.get(&source).is_none_or(|c| c.len() != 1) {
                        continue;
                    }
                    let Some(&cur_u) = current.get(&source) else {
                        continue;
                    };
                    if !router.ops.contains_key(&cur_u) {
                        continue;
                    }
                    let candidate = (site_pos, i, base_call, cur_t, cur_u);
                    if best
                        .as_ref()
                        .is_none_or(|b| (candidate.0, candidate.1) < (b.0, b.1))
                    {
                        best = Some(candidate);
                    }
                }
            }
            let Some((_, port, base_call, cur_t, cur_u)) = best else {
                break;
            };
            let (xs, site_t, body_t, body_u) = {
                let NormKey::Op {
                    inputs: t_inputs, ..
                } = router.key(cur_t)
                else {
                    unreachable!("fusion consumer must be Op");
                };
                let NormKey::Op {
                    inputs: u_inputs, ..
                } = router.key(cur_u)
                else {
                    unreachable!("fusion producer must be Op");
                };
                let mut flat = Vec::with_capacity(t_inputs.len() - 1 + u_inputs.len());
                for (j, &x) in t_inputs.iter().enumerate() {
                    if j != port {
                        flat.push(x);
                    }
                }
                flat.extend_from_slice(u_inputs);
                let meta_t = &router.ops[&cur_t];
                let meta_u = &router.ops[&cur_u];
                (flat, meta_t.site, meta_t.body.clone(), meta_u.body.clone())
            };
            let fused = bind::fuse(&mut self.db.arena, &body_t, port, &body_u)
                .unwrap_or_else(|| unreachable!("inlineable fusion failed"));
            let v = router.resolve_site(
                &mut self.db.arena,
                &mut self.db.bind_cache,
                &fused,
                site_t,
                &xs,
            );
            fusion_equivalents.push((base_call, v));
            current.insert(base_call, v);
            fusion_count += 1;
        }

        // 5. Emit normalized/fused signals directly into `self.show`.
        let mut exported_norm: HashMap<NormId, Id> = HashMap::new();
        let _ = self.export_norm(root_norm, &router, &mut exported_norm);
        let mut norm_pairs: Vec<(Id, NormId)> = normal_of.into_iter().collect();
        norm_pairs.sort_unstable_by_key(|&(orig_id, _)| orig_id);
        for (orig_id, norm_id) in norm_pairs {
            let norm_show_id = self.export_norm(norm_id, &router, &mut exported_norm);
            if norm_show_id != orig_id {
                self.show.equivalents.push((orig_id, norm_show_id));
            }
        }
        for (base_id, fused_id) in fusion_equivalents {
            let base_show_id = self.export_norm(base_id, &router, &mut exported_norm);
            let fused_show_id = self.export_norm(fused_id, &router, &mut exported_norm);
            self.show.equivalents.push((base_show_id, fused_show_id));
        }

        self.specialize(fusion_count, listing);
        self.close();
    }

    fn export_norm(
        &mut self,
        norm_id: NormId,
        router: &Router,
        exported: &mut HashMap<NormId, Id>,
    ) -> Id {
        let mut stack: Vec<(NormId, bool)> = vec![(norm_id, false)];
        while let Some((cur, post)) = stack.pop() {
            if exported.contains_key(&cur) {
                continue;
            }
            if !post {
                match router.key(cur) {
                    NormKey::Black => {
                        let id = self.add_node(ShowNode::Black);
                        exported.insert(cur, id);
                    }
                    NormKey::Layer(id) => {
                        exported.insert(cur, *id);
                    }
                    NormKey::Mix(a, b) => {
                        stack.push((cur, true));
                        stack.push((*b, false));
                        stack.push((*a, false));
                    }
                    NormKey::Op { inputs, .. } => {
                        stack.push((cur, true));
                        for &child in inputs.iter().rev() {
                            stack.push((child, false));
                        }
                    }
                }
            } else {
                let id = match router.key(cur) {
                    NormKey::Mix(a, b) => {
                        self.add_node(ShowNode::Mix(Box::new([exported[a], exported[b]])))
                    }
                    NormKey::Op {
                        root,
                        env,
                        arity,
                        dark,
                        site,
                        values,
                        inputs,
                    } => {
                        let lam = self.add_node(ShowNode::Lambda {
                            root: Some(*root),
                            env: *env,
                            ports: *arity,
                        });
                        let args = self.intern_args(values.to_vec());
                        let slots = self.add_node(ShowNode::Slots {
                            dark: *dark,
                            site: *site,
                            args,
                        });
                        let signals: Box<[Id]> = inputs.iter().map(|i| exported[i]).collect();
                        self.add_node(ShowNode::Invoke {
                            func: lam,
                            argv: slots,
                            signals,
                        })
                    }
                    NormKey::Black | NormKey::Layer(_) => unreachable!(),
                };
                exported.insert(cur, id);
            }
        }
        exported[&norm_id]
    }

    fn resolve_signal(
        &mut self,
        id: Id,
        router: &mut Router,
        memo: &mut HashMap<Id, NormId>,
        source_position: &mut HashMap<NormId, usize>,
    ) -> NormId {
        if let Some(&norm) = memo.get(&id) {
            return norm;
        }
        let norm = match self.raw_node(id) {
            ShowNode::Black => router.black,
            ShowNode::Layer { enabled, sites, .. } => {
                if *enabled && !sites.is_empty() {
                    router.intern(NormKey::Layer(id))
                } else {
                    router.black
                }
            }
            ShowNode::Mix(children) => {
                let children = children.clone();
                let mut acc = router.black;
                for &child in children.iter() {
                    let b = self.resolve_signal(child, router, memo, source_position);
                    acc = router.combine(acc, b);
                }
                acc
            }
            ShowNode::Invoke { signals, .. } => {
                let signals = signals.clone();
                let mut xs = Vec::with_capacity(signals.len());
                for &child in signals.iter() {
                    xs.push(self.resolve_signal(child, router, memo, source_position));
                }
                let pending = self
                    .show
                    .pending_calls
                    .remove(&id)
                    .unwrap_or_else(|| unreachable!("missing pending call for signal"));
                router.resolve_site(
                    &mut self.db.arena,
                    &mut self.db.bind_cache,
                    &pending.call,
                    pending.site,
                    &xs,
                )
            }
            other => unreachable!("unexpected signal node {other:?}"),
        };
        memo.insert(id, norm);
        let pos = usize::from(id);
        source_position
            .entry(norm)
            .and_modify(|p| *p = (*p).min(pos))
            .or_insert(pos);
        norm
    }
}
