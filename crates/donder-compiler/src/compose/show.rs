//! Pure-Rust show signal routing, port compaction, bypass elimination,
//! packaging, and 4-step exclusive-producer fusion over [`crate::ir::Arena`].
//! Only lightweight show-level tokens cross into `egglog` for congruence and extraction.
use crate::{
    Compiler,
    equations::{self, checked},
    ir::{
        EnvId, TermId,
        bind::{self, BoundCall, PackagedCall},
    },
    optimize::native::Datum,
    show::{Head, Id},
};
use donder_language::{
    ir::Constant,
    values::{Color, Value},
};
use egglog::{Value as Handle, prelude::*, sort::VecContainer};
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
        // 1. Locate Show root and all Clips.
        let mut show_output = None;
        let mut clip_apps: Vec<(Id, Id)> = Vec::new();
        for i in 0..self.nodes().len() {
            let id = Id::from(i);
            let row = self.node(id);
            match row.head {
                Head::Show => {
                    assert!(show_output.is_none(), "expected one show");
                    show_output = Some(row.children[0]);
                }
                Head::Clip(..) => {
                    clip_apps.push((id, row.children[0]));
                }
                _ => {}
            }
        }
        let output_id = show_output.unwrap_or_else(|| unreachable!("expected one show"));

        // 2. Package all clip effects (`routes.egg:21-25`).
        let mut closed_clips: Vec<(Id, Id, PackagedCall)> = Vec::with_capacity(clip_apps.len());
        for (_, src_app_id) in clip_apps {
            let pending = self
                .show
                .pending_calls
                .get(&src_app_id)
                .unwrap_or_else(|| unreachable!("missing pending call for clip"));
            let pkg = bind::package(&mut self.db.arena, &pending.call, &mut self.db.bind_cache);
            closed_clips.push((src_app_id, pending.site, pkg));
        }

        // 3. Resolve signal DAG bottom-up (`signals.egg:9-26`, `show.egg:42-48`, `routes.egg:27-73`).
        let mut router = Router::new();
        let mut normal_of: HashMap<Id, NormId> = HashMap::new();
        let mut source_position: HashMap<NormId, usize> = HashMap::new();
        let root_norm =
            self.resolve_signal(output_id, &mut router, &mut normal_of, &mut source_position);

        // 4. Count distinct consumers on the live post-normalization DAG (`signals.egg:39-48`).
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

        // 5. Four-step exclusive-producer fusion (`signals.egg:50-88`, `routes.egg:75-83`).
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

        // 6. Export lightweight show-level tokens (NO lexical Term ASTs!) in one batch.
        let clip_handles: Vec<(Handle, Handle, PackagedCall)> = closed_clips
            .into_iter()
            .map(|(src, site, pkg)| (self.term(src), self.term(site), pkg))
            .collect();
        let norm_pairs: Vec<(Handle, NormId)> = normal_of
            .into_iter()
            .map(|(orig_id, norm_id)| (self.term(orig_id), norm_id))
            .collect();
        let mut layer_handles: HashMap<Id, Handle> = HashMap::new();
        let mut site_handles: HashMap<Id, Handle> = HashMap::new();
        for i in 0..router.nodes.len() {
            match router.key(NormId(i)) {
                NormKey::Layer(id) => {
                    layer_handles.insert(*id, self.term(*id));
                }
                NormKey::Op { site, .. } => {
                    site_handles.insert(*site, self.term(*site));
                }
                _ => {}
            }
        }

        let mut recorded_lambdas: Vec<(Handle, TermId, EnvId, Handle, u32)> = Vec::new();
        checked(self.db.eg.update(|mut db| {
            let void_datum = db.base_to_value(Datum::new(Value::Void));
            let empty_signals = db.container_to_value(VecContainer {
                do_rebuild: true,
                data: Vec::new(),
            });

            // Export closed clips (`CloseCall`).
            for (src_h, site_h, pkg) in clip_handles {
                let tok = db.base_to_value(Datum::new(Value::Int(pkg.root.0 as i32)));
                let root_h = db.add("Const", (tok,))?;
                let env_h = self.db.envs.export_env(&self.db.arena, pkg.env, &mut db)?;
                let lam = db.add("Lambda", (root_h, env_h, i64::from(pkg.arity)))?;
                recorded_lambdas.push((lam, pkg.root, pkg.env, env_h, pkg.arity));
                let vs_data: Vec<Handle> = pkg
                    .values
                    .into_iter()
                    .map(|c| db.base_to_value(Datum(c)))
                    .collect();
                let vs = db.container_to_value(VecContainer {
                    do_rebuild: false,
                    data: vs_data,
                });
                let slots = db.add("Slots", (void_datum, site_h, vs))?;
                let closed = db.add("Invoke", (lam, slots, empty_signals))?;
                db.add("CloseCall", (src_h, closed))?;
            }

            // Export normalized and fused signals on demand.
            let mut exported_norm: HashMap<NormId, Handle> = HashMap::new();
            let mut export_norm = |norm_id: NormId,
                                   db: &mut FullState<'_, '_>,
                                   exported: &mut HashMap<NormId, Handle>,
                                   lambdas: &mut Vec<(Handle, TermId, EnvId, Handle, u32)>|
             -> Result<Handle, egglog::Error> {
                let mut stack: Vec<(NormId, bool)> = vec![(norm_id, false)];
                while let Some((cur, post)) = stack.pop() {
                    if exported.contains_key(&cur) {
                        continue;
                    }
                    if !post {
                        match router.key(cur) {
                            NormKey::Black => {
                                let h = db.add("Black", egglog::RawValues(vec![]))?;
                                exported.insert(cur, h);
                            }
                            NormKey::Layer(id) => {
                                exported.insert(cur, layer_handles[id]);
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
                        let h = match router.key(cur) {
                            NormKey::Mix(a, b) => {
                                let vec = db.container_to_value(VecContainer {
                                    do_rebuild: true,
                                    data: vec![exported[a], exported[b]],
                                });
                                db.add("Mix", (vec,))?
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
                                let tok = db.base_to_value(Datum::new(Value::Int(root.0 as i32)));
                                let root_h = db.add("Const", (tok,))?;
                                let env_h = self.db.envs.export_env(&self.db.arena, *env, db)?;
                                let lam = db.add("Lambda", (root_h, env_h, i64::from(*arity)))?;
                                lambdas.push((lam, *root, *env, env_h, *arity));
                                let dark_h = match dark {
                                    Some(c) => db.base_to_value(Datum::new(Value::Color(*c))),
                                    None => void_datum,
                                };
                                let vs_data: Vec<Handle> = values
                                    .iter()
                                    .map(|c| db.base_to_value(Datum(c.clone())))
                                    .collect();
                                let vs = db.container_to_value(VecContainer {
                                    do_rebuild: false,
                                    data: vs_data,
                                });
                                let slots = db.add("Slots", (dark_h, site_handles[site], vs))?;
                                let xs_data: Vec<Handle> =
                                    inputs.iter().map(|i| exported[i]).collect();
                                let xs = db.container_to_value(VecContainer {
                                    do_rebuild: true,
                                    data: xs_data,
                                });
                                db.add("Invoke", (lam, slots, xs))?
                            }
                            NormKey::Black | NormKey::Layer(_) => unreachable!(),
                        };
                        exported.insert(cur, h);
                    }
                }
                Ok(exported[&norm_id])
            };

            let _ = export_norm(
                root_norm,
                &mut db,
                &mut exported_norm,
                &mut recorded_lambdas,
            )?;
            for (orig_h, norm_id) in norm_pairs {
                let norm_h =
                    export_norm(norm_id, &mut db, &mut exported_norm, &mut recorded_lambdas)?;
                if norm_h != orig_h {
                    db.add("Equivalent", (orig_h, norm_h))?;
                }
            }
            for (base_id, fused_id) in fusion_equivalents {
                let base_h =
                    export_norm(base_id, &mut db, &mut exported_norm, &mut recorded_lambdas)?;
                let fused_h =
                    export_norm(fused_id, &mut db, &mut exported_norm, &mut recorded_lambdas)?;
                db.add("Equivalent", (base_h, fused_h))?;
            }
            Ok(())
        }));

        for (lam, root, env, env_h, arity) in recorded_lambdas {
            self.show
                .lambda_bodies
                .insert(lam, (root, env, env_h, arity));
        }

        equations::saturate(&mut self.db.eg, "describe");

        self.index_calls();
        self.specialize(fusion_count, listing);
        self.close();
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
        let row = self.node(id);
        let norm = match row.head {
            Head::Black => router.black,
            Head::Layer(_, enabled) => {
                if enabled && !row.children.is_empty() {
                    router.intern(NormKey::Layer(id))
                } else {
                    router.black
                }
            }
            Head::Mix => {
                let mut acc = router.black;
                for &child in row.children.iter() {
                    let b = self.resolve_signal(child, router, memo, source_position);
                    acc = router.combine(acc, b);
                }
                acc
            }
            Head::Invoke => {
                let mut xs = Vec::with_capacity(row.signals().len());
                for &child in row.signals() {
                    xs.push(self.resolve_signal(child, router, memo, source_position));
                }
                let (call, site) = {
                    let pending = self
                        .show
                        .pending_calls
                        .get(&id)
                        .unwrap_or_else(|| unreachable!("missing pending call for signal"));
                    (pending.call.clone(), pending.site)
                };
                router.resolve_site(
                    &mut self.db.arena,
                    &mut self.db.bind_cache,
                    &call,
                    site,
                    &xs,
                )
            }
            other => unreachable!("unexpected signal head {other:?}"),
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
