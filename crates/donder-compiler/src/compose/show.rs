//! Unified show-level `Signal` + `Term` equality saturation over `donder-esat`.
//!
//! Imports the show's signal DAG (`Black`, `Layer`, `Mix`, `Operator`) and all
//! operator `Term` bodies into one `oatlog` `Theory`. Confluent `Signal` rules
//! (`SigMix` commutativity, black identity, idempotence) and cross-sort
//! `Term -> Signal` rules (black/bypass collapse) settle inside `canonicalize()`
//! alongside `Term` equality saturation. Non-destructive exclusive-producer
//! `Op(Op)` and `Op(Mix)` fusion explore fused operators while retaining unfused
//! alternatives for VM cost extraction.
use crate::{
    Compiler,
    database::Database,
    ir::{
        EnvId, TermId,
        bind::{self, BoundCall},
    },
    optimize::search::{self, ExportMaps},
    show::{Id, ShowNode},
};
use donder_esat::{
    engine::{SearchInterner, Signal, SignalVec, Term, Theory},
    runtime::{EclassProvider, Relation},
};
use donder_language::{ir::Constant, values::Color};
use donder_runtime::builder::PortBlack;
use indexmap::IndexSet;
use std::collections::{HashMap, HashSet};

const MAX_FUSIONS: u32 = 32;

#[derive(Clone, PartialEq, Eq, Hash)]
struct OpSpecKey {
    root: TermId,
    env: EnvId,
    arity: u32,
    dark: Option<Color>,
    black_ports: Box<[PortBlack]>,
    finite_nonneg: bool,
    site: Id,
    values: Box<[Constant]>,
}

struct OpRecord {
    body: BoundCall,
    inlineable: Box<[bool]>,
    pkg_root: TermId,
    pkg_env: EnvId,
    pkg_arity: u32,
    pkg_values: Box<[Constant]>,
    dark: Option<Color>,
    black_ports: Box<[PortBlack]>,
    finite_nonneg: bool,
    site: Id,
}

struct SignalSession {
    layers: IndexSet<Id>,
    op_specs: IndexSet<OpSpecKey>,
    op_records: Vec<OpRecord>,
    next_op_env: i64,
    maps: ExportMaps,
}

impl SignalSession {
    fn new() -> Self {
        Self {
            layers: IndexSet::new(),
            op_specs: IndexSet::new(),
            op_records: Vec::new(),
            next_op_env: 0,
            maps: ExportMaps::default(),
        }
    }

    fn is_sig_nonneg(theory: &Theory, s: Signal) -> bool {
        let cs = theory.uf.signal_.find_imm(s);
        theory
            .sig_nonneg_
            .iter_all()
            .any(|(x,)| theory.uf.signal_.find_imm(x) == cs)
    }

    fn intern_mix(&mut self, theory: &mut Theory, a: Signal, b: Signal) -> Signal {
        let black = theory.find(theory.global_sig_black());
        let fa = theory.find(a);
        let fb = theory.find(b);
        if fa == black {
            return fb;
        }
        if fb == black || fa == fb {
            return fa;
        }
        let s = theory.make();
        theory.insert_sig_mix((fa, fb, s));
        s
    }

    fn intern_layer(&mut self, theory: &mut Theory, layer_id: Id) -> Signal {
        let (idx, _) = self.layers.insert_full(layer_id);
        let s = theory.make();
        theory.insert_sig_layer((idx as i64, s));
        s
    }

