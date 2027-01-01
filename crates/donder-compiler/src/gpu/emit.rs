//! Direct typed-SSA lowering from extracted [`Slots`] DAGs into WGSL compute
//! shaders (`@workgroup_size(64, 1, 1)`), bypassing VM register allocation and
//! bytecode emission completely.
//!
//! Emits:
//! - `wgsl`: main per-pixel compute shader evaluating full `query` + `target` + `body`.
//! - `group_wgsl`: optional 1-workgroup 64-thread parallel reduction pre-pass
//!   when the program uses `Unary::GroupMin` or `Unary::GroupMax`.
//! - `scan_wgsl`: optional fixture-parallel decaying scan pre-pass when the
//!   program uses `Name::Scan`.
use crate::optimize::Name;
use crate::vm::{LoopSet, Registers, Slots, VReg};
use donder_language::{
    Direction, Edges, Shared, SignalPixel,
    ir::{Binary, Constant, Context, Quaternary, Reducer, Ternary, Unary},
    scalar::reduce_identity,
    values::{Color, Identifier, Type, Value},
    vm::{ParamStorage, ParameterKind},
};
use std::collections::{HashMap, HashSet};

const PRELUDE: &str = include_str!("prelude.wgsl");

/// Compiled GPU compute program paired with its 128-bit content fingerprint
/// (for pipeline caching) and pre-pass metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuProgram {
    pub fingerprint: u128,
    pub wgsl: Option<Shared<str>>,
    pub scan_wgsl: Option<Shared<str>>,
    pub group_wgsl: Option<Shared<str>>,
    pub group_slots: u32,
    pub has_scans: bool,
}

/// Full compiler-internal GPU lowering output cached by `Slots::fingerprint`,
/// including the static resources and enum identifiers required by
/// `ShowBuilder::bind_gpu`.
#[derive(Clone, Debug)]
pub(crate) struct BuiltGpuProgram {
    pub(crate) program: GpuProgram,
    pub(crate) inputs: usize,
    pub(crate) scans: u16,
    pub(crate) reads_target: bool,
    pub(crate) uses_spatial: bool,
    pub(crate) uses_structure: bool,
    pub(crate) uses_curve_integral: bool,
    pub(crate) resources: Box<[Value]>,
    pub(crate) enums: Box<[Identifier]>,
}

fn assemble_wgsl(body_src: &str) -> String {
    let need_signals = body_src.contains("dispatch_in_buf(")
        || body_src.contains("read_signal_")
        || body_src.contains("read_pixel_rgb(");
    let need_gradient = body_src.contains("sample_gradient(");
    let need_curve = body_src.contains("sample_curve");
    let need_marks = body_src.contains("sample_mark_");
    let need_track = body_src.contains("sample_track(");
    let need_glyph = body_src.contains("sample_glyph_");
    let need_image = body_src.contains("sample_image_");
    let need_bytes = need_track || need_glyph || need_image;
    let need_color = need_gradient
        || body_src.contains("color_intensity(")
        || body_src.contains("color_hue(")
        || body_src.contains("color_sat(")
        || body_src.contains("donder_hsv(")
        || body_src.contains("donder_recolor(");
    let need_math = need_image
        || body_src.contains("donder_frem(")
        || body_src.contains("donder_pow(")
        || body_src.contains("donder_atan2(")
        || body_src.contains("donder_exp(")
        || body_src.contains("donder_log(")
        || body_src.contains("donder_sqrt(")
        || body_src.contains("donder_round(")
        || body_src.contains("donder_smoothstep(")
        || body_src.contains("donder_rand(")
        || body_src.contains("donder_idiv(")
        || body_src.contains("donder_irem(")
        || body_src.contains("donder_ftoi(");

    let mut out = String::with_capacity(body_src.len() + 4096);
    for chunk in PRELUDE.split("// @SECTION:") {
        let Some((name, rest)) = chunk.split_once('\n') else {
            continue;
        };
        let include = match name.trim() {
            "core" | "core2" | "tail" => true,
            "signals" => need_signals,
            "bytes" => need_bytes,
            "math" => need_math,
            "color" => need_color,
            "gradient" => need_gradient,
            "curve" => need_curve,
            "marks" => need_marks,
            "track" => need_track,
            "glyph" => need_glyph,
            "image" => need_image,
            _ => true,
        };
        if include {
            out.push_str(rest);
        }
    }
    out.push_str(body_src);
    out
}

fn wgsl_ty(ty: &Type) -> &'static str {
    match ty {
        Type::Int | Type::Enum(_) => "i32",
        Type::Float => "f32",
        Type::Bool => "bool",
        Type::Color => "vec3<f32>",
        Type::Curve
        | Type::Gradient
        | Type::Marks
        | Type::Track
        | Type::Font
        | Type::Image
        | Type::Array(_) => "u32",
        Type::Text | Type::Void => "u32",
    }
}

fn fmt_f32(x: f32) -> String {
    if x.is_nan() {
        return "nan_f32()".to_string();
    }
    if !x.is_finite() {
        return format!("bitcast<f32>(0x{:08x}u)", x.to_bits());
    }
    if x == 0.0 {
        return if x.is_sign_negative() {
            "bitcast<f32>(0x80000000u)".to_string()
        } else {
            "0.0".to_string()
        };
    }
    let s = format!("{x:?}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.0")
    }
}

fn fmt_i32(x: i32) -> String {
    if x == i32::MIN {
        "(-2147483647 - 1)".to_string()
    } else {
        format!("{x}")
    }
}

fn fmt_color(c: Color) -> String {
    format!(
        "vec3<f32>({}, {}, {})",
        fmt_f32(c.red),
        fmt_f32(c.green),
        fmt_f32(c.blue)
    )
}

fn default_wgsl_expr(ty: &Type) -> &'static str {
    match ty {
        Type::Int | Type::Enum(_) => "0",
        Type::Float => "nan_f32()",
        Type::Bool => "false",
        Type::Color => "vec3<f32>(0.0, 0.0, 0.0)",
        _ => "0u",
    }
}

#[derive(Clone, Copy)]
struct ParamAddr {
    is_resource: bool,
    index: u32,
}

#[derive(Clone, Copy)]
struct LocalArrayInfo {
    cap: u32,
}