    fn insert_op(
        &mut self,
        db: &mut Database,
        theory: &mut Theory,
        interner: &mut SearchInterner,
        call: &BoundCall,
        site: Id,
        raw_inputs: &[Signal],
    ) -> Signal {
        // Settle confluent `SigLayer`/`SigMix` `SigNonneg` and identity rules
        // before querying `theory.find` or `is_sig_nonneg` on input signals.
        theory.canonicalize(interner);
        let sig_black = theory.find(theory.global_sig_black());
        let mut first_seen: HashMap<Signal, i32> = HashMap::new();
        let mut labels: Vec<i32> = Vec::with_capacity(raw_inputs.len());
        let mut canon_inputs: Vec<Signal> = Vec::with_capacity(raw_inputs.len());
        for (i, &raw) in raw_inputs.iter().enumerate() {
            let x = theory.find(raw);
            canon_inputs.push(x);
            if x == sig_black {
                labels.push(-1);
            } else if let Some(&pos) = first_seen.get(&x) {
                labels.push(pos);
            } else {
                first_seen.insert(x, i as i32);
                labels.push(i as i32);
            }
        }

        let (compacted, live_ports) = bind::connect(&mut db.arena, call, &labels);
        let ys: Vec<Signal> = live_ports.into_iter().map(|p| canon_inputs[p]).collect();

        if let Some(resp) = bind::response(&db.arena, &compacted) {
            return if resp < 0 {
                sig_black
            } else {
                ys[resp as usize]
            };
        }

        let inputs_nonneg = ys.iter().all(|&y| Self::is_sig_nonneg(theory, y));

        let dark_call = bind::supply_black(&mut db.arena, &compacted, -1);
        let mut dark = bind::observed_color(&db.arena, &dark_call);
        let mut probe_roots: Vec<(TermId, bool)> = Vec::new();
        let dark_probe = if dark.is_none() {
            let dark_pkg = bind::package(&mut db.arena, &dark_call, &mut db.bind_cache);
            let idx = probe_roots.len();
            probe_roots.push((dark_pkg.root, true));
            Some((idx, dark_pkg.values))
        } else {
            None
        };
        let mut probe_ports: Vec<(usize, usize)> = Vec::new();
        let mut responses: Vec<Option<i32>> = if compacted.arity >= 2 {
            let arity = compacted.arity as usize;
            let mut responses = vec![None; arity];
            for (p, resp) in responses.iter_mut().enumerate() {
                let sub = bind::supply_black(&mut db.arena, &compacted, p as i32);
                if let Some(r) = bind::response(&db.arena, &sub) {
                    *resp = Some(r);
                } else {
                    let sub_pkg = bind::package(&mut db.arena, &sub, &mut db.bind_cache);
                    probe_ports.push((p, probe_roots.len()));
                    probe_roots.push((sub_pkg.root, inputs_nonneg));
                }
            }
            responses
        } else {
            Vec::new()
        };
        if !probe_roots.is_empty() {
            let opts = db.probe_black_ports(&probe_roots);
            if let Some((idx, dark_values)) = dark_probe {
                dark = bind::observed_color_root(&db.arena, opts[idx], &dark_values);
            }
            for (p, idx) in probe_ports {
                let opt = opts[idx];
                responses[p] = if opt == db.arena.common.black {
                    Some(-1)
                } else {
                    bind::direct_port(&db.arena, opt).map(|r| r as i32)
                };
            }
        }
        let black_ports: Box<[PortBlack]> = if compacted.arity >= 2 {
            responses
                .into_iter()
                .enumerate()
                .map(|(p, resp)| match resp {
                    Some(r) if r < 0 => PortBlack::Black,
                    Some(r) => {
                        let r = r as usize;
                        PortBlack::PassThrough(if r < p { r } else { r + 1 })
                    }
                    None => PortBlack::Run,
                })
                .collect()
        } else {
            Box::new([])
        };
        let pkg = bind::package(&mut db.arena, &compacted, &mut db.bind_cache);
        let inlineable: Box<[bool]> = (0..compacted.arity)
            .map(|p| bind::inlineable(&db.arena, compacted.root, compacted.arity, p))
            .collect();

        // Reuse `db.selected` (memoized `Term` e-sat) so operator bodies are never
        // saturated twice across `compose/show.rs` and `specialize.rs`, while still
        // feeding e-sat-proven `$black` / `Read(Current)` collapses into `Signal` rules.
        let opt_root = db.optimize_bodies(&[(pkg.root, inputs_nonneg)])[0][0];

        let key = OpSpecKey {
            root: pkg.root,
            env: pkg.env,
            arity: pkg.arity,
            dark,
            black_ports: black_ports.clone(),
            finite_nonneg: inputs_nonneg,
            site,
            values: pkg.values.clone().into_boxed_slice(),
        };
        let (idx, inserted) = self.op_specs.insert_full(key);
        if inserted {
            self.op_records.push(OpRecord {
                body: compacted,
                inlineable,
                pkg_root: pkg.root,
                pkg_env: pkg.env,
                pkg_arity: pkg.arity,
                pkg_values: pkg.values.clone().into_boxed_slice(),
                dark,
                black_ports,
                finite_nonneg: inputs_nonneg,
                site,
            });
        }
        let op_key = idx as i64;

        // Export `opt_root` into the `Signal` `Theory` under an isolated `Env` so
        // bound identity parameter values (`0.0` / `1.0`) collapse natively inside
        // `oatlog`'s `canonicalize()` (e.g. `HueShift(src, 0.0) -> src`).
        let op_env = theory.make();
        let env_idx = self.next_op_env;
        self.next_op_env += 1;
        theory.insert_body_env((env_idx, op_env));
        let zero_term = theory.global_zero();
        let one_term = theory.global_one();
        for (slot, val) in pkg.values.iter().enumerate() {
            let pk = db.arena.param_key(pkg.env, slot as u32);
            if pk.domain == donder_language::ir::Domain::PARAM {
                let ty_id = interner.intern_ty(&pk.ty);
                let bounds = pk.bounds.intersect(donder_esat::Band::datum(&val.value));
                interner.register_param(
                    op_env.0,
                    slot as u32,
                    ty_id,
                    donder_esat::stage(pk.domain),
                    donder_esat::engine::is_varying_domain(pk.domain),
                    bounds,
                );
                self.maps.copied_params.insert((op_env, slot as u32));
                match val.value {
                    donder_language::values::Value::Float(0.0) => {
                        theory.insert_sig_param_val((op_env, slot as i64, zero_term));
                    }
                    donder_language::values::Value::Float(1.0) => {
                        theory.insert_sig_param_val((op_env, slot as i64, one_term));
                    }
                    _ => {}
                }
            }
        }
        let body_term = search::export_term_scoped(
            &db.arena,
            opt_root,
            (pkg.env, op_env),
            inputs_nonneg,
            theory,
            interner,
            &mut self.maps,
        );

        let sv = theory.intern_signal_vec(ys.clone());
        for (p, &y) in ys.iter().enumerate() {
            theory.insert_sig_port((sv, p as i64, y));
        }
        let s = theory.make();
        theory.insert_sig_op((op_key, body_term, sv, s));
        theory.canonicalize(interner);
        s
    }
}

#[derive(Clone)]
enum SigWitness {
    Layer(usize),
    Mix(Signal, Signal),
    Op {
        op_key: usize,
        sv: SignalVec,
        inputs: Vec<Signal>,
    },
}

struct LiveSignalGraph {
    witnesses: HashMap<Signal, Vec<SigWitness>>,
    children: HashMap<Signal, Vec<Signal>>,
}

impl LiveSignalGraph {
    fn collect(theory: &Theory, root: Signal) -> Self {
        let uf = &theory.uf.signal_;
        let sig_black = uf.find_imm(theory.global_sig_black());
        let mut all_witnesses: HashMap<Signal, Vec<SigWitness>> = HashMap::new();
        let mut seen_layer: HashSet<(Signal, usize)> = HashSet::new();
        for (idx, s) in theory.sig_layer_.iter_all() {
            let cs = uf.find_imm(s);
            if cs != sig_black && seen_layer.insert((cs, idx as usize)) {
                all_witnesses
                    .entry(cs)
                    .or_default()
                    .push(SigWitness::Layer(idx as usize));
            }
        }
        let mut seen_mix: HashSet<(Signal, Signal, Signal)> = HashSet::new();
        for (a, b, s) in theory.sig_mix_.iter_all() {
            let cs = uf.find_imm(s);
            let fa = uf.find_imm(a);
            let fb = uf.find_imm(b);
            if cs == sig_black || fa == sig_black || fb == sig_black || fa == cs || fb == cs {
                continue;
            }
            let (lo, hi) = if fa <= fb { (fa, fb) } else { (fb, fa) };
            if seen_mix.insert((cs, lo, hi)) {
                all_witnesses
                    .entry(cs)
                    .or_default()
                    .push(SigWitness::Mix(lo, hi));
            }
        }
        let mut seen_op: HashSet<(Signal, usize, Vec<Signal>)> = HashSet::new();
        for (op_key, _body, sv, s) in theory.sig_op_.iter_all() {
            let cs = uf.find_imm(s);
            if cs == sig_black {
                continue;
            }
            let inputs: Vec<Signal> = theory
                .get_signal_vec(sv)
                .iter()
                .map(|&c| uf.find_imm(c))
                .collect();
            if inputs.contains(&cs) {
                continue;
            }
            if seen_op.insert((cs, op_key as usize, inputs.clone())) {
                all_witnesses.entry(cs).or_default().push(SigWitness::Op {
                    op_key: op_key as usize,
                    sv,
                    inputs,
                });
            }
        }

        let root_c = uf.find_imm(root);
        let mut reachable: HashSet<Signal> = HashSet::new();
        let mut stack = vec![root_c];
        while let Some(c) = stack.pop() {
            if c == sig_black || !reachable.insert(c) {
                continue;
            }
            if let Some(ws) = all_witnesses.get(&c) {
                for w in ws {
                    match w {
                        SigWitness::Layer(_) => {}
                        SigWitness::Mix(a, b) => {
                            stack.push(*a);
                            stack.push(*b);
                        }
                        SigWitness::Op { inputs, .. } => {
                            for &inp in inputs {
                                stack.push(inp);
                            }
                        }
                    }
                }
            }
        }

        let mut witnesses: HashMap<Signal, Vec<SigWitness>> = HashMap::new();
        let mut children: HashMap<Signal, Vec<Signal>> = HashMap::new();
        for c in reachable {
            if let Some(ws) = all_witnesses.remove(&c) {
                let mut ch: Vec<Signal> = Vec::new();
                for w in &ws {
                    match w {
                        SigWitness::Layer(_) => {}
                        SigWitness::Mix(a, b) => {
                            ch.push(*a);
                            ch.push(*b);
                        }
                        SigWitness::Op { inputs, .. } => {
                            ch.extend_from_slice(inputs);
                        }
                    }
                }
                ch.sort_unstable();
                ch.dedup();
                children.insert(c, ch);
                witnesses.insert(c, ws);
            }
        }

        Self {
            witnesses,
            children,
        }
    }