/// Emit typed-SSA WGSL shaders directly from an extracted [`Slots`] DAG.
pub(crate) fn emit_gpu_program(slots: &Slots) -> BuiltGpuProgram {
    let graph = slots.view();
    let root = slots.root;

    // 1. Collect reachability, flags, enums, group reductions, and scans.
    let mut reachable_set: HashSet<VReg> = HashSet::new();
    let mut reachable: Vec<VReg> = Vec::new();
    collect_reachable(&graph, root, &mut reachable_set, &mut reachable);

    let mut reads_target = false;
    let mut uses_spatial = false;
    let mut uses_structure = false;
    let mut uses_curve_integral = false;
    let mut enums: Vec<Identifier> = Vec::new();
    let mut group_nodes: Vec<VReg> = Vec::new();
    let mut scan_nodes: Vec<VReg> = Vec::new();

    fn push_enum_ty(enums: &mut Vec<Identifier>, ty: &Type) {
        if let Type::Enum(names) = ty {
            for name in names {
                if !enums.contains(name) {
                    enums.push(name.clone());
                }
            }
        }
    }
    for p in &slots.params {
        push_enum_ty(&mut enums, &p.ty);
    }
    for &v in &reachable {
        push_enum_ty(&mut enums, &graph.ty(v));
        match graph.form(v) {
            Name::Const => {
                if let Value::Enum(name) = &graph.literal(v).value
                    && !enums.contains(name)
                {
                    enums.push(name.clone());
                }
            }
            Name::Context => match Context::from(graph.tag(v)) {
                Context::TargetCount => reads_target = true,
                Context::TargetMinX
                | Context::TargetMinY
                | Context::TargetMaxX
                | Context::TargetMaxY
                | Context::TargetMinZ
                | Context::TargetMaxZ => {
                    reads_target = true;
                    uses_spatial = true;
                }
                Context::TargetMembers | Context::TargetStrands | Context::TargetStrandLength => {
                    reads_target = true;
                    uses_structure = true;
                }
                Context::PixelX | Context::PixelY | Context::PixelZ => uses_spatial = true,
                Context::PixelMember | Context::PixelStrand | Context::PixelAlong => {
                    uses_structure = true;
                }
                _ => {}
            },
            Name::Unary if matches!(graph.tag(v), Name::GroupMin | Name::GroupMax) => {
                group_nodes.push(v);
            }
            Name::Binary if graph.tag(v) == Name::CurveIntegral => {
                uses_curve_integral = true;
            }
            Name::Scan => {
                scan_nodes.push(v);
            }
            _ => {}
        }
    }

    let group_map: HashMap<VReg, u32> = group_nodes
        .iter()
        .enumerate()
        .map(|(i, &v)| (v, i as u32))
        .collect();
    let scan_map: HashMap<VReg, u32> = scan_nodes
        .iter()
        .enumerate()
        .map(|(i, &v)| (v, i as u32))
        .collect();

    let mut word_idx = 0u32;
    let mut res_idx = 0u32;
    let param_addrs: Vec<ParamAddr> = slots
        .params
        .iter()
        .map(|p| match ParameterKind::for_type(&p.ty).storage() {
            Some(ParamStorage::Word) => {
                let idx = word_idx;
                word_idx += 1;
                ParamAddr {
                    is_resource: false,
                    index: idx,
                }
            }
            Some(ParamStorage::Resource) => {
                let idx = res_idx;
                res_idx += 1;
                ParamAddr {
                    is_resource: true,
                    index: idx,
                }
            }
            None => ParamAddr {
                is_resource: false,
                index: 0,
            },
        })
        .collect();

    // Shared deduplicated program resources across main / group / scan shaders.
    let mut resources: Vec<Value> = Vec::new();

    // 2. Emit main per-pixel compute shader.
    let main_body = {
        let mut ctx = ShaderEmitter {
            graph: &graph,
            param_addrs: &param_addrs,
            enums: &enums,
            group_map: &group_map,
            scan_map: &scan_map,
            resources: &mut resources,
            mode: EmitMode::Main,
            out: String::with_capacity(2048),
            emitted: HashSet::new(),
            local_arrays: HashMap::new(),
            neighbor_expr: None,
            indent: 1,
        };
        ctx.emit_main(root);
        ctx.out
    };
    let main_wgsl = Shared::<str>::from(assemble_wgsl(&main_body));

    // 3. Emit optional GroupMin/GroupMax 1-workgroup reduction pre-pass.
    let group_wgsl = if group_nodes.is_empty() {
        None
    } else {
        let body = {
            let mut ctx = ShaderEmitter {
                graph: &graph,
                param_addrs: &param_addrs,
                enums: &enums,
                group_map: &group_map,
                scan_map: &scan_map,
                resources: &mut resources,
                mode: EmitMode::GroupReduce,
                out: String::with_capacity(1024),
                emitted: HashSet::new(),
                local_arrays: HashMap::new(),
                neighbor_expr: None,
                indent: 1,
            };
            ctx.emit_group_reduce(&group_nodes);
            ctx.out
        };
        Some(Shared::<str>::from(assemble_wgsl(&body)))
    };

    // 4. Emit optional Scan fixture-parallel pre-pass.
    let scan_wgsl = if scan_nodes.is_empty() {
        None
    } else {
        let body = {
            let mut ctx = ShaderEmitter {
                graph: &graph,
                param_addrs: &param_addrs,
                enums: &enums,
                group_map: &group_map,
                scan_map: &scan_map,
                resources: &mut resources,
                mode: EmitMode::Scan,
                out: String::with_capacity(1024),
                emitted: HashSet::new(),
                local_arrays: HashMap::new(),
                neighbor_expr: None,
                indent: 1,
            };
            ctx.emit_scan(&scan_nodes);
            ctx.out
        };
        Some(Shared::<str>::from(assemble_wgsl(&body)))
    };

    BuiltGpuProgram {
        program: GpuProgram {
            fingerprint: slots.fingerprint,
            wgsl: Some(main_wgsl),
            scan_wgsl,
            group_wgsl,
            group_slots: group_nodes.len() as u32,
            has_scans: !scan_nodes.is_empty(),
        },
        inputs: slots.inputs as usize,
        scans: scan_nodes.len() as u16,
        reads_target,
        uses_spatial,
        uses_structure,
        uses_curve_integral,
        resources: resources.into_boxed_slice(),
        enums: enums.into_boxed_slice(),
    }
}

fn collect_reachable(
    graph: &Registers<'_>,
    v: VReg,
    seen: &mut HashSet<VReg>,
    order: &mut Vec<VReg>,
) {
    if !seen.insert(v) {
        return;
    }
    match graph.form(v) {
        Name::Fold => {
            let lp_id = graph
                .fold(v)
                .unwrap_or_else(|| unreachable!("Fold must own a LoopId"));
            let lp = graph.loop_(lp_id);
            collect_reachable(graph, lp.start, seen, order);
            collect_reachable(graph, lp.end, seen, order);
            collect_reachable(graph, lp.index, seen, order);
            if let Some(f) = lp.filter {
                collect_reachable(graph, f, seen, order);
            }
            collect_reachable(graph, lp.body, seen, order);
            if let Some(d) = lp.default {
                collect_reachable(graph, d, seen, order);
            }
        }
        Name::Tap => {
            for arg in graph.args(v) {
                collect_reachable(graph, arg, seen, order);
            }
        }
        _ => {
            for arg in graph.args(v) {
                collect_reachable(graph, arg, seen, order);
            }
        }
    }
    order.push(v);
}

/// Collect all `VReg` dependencies of `v` within `scope_loops` that are not yet
/// emitted, stopping at nodes that belong to a strict outer scope or are
/// `Binder`s / pre-pass results.
fn collect_cone_in_scope(
    graph: &Registers<'_>,
    v: VReg,
    scope_loops: &LoopSet,
    emitted: &HashSet<VReg>,
    mode: EmitMode,
    out: &mut HashSet<VReg>,
) {
    if emitted.contains(&v) || !out.insert(v) {
        return;
    }
    if graph.form(v) == Name::Binder {
        return;
    }
    if mode == EmitMode::Main
        && (graph.form(v) == Name::Scan
            || (graph.form(v) == Name::Unary
                && matches!(graph.tag(v), Name::GroupMin | Name::GroupMax)))
    {
        return;
    }
    match graph.form(v) {
        Name::Fold => {
            let lp_id = graph
                .fold(v)
                .unwrap_or_else(|| unreachable!("Fold must own a LoopId"));
            let lp = graph.loop_(lp_id);
            // Dependencies outside the loop are part of our cone too.
            for dep in [Some(lp.start), Some(lp.end), lp.default]
                .into_iter()
                .flatten()
            {
                collect_cone_in_scope(graph, dep, scope_loops, emitted, mode, out);
            }
            // Also pull in any loop-invariant nodes referenced inside the loop body.
            let mut body_nodes = HashSet::new();
            collect_all_deps(graph, lp.body, &mut body_nodes);
            if let Some(f) = lp.filter {
                collect_all_deps(graph, f, &mut body_nodes);
            }
            for bn in body_nodes {
                if graph.loops_of(bn).is_subset(scope_loops) {
                    collect_cone_in_scope(graph, bn, scope_loops, emitted, mode, out);
                }
            }
        }
        _ => {
            for arg in graph.args(v) {
                collect_cone_in_scope(graph, arg, scope_loops, emitted, mode, out);
            }
        }
    }
}