    /// True if `target` is reachable from `start` without traversing out of `blocked`.
    fn reachable_blocking(&self, start: Signal, target: Signal, blocked: Option<Signal>) -> bool {
        let mut visited: HashSet<Signal> = HashSet::new();
        let mut stack = vec![start];
        while let Some(c) = stack.pop() {
            if c == target {
                return true;
            }
            if Some(c) == blocked || !visited.insert(c) {
                continue;
            }
            if let Some(ch) = self.children.get(&c) {
                stack.extend_from_slice(ch);
            }
        }
        false
    }

    /// True if `consumer_class` strictly dominates `source` (every path from `root`
    /// to `source` passes through `consumer_class`) AND no other port of the same
    /// operator witness can reach `source`.
    fn is_exclusive_input(
        &self,
        root: Signal,
        consumer_class: Signal,
        other_ports: &[Signal],
        port: usize,
        source: Signal,
    ) -> bool {
        if source == root || source == consumer_class {
            return false;
        }
        if self.reachable_blocking(root, source, Some(consumer_class)) {
            return false;
        }
        for (j, &inp) in other_ports.iter().enumerate() {
            if j != port && self.reachable_blocking(inp, source, Some(consumer_class)) {
                return false;
            }
        }
        true
    }
}

enum FusionChoice {
    Op {
        cons_class: Signal,
        cons_op: usize,
        cons_sv: SignalVec,
        cons_inputs: Vec<Signal>,
        port: usize,
        prod_op: usize,
        prod_inputs: Vec<Signal>,
    },
    Mix {
        cons_class: Signal,
        cons_op: usize,
        cons_sv: SignalVec,
        cons_inputs: Vec<Signal>,
        port: usize,
        mix_a: Signal,
        mix_b: Signal,
    },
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

        // 2. Open the persistent `Signal` Theory (separate from `search_state` so
        //    memoized `db.optimize_bodies` can run without buffer contention).
        let mut signal_state = None;
        let (theory, interner) = search::open_theory(&mut signal_state);
        let mut session = SignalSession::new();
        let mut orig_sig: HashMap<Id, Signal> = HashMap::new();
        let mut source_position: HashMap<Signal, usize> = HashMap::new();

        // 3. Import the show's signal DAG and settled operator `Term` bodies bottom-up.
        let root_sig = self.import_signal(
            output_id,
            theory,
            interner,
            &mut session,
            &mut orig_sig,
            &mut source_position,
        );
        self.show.pending_calls.clear();
        self.show.pending_calls.shrink_to_fit();

        // 4. Interleaved `Signal` confluent settlement, port compaction, and fusion.
        theory.canonicalize(interner);

        let mut fusion_count = 0u32;
        let mut fused_ops: HashSet<(Signal, usize, SignalVec, usize, usize)> = HashSet::new();
        let mut fused_mixes: HashSet<(Signal, usize, SignalVec, usize, Signal, Signal)> =
            HashSet::new();

        loop {
            // 4a. Port compaction: if any `SigOp` input merged into `$sig_black` or
            //     duplicated another port after `SigMix` / `Term -> Signal` collapse,
            //     compact it and subsume the stale row.
            let sig_black = theory.uf.signal_.find_imm(theory.global_sig_black());
            let mut to_compact: Vec<(i64, Term, SignalVec, Signal, Vec<Signal>)> = Vec::new();
            for (op_key, body_term, sv, s) in theory.sig_op_.iter_all() {
                let cs = theory.uf.signal_.find_imm(s);
                if cs == sig_black {
                    continue;
                }
                let ys: Vec<Signal> = theory
                    .get_signal_vec(sv)
                    .iter()
                    .map(|&c| theory.uf.signal_.find_imm(c))
                    .collect();
                let mut needs_compact = false;
                for (i, &y) in ys.iter().enumerate() {
                    if y == sig_black || ys[..i].contains(&y) {
                        needs_compact = true;
                        break;
                    }
                }
                if needs_compact {
                    to_compact.push((op_key, body_term, sv, cs, ys));
                }
            }
            if !to_compact.is_empty() {
                for (op_key, body_term, sv, cs, ys) in to_compact {
                    let body = session.op_records[op_key as usize].body.clone();
                    let site = session.op_records[op_key as usize].site;
                    let compacted_sig =
                        session.insert_op(&mut self.db, theory, interner, &body, site, &ys);
                    theory.union(cs, compacted_sig);
                    theory.subsume_sig_op((op_key, body_term, sv));
                }
                theory.canonicalize(interner);
                continue;
            }

            // 4c. Non-destructive exclusive-producer `Op(Op)` and `Op(Mix)` fusion.
            if fusion_count >= MAX_FUSIONS {
                break;
            }
            let root_c = theory.find(root_sig);
            let live = LiveSignalGraph::collect(theory, root_c);

            // Remap earliest source positions onto canonical classes for deterministic priority.
            let mut class_pos: HashMap<Signal, usize> = HashMap::new();
            for (&s, &pos) in &source_position {
                let cs = theory.find(s);
                class_pos
                    .entry(cs)
                    .and_modify(|p| *p = (*p).min(pos))
                    .or_insert(pos);
            }

            let mut best_key: Option<(u8, usize, usize, usize, usize)> = None;
            let mut best_choice: Option<FusionChoice> = None;

            for (&cons_class, ws) in &live.witnesses {
                let pos = class_pos.get(&cons_class).copied().unwrap_or(usize::MAX);
                // Prefer the most-fused (highest `op_key`) witness in `cons_class`
                // so chains extend incrementally without redundant partial duplicates.
                let Some((cons_op, cons_sv, cons_inputs)) = ws
                    .iter()
                    .filter_map(|w| match w {
                        SigWitness::Op { op_key, sv, inputs } => Some((*op_key, *sv, inputs)),
                        _ => None,
                    })
                    .max_by_key(|(op_key, _, _)| *op_key)
                else {
                    continue;
                };

                for (port, &src) in cons_inputs.iter().enumerate() {
                    if !session.op_records[cons_op].inlineable[port] {
                        continue;
                    }
                    if !live.is_exclusive_input(root_c, cons_class, cons_inputs, port, src) {
                        continue;
                    }
                    let Some(src_ws) = live.witnesses.get(&src) else {
                        continue;
                    };

                    // Priority 0: exclusive `Op(Op)` fusion (prefer most-fused producer witness).
                    if let Some((prod_op, prod_inputs)) = src_ws
                        .iter()
                        .filter_map(|w| match w {
                            SigWitness::Op { op_key, inputs, .. } => Some((*op_key, inputs)),
                            _ => None,
                        })
                        .max_by_key(|(op_key, _)| *op_key)
                        && !fused_ops.contains(&(cons_class, cons_op, cons_sv, port, prod_op))
                    {
                        let key = (0u8, pos, port, cons_op, prod_op);
                        if best_key.is_none_or(|b| key < b) {
                            best_key = Some(key);
                            best_choice = Some(FusionChoice::Op {
                                cons_class,
                                cons_op,
                                cons_sv,
                                cons_inputs: cons_inputs.clone(),
                                port,
                                prod_op,
                                prod_inputs: prod_inputs.clone(),
                            });
                        }
                        continue;
                    }

                    // Priority 1: exclusive `Op(Mix(a, b))` fusion.
                    if let Some((mix_a, mix_b)) = src_ws.iter().find_map(|w| match w {
                        SigWitness::Mix(a, b) => Some((*a, *b)),
                        _ => None,
                    }) && !fused_mixes
                        .contains(&(cons_class, cons_op, cons_sv, port, mix_a, mix_b))
                    {
                        let key = (1u8, pos, port, cons_op, 0);
                        if best_key.is_none_or(|b| key < b) {
                            best_key = Some(key);
                            best_choice = Some(FusionChoice::Mix {
                                cons_class,
                                cons_op,
                                cons_sv,
                                cons_inputs: cons_inputs.clone(),
                                port,
                                mix_a,
                                mix_b,
                            });
                        }
                    }
                }
            }

            let Some(choice) = best_choice else {
                break;
            };
            match choice {
                FusionChoice::Op {
                    cons_class,
                    cons_op,
                    cons_sv,
                    cons_inputs,
                    port,
                    prod_op,
                    prod_inputs,
                } => {
                    fused_ops.insert((cons_class, cons_op, cons_sv, port, prod_op));
                    let cons_body = session.op_records[cons_op].body.clone();
                    let cons_site = session.op_records[cons_op].site;
                    let prod_body = session.op_records[prod_op].body.clone();
                    let Some(fused) = bind::fuse(&mut self.db.arena, &cons_body, port, &prod_body)
                    else {
                        continue;
                    };
                    let mut flat = Vec::with_capacity(cons_inputs.len() - 1 + prod_inputs.len());
                    for (j, &x) in cons_inputs.iter().enumerate() {
                        if j != port {
                            flat.push(x);
                        }
                    }
                    flat.extend_from_slice(&prod_inputs);
                    let fused_sig =
                        session.insert_op(&mut self.db, theory, interner, &fused, cons_site, &flat);
                    theory.union(cons_class, fused_sig);
                }
                FusionChoice::Mix {
                    cons_class,
                    cons_op,
                    cons_sv,
                    cons_inputs,
                    port,
                    mix_a,
                    mix_b,
                } => {
                    fused_mixes.insert((cons_class, cons_op, cons_sv, port, mix_a, mix_b));
                    let cons_body = session.op_records[cons_op].body.clone();
                    let cons_site = session.op_records[cons_op].site;
                    let Some(fused) = bind::fuse_mix(&mut self.db.arena, &cons_body, port) else {
                        continue;
                    };
                    let mut flat = Vec::with_capacity(cons_inputs.len() + 1);
                    for (j, &x) in cons_inputs.iter().enumerate() {
                        if j != port {
                            flat.push(x);
                        }
                    }
                    flat.push(mix_a);
                    flat.push(mix_b);
                    let fused_sig =
                        session.insert_op(&mut self.db, theory, interner, &fused, cons_site, &flat);
                    theory.union(cons_class, fused_sig);
                }
            }
            theory.canonicalize(interner);
            fusion_count += 1;
        }