fn collect_all_deps(graph: &Registers<'_>, v: VReg, seen: &mut HashSet<VReg>) {
    if !seen.insert(v) {
        return;
    }
    match graph.form(v) {
        Name::Fold => {
            let lp = graph.loop_(
                graph
                    .fold(v)
                    .unwrap_or_else(|| unreachable!("Fold must own a LoopId")),
            );
            collect_all_deps(graph, lp.start, seen);
            collect_all_deps(graph, lp.end, seen);
            if let Some(f) = lp.filter {
                collect_all_deps(graph, f, seen);
            }
            collect_all_deps(graph, lp.body, seen);
            if let Some(d) = lp.default {
                collect_all_deps(graph, d, seen);
            }
        }
        _ => {
            for arg in graph.args(v) {
                collect_all_deps(graph, arg, seen);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EmitMode {
    Main,
    GroupReduce,
    Scan,
}

struct ShaderEmitter<'a> {
    graph: &'a Registers<'a>,
    param_addrs: &'a [ParamAddr],
    enums: &'a [Identifier],
    group_map: &'a HashMap<VReg, u32>,
    scan_map: &'a HashMap<VReg, u32>,
    resources: &'a mut Vec<Value>,
    mode: EmitMode,
    out: String,
    emitted: HashSet<VReg>,
    local_arrays: HashMap<VReg, LocalArrayInfo>,
    neighbor_expr: Option<String>,
    indent: usize,
}

impl ShaderEmitter<'_> {
    fn line(&mut self, s: &str) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn intern_resource(&mut self, val: &Value) -> u32 {
        if let Some(pos) = self.resources.iter().position(|r| r == val) {
            return pos as u32;
        }
        let idx = self.resources.len() as u32;
        self.resources.push(val.clone());
        idx
    }

    fn enum_code(&self, name: &Identifier) -> i32 {
        self.enums
            .iter()
            .position(|e| e == name)
            .map_or(-1, |i| i as i32)
    }

    fn vname(v: VReg) -> String {
        format!("v{}", v.0)
    }

    fn emit_main(&mut self, root: VReg) {
        self.out.push_str(
            "\n@compute @workgroup_size(64, 1, 1)\n\
             fn main(@builtin(global_invocation_id) gid: vec3<u32>) {\n\
             \x20   if (gid.y >= pass_info.y) { return; }\n\
             \x20   let d = dispatches[pass_info.x + gid.y];\n\
             \x20   let lane = gid.x;\n\
             \x20   if (lane >= d.pixel_count) { return; }\n\
             \x20   let tp = show.off_target_pixels + (d.target_start + lane) * 8u;\n\
             \x20   let plan_pixel = static_data[tp];\n\
             \x20   let pixel_index = i32(static_data[tp + 1u]);\n\
             \x20   let pixel_member = i32(static_data[tp + 3u]);\n\
             \x20   let pixel_strand = i32(static_data[tp + 4u]);\n\
             \x20   let pixel_along = i32(static_data[tp + 5u]);\n\
             \x20   let fix_off = static_data[tp + 6u];\n\
             \x20   let fix_len = static_data[tp + 7u];\n\
             \x20   let pos_base = show.off_positions + plan_pixel * 3u;\n",
        );

        let empty_loops = LoopSet::default();
        self.ensure_emitted(root, &empty_loops);
        let rv = Self::vname(root);
        self.line(&format!(
            "write_pixel_rgb(d.out_buffer, d.frame_idx, plan_pixel, d.compose_mode, {rv});"
        ));
        self.out.push_str("}\n");
    }

    fn emit_group_reduce(&mut self, group_nodes: &[VReg]) {
        self.out.push_str(
            "\nvar<workgroup> wg_f: array<f32, 64>;\n\
             var<workgroup> wg_i: array<i32, 64>;\n\n\
             @compute @workgroup_size(64, 1, 1)\n\
             fn main(\n\
             \x20   @builtin(workgroup_id) wid: vec3<u32>,\n\
             \x20   @builtin(local_invocation_id) lid_vec: vec3<u32>,\n\
             ) {\n\
             \x20   if (wid.y >= pass_info.y) { return; }\n\
             \x20   let d = dispatches[pass_info.x + wid.y];\n\
             \x20   let lid = lid_vec.x;\n",
        );

        let empty_loops = LoopSet::default();
        // Hoist all non-pixel dependencies of every group node before the pixel stride loop.
        for &gn in group_nodes {
            let [src] = self.graph.inputs::<1>(gn);
            let mut deps = HashSet::new();
            collect_all_deps(self.graph, src, &mut deps);
            let mut uniform_deps: Vec<VReg> = deps
                .into_iter()
                .filter(|&u| !self.graph.domain(u).per_pixel() && self.graph.loops_of(u).is_empty())
                .collect();
            uniform_deps.sort_unstable();
            for u in uniform_deps {
                self.ensure_emitted(u, &empty_loops);
            }
        }

        // Declare thread-local accumulators.
        for (gi, &gn) in group_nodes.iter().enumerate() {
            let high = self.graph.tag(gn) == Name::GroupMax;
            let ty = self.graph.ty(gn);
            if ty == Type::Int {
                let init = if high {
                    "(-2147483647 - 1)"
                } else {
                    "2147483647"
                };
                self.line(&format!("var g_acc_{gi}: i32 = {init};"));
            } else {
                let init = if high {
                    "bitcast<f32>(0xff800000u)"
                } else {
                    "bitcast<f32>(0x7f800000u)"
                };
                self.line(&format!("var g_acc_{gi}: f32 = {init};"));
            }
        }

        // Stride over pixels in the target segment.
        self.line("for (var lane: u32 = lid; lane < d.pixel_count; lane = lane + 64u) {");
        self.indent += 1;
        self.line("let tp = show.off_target_pixels + (d.target_start + lane) * 8u;");
        self.line("let plan_pixel = static_data[tp];");
        self.line("let pixel_index = i32(static_data[tp + 1u]);");
        self.line("let pixel_member = i32(static_data[tp + 3u]);");
        self.line("let pixel_strand = i32(static_data[tp + 4u]);");
        self.line("let pixel_along = i32(static_data[tp + 5u]);");
        self.line("let fix_off = static_data[tp + 6u];");
        self.line("let fix_len = static_data[tp + 7u];");
        self.line("let pos_base = show.off_positions + plan_pixel * 3u;");

        let saved_emitted = self.emitted.clone();
        for (gi, &gn) in group_nodes.iter().enumerate() {
            let [src] = self.graph.inputs::<1>(gn);
            self.ensure_emitted(src, &empty_loops);
            let sv = Self::vname(src);
            let high = self.graph.tag(gn) == Name::GroupMax;
            if self.graph.ty(gn) == Type::Int {
                let fn_name = if high { "max" } else { "min" };
                self.line(&format!("g_acc_{gi} = {fn_name}(g_acc_{gi}, {sv});"));
            } else {
                let fn_name = if high { "max_f32" } else { "min_f32" };
                self.line(&format!("g_acc_{gi} = {fn_name}(g_acc_{gi}, {sv});"));
            }
        }
        self.emitted = saved_emitted;
        self.indent -= 1;
        self.line("}");

        // Parallel 64-lane workgroup tree reduction for each group output.
        for (gi, &gn) in group_nodes.iter().enumerate() {
            let high = self.graph.tag(gn) == Name::GroupMax;
            let is_int = self.graph.ty(gn) == Type::Int;
            if is_int {
                let fn_name = if high { "max" } else { "min" };
                self.line(&format!("wg_i[lid] = g_acc_{gi};"));
                self.line("workgroupBarrier();");
                for stride in [32u32, 16, 8, 4, 2, 1] {
                    self.line(&format!(
                        "if (lid < {stride}u) {{ wg_i[lid] = {fn_name}(wg_i[lid], wg_i[lid + {stride}u]); }}"
                    ));
                    self.line("workgroupBarrier();");
                }
                self.line(&format!(
                    "if (lid == 0u) {{ group_buffers[d.group_base + {gi}u] = bitcast<u32>(wg_i[0]); }}"
                ));
            } else {
                let fn_name = if high { "max_f32" } else { "min_f32" };
                self.line(&format!("wg_f[lid] = g_acc_{gi};"));
                self.line("workgroupBarrier();");
                for stride in [32u32, 16, 8, 4, 2, 1] {
                    self.line(&format!(
                        "if (lid < {stride}u) {{ wg_f[lid] = {fn_name}(wg_f[lid], wg_f[lid + {stride}u]); }}"
                    ));
                    self.line("workgroupBarrier();");
                }
                self.line(&format!(
                    "if (lid == 0u) {{ group_buffers[d.group_base + {gi}u] = bitcast<u32>(wg_f[0]); }}"
                ));
            }
        }
        self.out.push_str("}\n");
    }

    fn emit_scan(&mut self, scan_nodes: &[VReg]) {
        self.out.push_str(
            "\n@compute @workgroup_size(64, 1, 1)\n\
             fn main(@builtin(global_invocation_id) gid: vec3<u32>) {\n\
             \x20   if (gid.y >= pass_info.y) { return; }\n\
             \x20   let fix_idx = gid.x;\n\
             \x20   if (fix_idx >= show.fixture_count) { return; }\n\
             \x20   let d = dispatches[pass_info.x + gid.y];\n\
             \x20   let fb = show.off_fixtures + fix_idx * 2u;\n\
             \x20   let fix_off = static_data[fb];\n\
             \x20   let fix_len = static_data[fb + 1u];\n\
             \x20   if (fix_len == 0u) { return; }\n",
        );

        let empty_loops = LoopSet::default();
        let num_inputs = self.graph.slots.inputs;
        for (si, &sn) in scan_nodes.iter().enumerate() {
            let [decay, contrib] = self.graph.inputs::<2>(sn);
            let port = self.graph.slot(sn);
            let forward = Direction::from(self.graph.tag(sn)) == Direction::Forward;

            self.ensure_emitted(decay, &empty_loops);
            let decay_v = Self::vname(decay);
            // Hoist non-neighbor dependencies of `contrib`.
            let mut deps = HashSet::new();
            collect_all_deps(self.graph, contrib, &mut deps);
            let mut uniform_deps: Vec<VReg> = deps
                .into_iter()
                .filter(|&u| {
                    !self.graph.domain(u).per_pixel()
                        && !depends_on_neighbor(self.graph, u)
                        && self.graph.loops_of(u).is_empty()
                })
                .collect();
            uniform_deps.sort_unstable();
            for u in uniform_deps {
                self.ensure_emitted(u, &empty_loops);
            }

            self.line(&format!(
                "let in_buf_{si} = dispatch_in_buf(d, {port}u, {num_inputs}u);"
            ));
            self.line(&format!(
                "var s_acc_{si}: vec3<f32> = vec3<f32>(0.0, 0.0, 0.0);"
            ));
            self.line(&format!(
                "for (var k_{si}: u32 = 0u; k_{si} < fix_len; k_{si} = k_{si} + 1u) {{"
            ));
            self.indent += 1;
            if forward {
                self.line(&format!("let p_{si} = k_{si};"));
            } else {
                self.line(&format!("let p_{si} = fix_len - 1u - k_{si};"));
            }
            self.line(&format!("let plan_pixel = fix_off + p_{si};"));
            self.line(&format!(
                "let neighbor_col = read_pixel_rgb(in_buf_{si}, d.frame_idx, plan_pixel);"
            ));

            let saved_emitted = self.emitted.clone();
            self.neighbor_expr = Some("neighbor_col".to_string());
            self.ensure_emitted(contrib, &empty_loops);
            self.neighbor_expr = None;
            let contrib_v = Self::vname(contrib);
            self.emitted = saved_emitted;

            self.line(&format!(
                "s_acc_{si} = vec3<f32>(real_f32(s_acc_{si}.x * {decay_v} + {contrib_v}.x), real_f32(s_acc_{si}.y * {decay_v} + {contrib_v}.y), real_f32(s_acc_{si}.z * {decay_v} + {contrib_v}.z));"
            ));
            self.line(&format!(
                "let sb_{si} = {si}u * show.buffer_stride + d.scan_base + plan_pixel * 3u;"
            ));
            self.line(&format!(
                "scan_buffers[sb_{si}] = bitcast<u32>(s_acc_{si}.x);"
            ));
            self.line(&format!(
                "scan_buffers[sb_{si} + 1u] = bitcast<u32>(s_acc_{si}.y);"
            ));
            self.line(&format!(
                "scan_buffers[sb_{si} + 2u] = bitcast<u32>(s_acc_{si}.z);"
            ));
            self.indent -= 1;
            self.line("}");
        }
        self.out.push_str("}\n");
    }

    fn ensure_emitted(&mut self, v: VReg, scope_loops: &LoopSet) {
        if self.emitted.contains(&v) {
            return;
        }
        let form = self.graph.form(v);
        match form {
            Name::Absent | Name::Binder => return,
            Name::Scan if self.mode == EmitMode::Main => {
                let si = self.scan_map[&v];
                let vn = Self::vname(v);
                self.line(&format!(
                    "let sb_{id} = {si}u * show.buffer_stride + d.scan_base + plan_pixel * 3u;",
                    id = v.0
                ));
                self.line(&format!(
                    "let {vn}: vec3<f32> = vec3<f32>(bitcast<f32>(scan_buffers[sb_{id}]), bitcast<f32>(scan_buffers[sb_{id} + 1u]), bitcast<f32>(scan_buffers[sb_{id} + 2u]));",
                    id = v.0
                ));
                self.emitted.insert(v);
                return;
            }
            Name::Unary
                if self.mode == EmitMode::Main
                    && matches!(self.graph.tag(v), Name::GroupMin | Name::GroupMax) =>
            {
                let gi = self.group_map[&v];
                let vn = Self::vname(v);
                let ty = self.graph.ty(v);
                let wty = wgsl_ty(&ty);
                self.line(&format!(
                    "let {vn}: {wty} = bitcast<{wty}>(group_buffers[d.group_base + {gi}u]);"
                ));
                self.emitted.insert(v);
                return;
            }
            Name::Choose => {
                self.emit_choose(v, scope_loops);
                return;
            }
            Name::Switch => {
                self.emit_switch(v, scope_loops);
                return;
            }
            Name::Pick => {
                self.emit_pick(v, scope_loops);
                return;
            }
            Name::Fold => {
                self.emit_fold(v, scope_loops);
                return;
            }
            Name::Items => {
                self.emit_items(v, scope_loops);
                return;
            }
            _ => {}
        }

        // Emit all operands first.
        for arg in self.graph.args(v) {
            self.ensure_emitted(arg, scope_loops);
        }

        let vn = Self::vname(v);
        let ty = self.graph.ty(v);
        let wty = wgsl_ty(&ty);

        match form {
            Name::Const => {
                let c = self.graph.literal(v);
                let expr = self.emit_const_expr(&c);
                self.line(&format!("let {vn}: {wty} = {expr};"));
            }
            Name::Param => {
                let p_slot = self.graph.param(v) as usize;
                let addr = self.param_addrs[p_slot];
                let expr = if addr.is_resource {
                    format!(
                        "static_data[show.off_param_resources + d.param_res_base + {}u]",
                        addr.index
                    )
                } else {
                    let raw = format!(
                        "static_data[show.off_param_words + d.param_words_base + {}u]",
                        addr.index
                    );
                    match ty {
                        Type::Int | Type::Enum(_) => format!("bitcast<i32>({raw})"),
                        Type::Float => format!("real_f32(bitcast<f32>({raw}))"),
                        Type::Bool => format!("({raw} != 0u)"),
                        Type::Color => format!("read_color_table({raw})"),
                        _ => raw,
                    }
                };
                self.line(&format!("let {vn}: {wty} = {expr};"));
            }
            Name::Context => {
                let expr = match Context::from(self.graph.tag(v)) {
                    Context::Time => "bitcast<f32>(d.time_bits)",
                    Context::Duration => "bitcast<f32>(d.duration_bits)",
                    Context::Origin => "bitcast<f32>(d.origin_bits)",
                    Context::FrameRate => "bitcast<f32>(d.frame_rate_bits)",
                    Context::TargetCount => "i32(d.target_pixel_count)",
                    Context::TargetMinX => "bitcast<f32>(d.extent_min_x)",
                    Context::TargetMinY => "bitcast<f32>(d.extent_min_y)",
                    Context::TargetMinZ => "bitcast<f32>(d.extent_min_z)",
                    Context::TargetMaxX => "bitcast<f32>(d.extent_max_x)",
                    Context::TargetMaxY => "bitcast<f32>(d.extent_max_y)",
                    Context::TargetMaxZ => "bitcast<f32>(d.extent_max_z)",
                    Context::TargetMembers => "i32(d.extent_members)",
                    Context::TargetStrands => "i32(d.extent_strands)",
                    Context::TargetStrandLength => "i32(d.extent_strand_length)",
                    Context::PixelIndex => "pixel_index",
                    Context::PixelX => "bitcast<f32>(static_data[pos_base])",
                    Context::PixelY => "bitcast<f32>(static_data[pos_base + 1u])",
                    Context::PixelZ => "bitcast<f32>(static_data[pos_base + 2u])",
                    Context::PixelMember => "pixel_member",
                    Context::PixelStrand => "pixel_strand",
                    Context::PixelAlong => "pixel_along",
                };
                self.line(&format!("let {vn}: {wty} = {expr};"));
            }
            Name::Neighbor => {
                let expr = self
                    .neighbor_expr
                    .as_deref()
                    .unwrap_or("vec3<f32>(0.0, 0.0, 0.0)");
                self.line(&format!("let {vn}: vec3<f32> = {expr};"));
            }
            Name::Unary => {
                let [a] = self.graph.inputs::<1>(v);
                let op = Unary::from(self.graph.tag(v));
                self.emit_unary(v, op, a);
            }
            Name::Binary => {
                let [a, b] = self.graph.inputs::<2>(v);
                let op = Binary::from(self.graph.tag(v));
                self.emit_binary(v, op, a, b);
            }
            Name::Ternary => {
                let [a, b, c] = self.graph.inputs::<3>(v);
                let op = Ternary::from(self.graph.tag(v));
                self.emit_ternary(v, op, a, b, c);
            }
            Name::Quaternary => {
                let [a, b, c, d_arg] = self.graph.inputs::<4>(v);
                let op = Quaternary::from(self.graph.tag(v));
                self.emit_quaternary(v, op, a, b, c, d_arg);
            }
            Name::Read => {
                let port = self.graph.slot(v);
                let num_inputs = self.graph.slots.inputs;
                let buf_expr = format!("dispatch_in_buf(d, {port}u, {num_inputs}u)");
                let expr = match self.graph.pixel(v) {
                    SignalPixel::Current => {
                        format!("read_pixel_rgb({buf_expr}, d.frame_idx, plan_pixel)")
                    }
                    SignalPixel::Local(idx) => {
                        let iv = Self::vname(idx);
                        format!(
                            "read_signal_local({buf_expr}, d.frame_idx, fix_off, fix_len, {iv})"
                        )
                    }
                    SignalPixel::Shifted(shift, edges) => {
                        let sv = Self::vname(shift);
                        let ec = edges_code(edges);
                        format!(
                            "read_signal_shifted({buf_expr}, d.frame_idx, plan_pixel, fix_off, fix_len, {sv}, {ec}u)"
                        )
                    }
                };
                self.line(&format!("let {vn}: vec3<f32> = {expr};"));
            }
            Name::Tap => {
                unreachable!("Tap is lowered inside its owning Fold");
            }
            other => {
                unreachable!("unexpected Slots form in GPU emitter: {other:?}");
            }
        }
        self.emitted.insert(v);
    }

    fn emit_const_expr(&mut self, c: &Constant) -> String {
        match &c.value {
            Value::Float(x) => fmt_f32(*x),
            Value::Int(x) => fmt_i32(*x),
            Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            Value::Color(col) => fmt_color(*col),
            Value::Enum(name) => fmt_i32(self.enum_code(name)),
            Value::Curve(_)
            | Value::Gradient(_)
            | Value::Marks(_)
            | Value::Track(_)
            | Value::Font(_)
            | Value::Image(_)
            | Value::Array(_) => {
                let idx = self.intern_resource(&c.value);
                format!("static_data[show.off_program_resources + d.prog_res_base + {idx}u]")
            }
            Value::Void => "0u".to_string(),
        }
    }

    fn emit_unary(&mut self, dst: VReg, op: Unary, a: VReg) {
        let vn = Self::vname(dst);
        let av = Self::vname(a);
        let in_ty = self.graph.ty(a);
        let out_ty = self.graph.ty(dst);
        let wty = wgsl_ty(&out_ty);
        let expr = match op {
            Unary::Red => format!("{av}.x"),
            Unary::Green => format!("{av}.y"),
            Unary::Blue => format!("{av}.z"),
            Unary::Invert => format!(
                "vec3<f32>(real_f32(1.0 - {av}.x), real_f32(1.0 - {av}.y), real_f32(1.0 - {av}.z))"
            ),
            Unary::Not => format!("(!{av})"),
            Unary::Negate if in_ty == Type::Int => format!("(0 - {av})"),
            Unary::Negate => format!("real_f32(-{av})"),
            Unary::Abs if in_ty == Type::Int => format!("select({av}, 0 - {av}, {av} < 0)"),
            Unary::Abs => format!("real_f32(abs({av}))"),
            Unary::Sin => format!("real_f32(sin({av}))"),
            Unary::Cos => format!("real_f32(cos({av}))"),
            Unary::Tan => format!("real_f32(tan({av}))"),
            Unary::Exp => format!("donder_exp({av})"),
            Unary::Log => format!("donder_log({av})"),
            Unary::Floor => format!("real_f32(floor({av}))"),
            Unary::Ceil => format!("real_f32(ceil({av}))"),
            Unary::Round => format!("donder_round({av})"),
            Unary::Sqrt => format!("donder_sqrt({av})"),
            Unary::Smoothstep => format!("donder_smoothstep({av})"),
            Unary::Rand => format!("donder_rand({av})"),
            Unary::IntToFloat => format!("f32({av})"),
            Unary::FloatToInt => format!("donder_ftoi({av})"),
            Unary::Hue => format!("color_hue({av})"),
            Unary::Saturation => format!("color_sat({av})"),
            Unary::Intensity => format!("color_intensity({av})"),
            Unary::Len => {
                if self.local_arrays.contains_key(&a) {
                    format!("arr_len_{}", a.0)
                } else if in_ty == Type::Marks {
                    format!("mark_length(d, {av})")
                } else {
                    format!("array_length({av})")
                }
            }
            Unary::ImageWidth => format!("i32(static_data[show.off_images + {av} * 5u])"),
            Unary::ImageHeight => format!("i32(static_data[show.off_images + {av} * 5u + 1u])"),
            Unary::ImageFrames => format!("i32(static_data[show.off_images + {av} * 5u + 2u])"),
            Unary::ImageRate => {
                format!("bitcast<f32>(static_data[show.off_images + {av} * 5u + 3u])")
            }
            Unary::FontHeight => format!("sample_glyph_height({av})"),
            Unary::Live => format!("read_live_value(d, {av})"),
            Unary::GroupMin | Unary::GroupMax => {
                unreachable!("GroupMin/GroupMax handled via pre-pass")
            }
        };
        self.line(&format!("let {vn}: {wty} = {expr};"));
    }

    fn emit_binary(&mut self, dst: VReg, op: Binary, a: VReg, b: VReg) {
        let vn = Self::vname(dst);
        let av = Self::vname(a);
        let bv = Self::vname(b);
        let lt = self.graph.ty(a);
        let rt = self.graph.ty(b);
        let out_ty = self.graph.ty(dst);
        let wty = wgsl_ty(&out_ty);

        // Array indexing & local table lookups.
        if matches!(op, Binary::Index | Binary::Entry) {
            if let Some(info) = self.local_arrays.get(&a).copied() {
                let id = dst.0;
                let aid = a.0;
                let def = default_wgsl_expr(&out_ty);
                let max_cap = info.cap.saturating_sub(1);
                if op == Binary::Entry {
                    self.line(&format!("let e_off_{id} = {bv} - arr_start_{aid};"));
                    self.line(&format!(
                        "let {vn}: {wty} = select({def}, arr_{aid}[clamp(e_off_{id}, 0, {max_cap})], e_off_{id} >= 0 && e_off_{id} < arr_len_{aid});"
                    ));
                } else {
                    self.line(&format!(
                        "let {vn}: {wty} = select({def}, arr_{aid}[clamp({bv}, 0, max(arr_len_{aid} - 1, 0))], arr_len_{aid} > 0);"
                    ));
                }
                return;
            }
            // Static array resource in `static_data`.
            let id = dst.0;
            let def = default_wgsl_expr(&out_ty);
            self.line(&format!(
                "let ar_s_{id} = static_data[show.off_arrays + {av} * 2u];"
            ));
            self.line(&format!(
                "let ar_l_{id} = static_data[show.off_arrays + {av} * 2u + 1u];"
            ));
            self.line(&format!("var {vn}: {wty} = {def};"));
            self.line(&format!("if (ar_l_{id} > 0u) {{"));
            self.indent += 1;
            self.line(&format!(
                "let ar_i_{id} = u32(clamp({bv}, 0, i32(ar_l_{id}) - 1));"
            ));
            self.line(&format!(
                "let ar_w_{id} = static_data[show.off_values + ar_s_{id} + ar_i_{id}];"
            ));
            let val_expr = match out_ty {
                Type::Float => format!("real_f32(bitcast<f32>(ar_w_{id}))"),
                Type::Int | Type::Enum(_) => format!("bitcast<i32>(ar_w_{id})"),
                Type::Bool => format!("(ar_w_{id} != 0u)"),
                Type::Color => format!("read_color_table(ar_w_{id})"),
                _ => format!("ar_w_{id}"),
            };
            self.line(&format!("{vn} = {val_expr};"));
            self.indent -= 1;
            self.line("}");
            return;
        }

        // Integer binary ops.
        if lt == Type::Int
            && matches!(
                op,
                Binary::Add
                    | Binary::Subtract
                    | Binary::Multiply
                    | Binary::Divide
                    | Binary::Remainder
                    | Binary::Min
                    | Binary::Max
            )
        {
            let expr = match op {
                Binary::Add => format!("({av} + {bv})"),
                Binary::Subtract => format!("({av} - {bv})"),
                Binary::Multiply => format!("({av} * {bv})"),
                Binary::Divide => format!("donder_idiv({av}, {bv})"),
                Binary::Remainder => format!("donder_irem({av}, {bv})"),
                Binary::Min => format!("min({av}, {bv})"),
                Binary::Max => format!("max({av}, {bv})"),
                _ => unreachable!(),
            };
            self.line(&format!("let {vn}: i32 = {expr};"));
            return;
        }

        // Comparisons.
        if matches!(
            op,
            Binary::Less
                | Binary::LessEqual
                | Binary::Greater
                | Binary::GreaterEqual
                | Binary::Equal
                | Binary::NotEqual
        ) {
            let sym = match op {
                Binary::Less => "<",
                Binary::LessEqual => "<=",
                Binary::Greater => ">",
                Binary::GreaterEqual => ">=",
                Binary::Equal => "==",
                Binary::NotEqual => "!=",
                _ => unreachable!(),
            };
            let expr = if lt == Type::Color {
                if op == Binary::Equal {
                    format!("({av}.x == {bv}.x && {av}.y == {bv}.y && {av}.z == {bv}.z)")
                } else {
                    format!("({av}.x != {bv}.x || {av}.y != {bv}.y || {av}.z != {bv}.z)")
                }
            } else {
                format!("({av} {sym} {bv})")
            };
            self.line(&format!("let {vn}: bool = {expr};"));
            return;
        }

        // Float / Color lifted arithmetic.
        if matches!(
            op,
            Binary::Add
                | Binary::Subtract
                | Binary::Multiply
                | Binary::Divide
                | Binary::Remainder
                | Binary::Min
                | Binary::Max
                | Binary::ValueOr
                | Binary::Atan2
                | Binary::Power
        ) {
            let scalar_op = |x: &str, y: &str| -> String {
                match op {
                    Binary::Add => format!("real_f32({x} + {y})"),
                    Binary::Subtract => format!("real_f32({x} - {y})"),
                    Binary::Multiply => format!("real_f32({x} * {y})"),
                    Binary::Divide => format!("real_f32({x} / {y})"),
                    Binary::Remainder => format!("donder_frem({x}, {y})"),
                    Binary::Min => format!("min_f32({x}, {y})"),
                    Binary::Max => format!("max_f32({x}, {y})"),
                    Binary::ValueOr => format!("value_or_f32({x}, {y})"),
                    Binary::Atan2 => format!("donder_atan2({x}, {y})"),
                    Binary::Power => format!("donder_pow({x}, {y})"),
                    _ => unreachable!(),
                }
            };
            if out_ty == Type::Color {
                let lc = lt == Type::Color;
                let rc = rt == Type::Color;
                let ch = |c: &str| -> String {
                    let lx = if lc { format!("{av}.{c}") } else { av.clone() };
                    let rx = if rc { format!("{bv}.{c}") } else { bv.clone() };
                    scalar_op(&lx, &rx)
                };
                self.line(&format!(
                    "let {vn}: vec3<f32> = vec3<f32>({}, {}, {});",
                    ch("x"),
                    ch("y"),
                    ch("z")
                ));
            } else {
                let expr = scalar_op(&av, &bv);
                self.line(&format!("let {vn}: f32 = {expr};"));
            }
            return;
        }

        // Resource sampling binary ops.
        let expr = match op {
            Binary::CurveSample => format!("sample_curve({av}, {bv})"),
            Binary::CurveIntegral => format!("sample_curve_integral({av}, {bv})"),
            Binary::GradientSample => format!("sample_gradient({av}, {bv}, false, 1.0)"),
            Binary::GlyphAdvance => format!("sample_glyph_advance({av}, {bv})"),
            Binary::MarkAt => format!("sample_mark_at(d, {av}, {bv})"),
            Binary::MarkDuration => format!("sample_mark_duration(d, {av}, {bv})"),
            Binary::MarkLastIndex => format!("sample_mark_last_index(d, {av}, {bv})"),
            _ => unreachable!("handled above"),
        };
        self.line(&format!("let {vn}: {wty} = {expr};"));
    }

    fn emit_ternary(&mut self, dst: VReg, op: Ternary, a: VReg, b: VReg, c: VReg) {
        let vn = Self::vname(dst);
        let av = Self::vname(a);
        let bv = Self::vname(b);
        let cv = Self::vname(c);
        let out_ty = self.graph.ty(dst);
        let wty = wgsl_ty(&out_ty);
        match op {
            Ternary::Clamp => {
                self.line(&format!("let {vn}: f32 = clamp_f32({av}, {bv}, {cv});"));
            }
            Ternary::Mix => {
                if out_ty == Type::Color {
                    self.line(&format!(
                        "let {vn}: vec3<f32> = vec3<f32>(real_f32({av}.x + ({bv}.x - {av}.x) * {cv}), real_f32({av}.y + ({bv}.y - {av}.y) * {cv}), real_f32({av}.z + ({bv}.z - {av}.z) * {cv}));"
                    ));
                } else {
                    self.line(&format!(
                        "let {vn}: f32 = real_f32({av} + ({bv} - {av}) * {cv});"
                    ));
                }
            }
            Ternary::Rgb => {
                self.line(&format!(
                    "let {vn}: vec3<f32> = vec3<f32>({av}, {bv}, {cv});"
                ));
            }
            Ternary::Hsv => {
                self.line(&format!(
                    "let {vn}: vec3<f32> = donder_hsv({av}, {bv}, {cv});"
                ));
            }
            Ternary::MarkText => {
                self.line(&format!(
                    "let {vn}: i32 = sample_mark_text(d, {av}, {bv}, {cv});"
                ));
            }
            Ternary::TrackAt => {
                self.line(&format!("let {vn}: f32 = sample_track({av}, {bv}, {cv});"));
            }
            Ternary::CurveFirstCrossing => {
                self.line(&format!(
                    "let {vn}: f32 = sample_curve_crossing({av}, {bv}, {cv}, false);"
                ));
            }
            Ternary::CurveLastCrossing => {
                self.line(&format!(
                    "let {vn}: f32 = sample_curve_crossing({av}, {bv}, {cv}, true);"
                ));
            }
            Ternary::Partition => {
                let id = dst.0;
                let aid = a.0;
                let cap = self
                    .local_arrays
                    .get(&a)
                    .map_or(0, |info| info.cap)
                    .saturating_sub(1);
                self.line(&format!("var p_lo_{id}: i32 = 0;"));
                self.line(&format!(
                    "var p_hi_{id}: i32 = clamp({bv}, 0, arr_len_{aid});"
                ));
                self.line(&format!("while (p_lo_{id} < p_hi_{id}) {{"));
                self.indent += 1;
                self.line(&format!("let p_mid_{id} = (p_lo_{id} + p_hi_{id}) / 2;"));
                self.line(&format!(
                    "if (arr_{aid}[clamp(p_mid_{id}, 0, {cap})] <= {cv}) {{ p_lo_{id} = p_mid_{id} + 1; }} else {{ p_hi_{id} = p_mid_{id}; }}"
                ));
                self.indent -= 1;
                self.line("}");
                self.line(&format!("let {vn}: {wty} = p_lo_{id};"));
            }
        }
    }

    fn emit_quaternary(
        &mut self,
        dst: VReg,
        op: Quaternary,
        a: VReg,
        b: VReg,
        c: VReg,
        d_arg: VReg,
    ) {
        let vn = Self::vname(dst);
        let av = Self::vname(a);
        let bv = Self::vname(b);
        let cv = Self::vname(c);
        let dv = Self::vname(d_arg);
        match op {
            Quaternary::ImageColor => {
                self.line(&format!(
                    "let {vn}: vec3<f32> = sample_image_color({av}, {bv}, {cv}, {dv});"
                ));
            }
            Quaternary::GlyphCoverage => {
                self.line(&format!(
                    "let {vn}: f32 = sample_glyph_coverage({av}, {bv}, {cv}, {dv});"
                ));
            }
        }
    }

    fn emit_choose(&mut self, v: VReg, scope_loops: &LoopSet) {
        let [cond, yes, no] = self.graph.inputs::<3>(v);
        self.ensure_emitted(cond, scope_loops);

        let mut yes_cone = HashSet::new();
        let mut no_cone = HashSet::new();
        collect_cone_in_scope(
            self.graph,
            yes,
            scope_loops,
            &self.emitted,
            self.mode,
            &mut yes_cone,
        );
        collect_cone_in_scope(
            self.graph,
            no,
            scope_loops,
            &self.emitted,
            self.mode,
            &mut no_cone,
        );

        // Any node needed by BOTH arms (or outside this branch) must be emitted before the `if`.
        let mut shared: Vec<VReg> = yes_cone
            .intersection(&no_cone)
            .copied()
            .filter(|u| self.graph.loops_of(*u) == scope_loops)
            .collect();
        let outer_users = self.collect_outside_users(v, &yes_cone, &no_cone);
        for &u in &outer_users {
            if !shared.contains(&u) {
                shared.push(u);
            }
        }
        shared.sort_unstable();
        for u in shared {
            self.ensure_emitted(u, scope_loops);
        }

        let yes_heavy = self.arm_has_unemitted_work(yes, &yes_cone);
        let no_heavy = self.arm_has_unemitted_work(no, &no_cone);

        let vn = Self::vname(v);
        let ty = self.graph.ty(v);
        let wty = wgsl_ty(&ty);
        let cv = Self::vname(cond);

        if !yes_heavy && !no_heavy {
            self.ensure_emitted(yes, scope_loops);
            self.ensure_emitted(no, scope_loops);
            let yv = Self::vname(yes);
            let nv = Self::vname(no);
            self.line(&format!("let {vn}: {wty} = select({nv}, {yv}, {cv});"));
            self.emitted.insert(v);
            return;
        }

        let def = default_wgsl_expr(&ty);
        self.line(&format!("var {vn}: {wty} = {def};"));
        self.line(&format!("if ({cv}) {{"));
        self.indent += 1;
        let saved = self.emitted.clone();
        self.ensure_emitted(yes, scope_loops);
        let yv = Self::vname(yes);
        self.line(&format!("{vn} = {yv};"));
        self.emitted = saved.clone();
        self.indent -= 1;
        self.line("} else {");
        self.indent += 1;
        self.ensure_emitted(no, scope_loops);
        let nv = Self::vname(no);
        self.line(&format!("{vn} = {nv};"));
        self.emitted = saved;
        self.indent -= 1;
        self.line("}");
        self.emitted.insert(v);
    }

    fn arm_has_unemitted_work(&self, arm: VReg, cone: &HashSet<VReg>) -> bool {
        if self.emitted.contains(&arm) {
            return false;
        }
        cone.iter().any(|&u| {
            !self.emitted.contains(&u)
                && matches!(
                    self.graph.form(u),
                    Name::Fold | Name::Switch | Name::Pick | Name::Choose | Name::Items
                )
        }) || cone.iter().filter(|u| !self.emitted.contains(u)).count() >= 4
    }

    /// Nodes in `cone_a ∪ cone_b` that are used by any node outside `(cone_a ∪ cone_b ∪ {owner})`.
    fn collect_outside_users(
        &self,
        owner: VReg,
        cone_a: &HashSet<VReg>,
        cone_b: &HashSet<VReg>,
    ) -> Vec<VReg> {
        let mut inside: HashSet<VReg> = cone_a.union(cone_b).copied().collect();
        inside.insert(owner);
        let mut escaped = Vec::new();
        for n in self.graph.nodes() {
            if inside.contains(&n) {
                continue;
            }
            for dep in self.graph.dependencies(n) {
                if (cone_a.contains(&dep) || cone_b.contains(&dep)) && !self.emitted.contains(&dep)
                {
                    escaped.push(dep);
                }
            }
        }
        escaped
    }

    fn emit_switch(&mut self, v: VReg, scope_loops: &LoopSet) {
        let args = self.graph.args(v);
        let idx = args[0];
        let arms = &args[1..];
        self.ensure_emitted(idx, scope_loops);

        let codes: Vec<i32> = match self.graph.ty(idx) {
            Type::Enum(options) => options.iter().map(|opt| self.enum_code(opt)).collect(),
            _ => (0..arms.len() as i32).collect(),
        };

        // Collect arm cones and hoist any node used by >1 distinct arm or outside this switch.
        let mut counts: HashMap<VReg, usize> = HashMap::new();
        let mut all_arm_nodes: HashSet<VReg> = HashSet::new();
        let mut unique_arms: Vec<VReg> = Vec::new();
        for &arm in arms {
            if !unique_arms.contains(&arm) {
                unique_arms.push(arm);
            }
        }
        for &arm in &unique_arms {
            let mut cone = HashSet::new();
            collect_cone_in_scope(
                self.graph,
                arm,
                scope_loops,
                &self.emitted,
                self.mode,
                &mut cone,
            );
            for &u in &cone {
                *counts.entry(u).or_insert(0) += 1;
                all_arm_nodes.insert(u);
            }
        }
        let mut hoist: Vec<VReg> = counts
            .into_iter()
            .filter_map(|(u, cnt)| (cnt > 1).then_some(u))
            .collect();
        let mut inside = all_arm_nodes.clone();
        inside.insert(v);
        for n in self.graph.nodes() {
            if inside.contains(&n) {
                continue;
            }
            for dep in self.graph.dependencies(n) {
                if all_arm_nodes.contains(&dep) && !self.emitted.contains(&dep) {
                    hoist.push(dep);
                }
            }
        }
        hoist.sort_unstable();
        hoist.dedup();
        for u in hoist {
            self.ensure_emitted(u, scope_loops);
        }

        let vn = Self::vname(v);
        let ty = self.graph.ty(v);
        let wty = wgsl_ty(&ty);
        let iv = Self::vname(idx);
        let def = default_wgsl_expr(&ty);
        self.line(&format!("var {vn}: {wty} = {def};"));
        self.line(&format!("switch ({iv}) {{"));
        self.indent += 1;
        let saved = self.emitted.clone();
        for (ui, &arm) in unique_arms.iter().enumerate() {
            let matching: Vec<String> = arms
                .iter()
                .zip(&codes)
                .filter(|&(&a, _)| a == arm)
                .map(|(_, &code)| fmt_i32(code))
                .collect();
            let is_last = ui + 1 == unique_arms.len();
            if is_last {
                self.line("default: {");
            } else {
                self.line(&format!("case {}: {{", matching.join(", ")));
            }
            self.indent += 1;
            self.ensure_emitted(arm, scope_loops);
            let av = Self::vname(arm);
            self.line(&format!("{vn} = {av};"));
            self.emitted = saved.clone();
            self.indent -= 1;
            self.line("}");
        }
        self.indent -= 1;
        self.line("}");
        self.emitted.insert(v);
    }

    fn emit_pick(&mut self, v: VReg, scope_loops: &LoopSet) {
        let args = self.graph.args(v);
        let idx = args[0];
        let items = &args[1..];
        self.ensure_emitted(idx, scope_loops);

        let vn = Self::vname(v);
        let ty = self.graph.ty(v);
        let wty = wgsl_ty(&ty);
        if items.is_empty() {
            self.line(&format!("let {vn}: {wty} = {};", default_wgsl_expr(&ty)));
            self.emitted.insert(v);
            return;
        }
        if items.len() == 1 {
            self.ensure_emitted(items[0], scope_loops);
            let a0 = Self::vname(items[0]);
            self.line(&format!("let {vn}: {wty} = {a0};"));
            self.emitted.insert(v);
            return;
        }

        // Emit all items before switching or selecting, or switch lazily when heavy.
        let mut counts: HashMap<VReg, usize> = HashMap::new();
        let mut all_nodes: HashSet<VReg> = HashSet::new();
        for &item in items {
            let mut cone = HashSet::new();
            collect_cone_in_scope(
                self.graph,
                item,
                scope_loops,
                &self.emitted,
                self.mode,
                &mut cone,
            );
            for &u in &cone {
                *counts.entry(u).or_insert(0) += 1;
                all_nodes.insert(u);
            }
        }
        let mut hoist: Vec<VReg> = counts
            .into_iter()
            .filter_map(|(u, cnt)| (cnt > 1).then_some(u))
            .collect();
        let mut inside = all_nodes.clone();
        inside.insert(v);
        for n in self.graph.nodes() {
            if inside.contains(&n) {
                continue;
            }
            for dep in self.graph.dependencies(n) {
                if all_nodes.contains(&dep) && !self.emitted.contains(&dep) {
                    hoist.push(dep);
                }
            }
        }
        hoist.sort_unstable();
        hoist.dedup();
        for u in hoist {
            self.ensure_emitted(u, scope_loops);
        }

        let iv = Self::vname(idx);
        let last_idx = (items.len() - 1) as i32;
        let def = default_wgsl_expr(&ty);
        self.line(&format!("var {vn}: {wty} = {def};"));
        self.line(&format!("switch (clamp({iv}, 0, {last_idx})) {{"));
        self.indent += 1;
        let saved = self.emitted.clone();
        for (i, &item) in items.iter().enumerate() {
            if i + 1 == items.len() {
                self.line("default: {");
            } else {
                self.line(&format!("case {i}: {{"));
            }
            self.indent += 1;
            self.ensure_emitted(item, scope_loops);
            let av = Self::vname(item);
            self.line(&format!("{vn} = {av};"));
            self.emitted = saved.clone();
            self.indent -= 1;
            self.line("}");
        }
        self.indent -= 1;
        self.line("}");
        self.emitted.insert(v);
    }

    fn emit_items(&mut self, v: VReg, scope_loops: &LoopSet) {
        let items = self.graph.args(v);
        for &item in &items {
            self.ensure_emitted(item, scope_loops);
        }
        let elem_ty = self.graph.ty(v).element_type();
        let ewty = wgsl_ty(&elem_ty);
        let cap = (items.len() as u32).max(1);
        let id = v.0;
        let init = if items.is_empty() {
            format!("array<{ewty}, 1>({})", default_wgsl_expr(&elem_ty))
        } else {
            let elems: Vec<String> = items.iter().map(|&it| Self::vname(it)).collect();
            format!("array<{ewty}, {cap}>({})", elems.join(", "))
        };
        self.line(&format!("var arr_{id}: array<{ewty}, {cap}> = {init};"));
        self.line(&format!("let arr_len_{id}: i32 = {};", items.len()));
        self.line(&format!("let arr_start_{id}: i32 = 0;"));
        self.local_arrays.insert(v, LocalArrayInfo { cap });
        self.emitted.insert(v);
    }

    fn emit_fold(&mut self, v: VReg, scope_loops: &LoopSet) {
        let lp_id = self
            .graph
            .fold(v)
            .unwrap_or_else(|| unreachable!("Fold must own a LoopId"));
        let lp = self.graph.loop_(lp_id).clone();

        // 1. Emit loop bounds, default, and all loop-invariant dependencies BEFORE the loop.
        self.ensure_emitted(lp.start, scope_loops);
        self.ensure_emitted(lp.end, scope_loops);
        if let Some(d) = lp.default {
            self.ensure_emitted(d, scope_loops);
        }

        let mut body_deps = HashSet::new();
        collect_all_deps(self.graph, lp.body, &mut body_deps);
        if let Some(f) = lp.filter {
            collect_all_deps(self.graph, f, &mut body_deps);
        }
        let mut invariants: Vec<VReg> = body_deps
            .into_iter()
            .filter(|&u| {
                !self.emitted.contains(&u)
                    && self.graph.loops_of(u).is_subset(scope_loops)
                    && self.graph.form(u) != Name::Binder
                    && !depends_on_neighbor(self.graph, u)
            })
            .collect();
        invariants.sort_unstable();
        for u in invariants {
            self.ensure_emitted(u, scope_loops);
        }

        let vn = Self::vname(v);
        let id = v.0;
        let ty = self.graph.ty(v);
        let wty = wgsl_ty(&ty);
        let start_v = Self::vname(lp.start);
        let end_v = Self::vname(lp.end);
        let idx_v = Self::vname(lp.index);

        let inner_loops = self.graph.loops_of(lp.index).clone();

        // Handle array-producing folds (`Table` / `RunningSum`).
        if matches!(lp.reducer, Reducer::Table | Reducer::RunningSum) {
            let elem_ty = ty.element_type();
            let ewty = wgsl_ty(&elem_ty);
            let is_running = lp.reducer == Reducer::RunningSum;
            let cap = lp
                .max_span
                .min(4096)
                .saturating_add(u32::from(is_running))
                .max(1);
            self.line(&format!("var arr_{id}: array<{ewty}, {cap}>;"));
            // `Binary::Entry` always indexes `Table` and `RunningSum` 0-based.
            self.line(&format!("let arr_start_{id}: i32 = 0;"));
            if is_running {
                self.line(&format!("arr_{id}[0] = 0.0;"));
                self.line(&format!("var run_{id}: f32 = 0.0;"));
                self.line(&format!("var arr_len_{id}: i32 = 1;"));
            } else {
                self.line(&format!("var arr_len_{id}: i32 = 0;"));
            }
            self.line(&format!(
                "for (var {idx_v}: i32 = {start_v}; {idx_v} < {end_v}; {idx_v} = {idx_v} + 1) {{"
            ));
            self.indent += 1;
            let saved = self.emitted.clone();
            self.emitted.insert(lp.index);
            if let Some(f) = lp.filter {
                self.ensure_emitted(f, &inner_loops);
                let fv = Self::vname(f);
                self.line(&format!("if ({fv}) {{"));
                self.indent += 1;
            }
            self.ensure_emitted(lp.body, &inner_loops);
            let bv = Self::vname(lp.body);
            if is_running {
                self.line(&format!("run_{id} = real_f32(run_{id} + {bv});"));
                self.line(&format!(
                    "if (arr_len_{id} < {cap}) {{ arr_{id}[arr_len_{id}] = run_{id}; arr_len_{id} = arr_len_{id} + 1; }}"
                ));
            } else {
                self.line(&format!(
                    "if (arr_len_{id} < {cap}) {{ arr_{id}[arr_len_{id}] = {bv}; arr_len_{id} = arr_len_{id} + 1; }}"
                ));
            }
            if lp.filter.is_some() {
                self.indent -= 1;
                self.line("}");
            }
            self.emitted = saved;
            self.indent -= 1;
            self.line("}");
            self.local_arrays.insert(v, LocalArrayInfo { cap });
            self.emitted.insert(v);
            return;
        }

        // Handle stencil `Tap` folds (`Sum` or `Max` over shifted neighbor samples).
        if self.graph.form(lp.body) == Name::Tap {
            let tap = lp.body;
            let port = self.graph.slot(tap);
            let num_inputs = self.graph.slots.inputs;
            let ec = edges_code(Edges::from(self.graph.tag(tap)));
            let [weight_v, scale_v, pixel_v] = self.graph.tap(tap).unwrap_or([None; 3]);
            if let Some(pv) = pixel_v {
                self.ensure_emitted(pv, scope_loops);
            }
            self.line(&format!(
                "let tap_buf_{id} = dispatch_in_buf(d, {port}u, {num_inputs}u);"
            ));
            self.line(&format!("var {vn}: vec3<f32> = vec3<f32>(0.0, 0.0, 0.0);"));
            self.line(&format!(
                "for (var {idx_v}: i32 = {start_v}; {idx_v} < {end_v}; {idx_v} = {idx_v} + 1) {{"
            ));
            self.indent += 1;
            let saved = self.emitted.clone();
            self.emitted.insert(lp.index);
            self.line(&format!(
                "let tap_col_{id} = read_signal_shifted(tap_buf_{id}, d.frame_idx, plan_pixel, fix_off, fix_len, {idx_v}, {ec}u);"
            ));
            let w_expr = if let Some(wv) = weight_v {
                let prev_n = self.neighbor_expr.replace(format!("tap_n_col_{id}"));
                self.line(&format!("let tap_n_col_{id} = tap_col_{id};"));
                self.ensure_emitted(wv, &inner_loops);
                self.neighbor_expr = prev_n;
                Self::vname(wv)
            } else {
                "1.0".to_string()
            };
            let s_expr = if let Some(sv) = scale_v {
                self.ensure_emitted(sv, &inner_loops);
                Self::vname(sv)
            } else {
                "1.0".to_string()
            };
            let p_expr = pixel_v.map_or_else(|| "1.0".to_string(), Self::vname);
            self.line(&format!(
                "let tap_f_{id} = real_f32(real_f32({w_expr} * {s_expr}) * {p_expr});"
            ));
            if lp.reducer == Reducer::Max {
                self.line(&format!(
                    "{vn} = vec3<f32>(max_f32({vn}.x, real_f32(tap_col_{id}.x * tap_f_{id})), max_f32({vn}.y, real_f32(tap_col_{id}.y * tap_f_{id})), max_f32({vn}.z, real_f32(tap_col_{id}.z * tap_f_{id})));"
                ));
            } else {
                self.line(&format!(
                    "{vn} = vec3<f32>(real_f32({vn}.x + real_f32(tap_col_{id}.x * tap_f_{id})), real_f32({vn}.y + real_f32(tap_col_{id}.y * tap_f_{id})), real_f32({vn}.z + real_f32(tap_col_{id}.z * tap_f_{id})));"
                ));
            }
            self.emitted = saved;
            self.indent -= 1;
            self.line("}");
            self.emitted.insert(v);
            return;
        }

        // General scalar / color reduction (`Sum`, `Product`, `Min`, `Max`, `Any`, `All`, `First`, `Last`).
        let init_expr = if let Some(def_v) = lp.default {
            Self::vname(def_v)
        } else {
            let seed_val = match (lp.reducer, &ty) {
                (Reducer::Max, Type::Float) => Value::Float(f32::NEG_INFINITY),
                (Reducer::Min, Type::Float) => Value::Float(f32::INFINITY),
                _ => reduce_identity(lp.reducer, &ty).unwrap_or_else(|| ty.default_value()),
            };
            self.emit_const_expr(&Constant {
                value: seed_val,
                ty: ty.clone(),
            })
        };

        self.line(&format!("var {vn}: {wty} = {init_expr};"));
        self.line(&format!(
            "for (var {idx_v}: i32 = {start_v}; {idx_v} < {end_v}; {idx_v} = {idx_v} + 1) {{"
        ));
        self.indent += 1;
        let saved = self.emitted.clone();
        self.emitted.insert(lp.index);

        if let Some(f) = lp.filter {
            self.ensure_emitted(f, &inner_loops);
            let fv = Self::vname(f);
            self.line(&format!("if ({fv}) {{"));
            self.indent += 1;
        }

        self.ensure_emitted(lp.body, &inner_loops);
        let bv = Self::vname(lp.body);

        match lp.reducer {
            Reducer::Sum => match ty {
                Type::Int => self.line(&format!("{vn} = {vn} + {bv};")),
                Type::Color => self.line(&format!(
                    "{vn} = vec3<f32>(real_f32({vn}.x + {bv}.x), real_f32({vn}.y + {bv}.y), real_f32({vn}.z + {bv}.z));"
                )),
                _ => self.line(&format!("{vn} = real_f32({vn} + {bv});")),
            },
            Reducer::Min => match ty {
                Type::Int => self.line(&format!("{vn} = min({vn}, {bv});")),
                Type::Color => self.line(&format!(
                    "{vn} = vec3<f32>(min_f32({vn}.x, {bv}.x), min_f32({vn}.y, {bv}.y), min_f32({vn}.z, {bv}.z));"
                )),
                _ => self.line(&format!("{vn} = min_f32({vn}, {bv});")),
            },
            Reducer::Max => match ty {
                Type::Int => self.line(&format!("{vn} = max({vn}, {bv});")),
                Type::Color => self.line(&format!(
                    "{vn} = vec3<f32>(max_f32({vn}.x, {bv}.x), max_f32({vn}.y, {bv}.y), max_f32({vn}.z, {bv}.z));"
                )),
                _ => self.line(&format!("{vn} = max_f32({vn}, {bv});")),
            },
            Reducer::Any => {
                self.line(&format!("if ({bv}) {{ {vn} = true; break; }}"));
            }
            Reducer::All => {
                self.line(&format!("if (!{bv}) {{ {vn} = false; break; }}"));
            }
            Reducer::First => {
                self.line(&format!("{vn} = {bv};"));
                self.line("break;");
            }
            Reducer::Last => {
                self.line(&format!("{vn} = {bv};"));
            }
            Reducer::Table | Reducer::RunningSum => unreachable!(),
        }

        if lp.filter.is_some() {
            self.indent -= 1;
            self.line("}");
        }
        self.emitted = saved;
        self.indent -= 1;
        self.line("}");

        // Project empty float Min/Max sentinel (`±inf`) back to `NaN` (matching strip.rs:1231).
        if matches!(lp.reducer, Reducer::Min | Reducer::Max) && ty == Type::Float {
            self.line(&format!("{vn} = real_f32({vn});"));
        }

        self.emitted.insert(v);
    }
}

fn depends_on_neighbor(graph: &Registers<'_>, v: VReg) -> bool {
    let mut seen = HashSet::new();
    collect_all_deps(graph, v, &mut seen);
    seen.into_iter().any(|u| graph.form(u) == Name::Neighbor)
}

fn edges_code(edges: Edges) -> u32 {
    match edges {
        Edges::Skip => 0,
        Edges::Extend => 1,
        Edges::Mirror => 2,
    }
}