        // 5. Export the saturated `Signal` e-graph back into `self.show`.
        let sig_black = theory.find(theory.global_sig_black());
        let root_c = theory.find(root_sig);
        let live = LiveSignalGraph::collect(theory, root_c);

        // Snapshot canonical `orig_sig` mappings before releasing the borrow on `theory`.
        let mut orig_pairs: Vec<(Id, Signal)> = orig_sig
            .into_iter()
            .map(|(id, s)| (id, theory.find(s)))
            .collect();
        orig_pairs.sort_unstable_by_key(|&(id, _)| id);

        // Drop `signal_state` immediately so it never overlaps in memory with
        // whole-show `Term` saturation.
        drop(signal_state);

        let mut exported: HashMap<Signal, Id> = HashMap::new();
        let black_show = self.add_node(ShowNode::Black);
        exported.insert(sig_black, black_show);

        let mut visiting: HashSet<Signal> = HashSet::new();
        self.export_signal_class(
            root_c,
            sig_black,
            &live,
            &session,
            &mut exported,
            &mut visiting,
        );
        for (orig_id, sig_c) in orig_pairs {
            if let Some(&rep) = exported.get(&sig_c) {
                if rep != orig_id {
                    self.show.equivalents.push((orig_id, rep));
                }
            } else if sig_c == sig_black && orig_id != black_show {
                self.show.equivalents.push((orig_id, black_show));
            }
        }

        self.specialize(fusion_count.min(4), listing);
        self.close();
    }

    fn export_signal_class(
        &mut self,
        class: Signal,
        sig_black: Signal,
        live: &LiveSignalGraph,
        session: &SignalSession,
        exported: &mut HashMap<Signal, Id>,
        visiting: &mut HashSet<Signal>,
    ) -> Id {
        if let Some(&id) = exported.get(&class) {
            return id;
        }
        if class == sig_black {
            let id = self.add_node(ShowNode::Black);
            exported.insert(class, id);
            return id;
        }
        visiting.insert(class);
        let ws = live.witnesses.get(&class).cloned().unwrap_or_default();
        let mut ids: Vec<Id> = Vec::with_capacity(ws.len());
        for w in ws {
            match w {
                SigWitness::Layer(idx) => {
                    let id = session
                        .layers
                        .get_index(idx)
                        .copied()
                        .unwrap_or_else(|| unreachable!("invalid layer index"));
                    ids.push(id);
                }
                SigWitness::Mix(a, b) => {
                    if visiting.contains(&a) || visiting.contains(&b) {
                        continue;
                    }
                    let ia =
                        self.export_signal_class(a, sig_black, live, session, exported, visiting);
                    let ib =
                        self.export_signal_class(b, sig_black, live, session, exported, visiting);
                    ids.push(self.add_node(ShowNode::Mix(Box::new([ia, ib]))));
                }
                SigWitness::Op { op_key, inputs, .. } => {
                    if inputs.iter().any(|c| visiting.contains(c)) {
                        continue;
                    }
                    let signals: Box<[Id]> = inputs
                        .iter()
                        .map(|&c| {
                            self.export_signal_class(
                                c, sig_black, live, session, exported, visiting,
                            )
                        })
                        .collect();
                    let rec = &session.op_records[op_key];
                    let lam = self.add_node(ShowNode::Lambda {
                        root: Some(rec.pkg_root),
                        env: rec.pkg_env,
                        ports: rec.pkg_arity,
                    });
                    let args = self.intern_args(rec.pkg_values.to_vec());
                    let slots = self.add_node(ShowNode::Slots {
                        dark: rec.dark,
                        black_ports: rec.black_ports.clone(),
                        finite_nonneg: rec.finite_nonneg,
                        site: rec.site,
                        args,
                    });
                    ids.push(self.add_node(ShowNode::Invoke {
                        func: lam,
                        argv: slots,
                        signals,
                    }));
                }
            }
        }
        visiting.remove(&class);
        let rep = ids
            .first()
            .copied()
            .unwrap_or_else(|| self.add_node(ShowNode::Black));
        for &other in ids.iter().skip(1) {
            if other != rep {
                self.show.equivalents.push((rep, other));
            }
        }
        exported.insert(class, rep);
        rep
    }

    fn import_signal(
        &mut self,
        id: Id,
        theory: &mut Theory,
        interner: &mut SearchInterner,
        session: &mut SignalSession,
        memo: &mut HashMap<Id, Signal>,
        source_position: &mut HashMap<Signal, usize>,
    ) -> Signal {
        if let Some(&sig) = memo.get(&id) {
            return sig;
        }
        let sig = match self.raw_node(id) {
            ShowNode::Black => theory.global_sig_black(),
            ShowNode::Layer { enabled, sites, .. } => {
                if *enabled && !sites.is_empty() {
                    session.intern_layer(theory, id)
                } else {
                    theory.global_sig_black()
                }
            }
            ShowNode::Mix(children) => {
                let children = children.clone();
                let mut acc = theory.global_sig_black();
                for &child in children.iter() {
                    let b =
                        self.import_signal(child, theory, interner, session, memo, source_position);
                    acc = session.intern_mix(theory, acc, b);
                }
                acc
            }
            ShowNode::Invoke { signals, .. } => {
                let signals = signals.clone();
                let mut xs = Vec::with_capacity(signals.len());
                for &child in signals.iter() {
                    xs.push(self.import_signal(
                        child,
                        theory,
                        interner,
                        session,
                        memo,
                        source_position,
                    ));
                }
                theory.canonicalize(interner);
                let pending = self
                    .show
                    .pending_calls
                    .remove(&id)
                    .unwrap_or_else(|| unreachable!("missing pending call for signal"));
                session.insert_op(
                    &mut self.db,
                    theory,
                    interner,
                    &pending.call,
                    pending.site,
                    &xs,
                )
            }
            other => unreachable!("unexpected signal node {other:?}"),
        };
        memo.insert(id, sig);
        let pos = usize::from(id);
        source_position
            .entry(sig)
            .and_modify(|p| *p = (*p).min(pos))
            .or_insert(pos);
        sig
    }
}
