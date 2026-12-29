//! Translate a `PreparedShow` program's scheduled `body` bytecode into WGSL
//! compute shader source (`@workgroup_size(64, 1, 1)`), plus an optional
//! fixture-parallel `Scan` pre-pass shader when `scans > 0`.
use donder_language::{
    Direction, Edges, FloatBinary, FloatUnary, IntBinary, IntUnary, Shared, SignalPixel,
    vm::{
        Bank, ColorComponent, CompareOp, CurveOp, GlyphOp, ImageOp, Input, Instruction,
        InstructionWord, MarkOp, Reducer, Scratch, Slot, SlotKind,
    },
};
use donder_runtime::gpu::{GpuProgramDesc, GpuProgramTables};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

const PRELUDE: &str = include_str!("prelude.wgsl");

fn assemble_wgsl(body_src: &str) -> String {
    let need_signals = body_src.contains("dispatch_in_buf(") || body_src.contains("read_signal_");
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

/// Compiled WGSL program paired with its content fingerprint (for pipeline caching)
/// and any `query`/`target` `Tabulate` row mappings.
#[derive(Clone, Debug)]
pub struct GpuProgram {
    pub fingerprint: u128,
    pub wgsl: Option<Shared<str>>,
    pub scan_wgsl: Option<Shared<str>>,
    pub tables: GpuProgramTables,
}

/// Compute a stable 128-bit content fingerprint for a program's GPU-relevant
/// bytecode (`body` + `Tabulate` row indices + register counts + result slot).
pub(super) fn program_fingerprint(desc: &GpuProgramDesc<'_>, tables: &GpuProgramTables) -> u128 {
    let body = &desc.code[desc.target_end as usize..];
    let mut h1 = std::collections::hash_map::DefaultHasher::new();
    let mut h2 = std::collections::hash_map::DefaultHasher::new();
    0x6a09_e667_f3bc_c908_u64.hash(&mut h1);
    0xbb67_ae85_84ca_a73b_u64.hash(&mut h2);
    for w in body {
        w.0.hash(&mut h1);
        w.0.hash(&mut h2);
    }
    desc.result.bits().hash(&mut h1);
    desc.scalars.words.hash(&mut h1);
    desc.scalars.flags.hash(&mut h1);
    desc.rows.words.hash(&mut h1);
    desc.rows.flags.hash(&mut h1);
    desc.inputs.hash(&mut h1);
    desc.scans.hash(&mut h1);
    tables.word_rows.hash(&mut h1);
    tables.flag_rows.hash(&mut h1);

    desc.inputs.hash(&mut h2);
    desc.scans.hash(&mut h2);
    desc.result.bits().hash(&mut h2);
    tables.word_rows.hash(&mut h2);
    tables.flag_rows.hash(&mut h2);
    (u128::from(h1.finish()) << 64) | u128::from(h2.finish())
}

/// Scan `query` + `target` (`code[..target_end]`) for any `Instruction::Tabulate`
/// rows that must be uploaded alongside scalars for `body` to read via
/// `Lookup` / `FloatTable` / `Partition` / `Stencil`.
pub(super) fn collect_program_tables(desc: &GpuProgramDesc<'_>) -> GpuProgramTables {
    let mut word_rows: Vec<u16> = Vec::new();
    let mut flag_rows: Vec<u16> = Vec::new();
    let prefix = &desc.code[..desc.target_end as usize];
    let mut pc = 0usize;
    while pc < prefix.len() {
        let inst = InstructionWord::decode(&prefix[pc..]);
        let width = inst.width();
        if let Instruction::Tabulate { bank, dst, len, .. } = inst {
            if let SlotKind::Row(base) = dst.kind() {
                if bank == Bank::Bool {
                    if !flag_rows.contains(&base) {
                        flag_rows.push(base);
                    }
                } else {
                    for ch in 0..bank.width() {
                        let r = base + ch;
                        if !word_rows.contains(&r) {
                            word_rows.push(r);
                        }
                    }
                }
            }
            pc += width + usize::from(len);
        } else {
            pc += width;
        }
    }
    GpuProgramTables {
        word_rows,
        flag_rows,
        has_scans: desc.scans > 0,
    }
}

/// Emit WGSL for a single deduplicated `PreparedShow` program.
pub(super) fn emit_gpu_program(
    desc: &GpuProgramDesc<'_>,
    fingerprint: u128,
    tables: GpuProgramTables,
) -> GpuProgram {
    let body = &desc.code[desc.target_end as usize..];
    if body.is_empty() && desc.result.is_scalar() {
        return GpuProgram {
            fingerprint,
            wgsl: None,
            scan_wgsl: None,
            tables,
        };
    }

    let word_table_map: HashMap<u16, u32> = tables
        .word_rows
        .iter()
        .enumerate()
        .map(|(i, &r)| (r, i as u32))
        .collect();
    let flag_table_map: HashMap<u16, u32> = tables
        .flag_rows
        .iter()
        .enumerate()
        .map(|(i, &r)| (r, (tables.word_rows.len() + i) as u32))
        .collect();

    let mut emitter = WgslEmitter {
        scalars: desc.scalars,
        rows: desc.rows,
        inputs: desc.inputs,
        word_table_map,
        flag_table_map,
        out: String::with_capacity(body.len() * 96 + 1024),
        indent: 1,
        tmp: 0,
        scans: Vec::new(),
        in_scan_pass: false,
        override_read_current: None,
    };

    emitter
        .out
        .push_str("\n@compute @workgroup_size(64, 1, 1)\n");
    emitter
        .out
        .push_str("fn main(@builtin(global_invocation_id) gid: vec3<u32>) {\n");
    emitter.line("let disp_idx = pass_info.x + gid.y;");
    emitter.line("if (gid.y >= pass_info.y) { return; }");
    emitter.line("let d = dispatches[disp_idx];");
    emitter.line("let lane = gid.x;");
    emitter.line("if (lane >= d.pixel_count) { return; }");
    emitter.line("let tp_base = show.off_target_pixels + (d.target_start + lane) * 8u;");
    emitter.line("let plan_pixel = static_data[tp_base];");
    emitter.line("let pix_index = bitcast<i32>(static_data[tp_base + 1u]);");
    emitter.line("let pix_member = bitcast<i32>(static_data[tp_base + 3u]);");
    emitter.line("let pix_strand = bitcast<i32>(static_data[tp_base + 4u]);");
    emitter.line("let pix_along = bitcast<i32>(static_data[tp_base + 5u]);");
    emitter.line("let fix_off = static_data[tp_base + 6u];");
    emitter.line("let fix_len = static_data[tp_base + 7u];");
    emitter.line("let pos_base = show.off_positions + plan_pixel * 3u;");
    emitter.line("let pix_x = bitcast<f32>(static_data[pos_base]);");
    emitter.line("let pix_y = bitcast<f32>(static_data[pos_base + 1u]);");
    emitter.line("let pix_z = bitcast<f32>(static_data[pos_base + 2u]);");

    emitter.emit_register_decls();
    emitter.emit_block(body);

    let r0 = emitter.read_f32(desc.result);
    let r1 = emitter.read_f32(desc.result.channel(1));
    let r2 = emitter.read_f32(desc.result.channel(2));
    emitter.line(&format!(
        "write_pixel_rgb(d.out_buffer, d.frame_idx, plan_pixel, d.compose_mode, vec3<f32>({r0}, {r1}, {r2}));"
    ));
    emitter.out.push_str("}\n");

    let scan_wgsl = if emitter.scans.is_empty() {
        None
    } else {
        Some(Shared::from(emit_scan_shader(
            desc,
            &emitter.word_table_map,
            &emitter.flag_table_map,
            &emitter.scans,
        )))
    };

    GpuProgram {
        fingerprint,
        wgsl: Some(Shared::from(assemble_wgsl(&emitter.out))),
        scan_wgsl,
        tables,
    }
}

struct CapturedScan {
    direction: Direction,
    decay: Slot,
    contribution: Slot,
    cache: u8,
    body: Vec<InstructionWord>,
}

fn emit_scan_shader(
    desc: &GpuProgramDesc<'_>,
    word_table_map: &HashMap<u16, u32>,
    flag_table_map: &HashMap<u16, u32>,
    scans: &[CapturedScan],
) -> String {
    let mut e = WgslEmitter {
        scalars: desc.scalars,
        rows: desc.rows,
        inputs: desc.inputs,
        word_table_map: word_table_map.clone(),
        flag_table_map: flag_table_map.clone(),
        out: String::with_capacity(2048),
        indent: 1,
        tmp: 0,
        scans: Vec::new(),
        in_scan_pass: true,
        override_read_current: None,
    };
    e.out.push_str("\n@compute @workgroup_size(64, 1, 1)\n");
    e.out
        .push_str("fn main(@builtin(global_invocation_id) gid: vec3<u32>) {\n");
    e.line("let fix_idx = gid.x;");
    e.line("if (fix_idx >= show.fixture_count || gid.y >= pass_info.y) { return; }");
    e.line("let d = dispatches[pass_info.x + gid.y];");
    e.line("let fb = show.off_fixtures + fix_idx * 2u;");
    e.line("let fix_off = static_data[fb];");
    e.line("let fix_len = static_data[fb + 1u];");
    e.line("if (fix_len == 0u) { return; }");
    e.line("var pix_index: i32 = 0;");
    e.line("var pix_member: i32 = 0;");
    e.line("var pix_strand: i32 = 0;");
    e.line("var pix_along: i32 = 0;");
    e.line("var pix_x: f32 = 0.0;");
    e.line("var pix_y: f32 = 0.0;");
    e.line("var pix_z: f32 = 0.0;");
    e.emit_register_decls();

    for scan in scans {
        let Some(first) = scan.body.first() else {
            continue;
        };
        let Instruction::Read {
            dst: sample_dst,
            input,
            ..
        } = InstructionWord::decode(std::slice::from_ref(first))
        else {
            continue;
        };
        let decay_expr = e.read_f32(scan.decay);
        let cache = u32::from(scan.cache);
        let forward = matches!(scan.direction, Direction::Forward);
        e.line("{");
        e.indent += 1;
        e.line(&format!("let _decay = {decay_expr};"));
        e.line("var _acc = vec3<f32>(0.0, 0.0, 0.0);");
        e.line(&format!(
            "let _in_buf = dispatch_in_buf(d, {input}u, {}u);",
            desc.inputs
        ));
        e.line("for (var _step = 0u; _step < fix_len; _step = _step + 1u) {");
        e.indent += 1;
        if forward {
            e.line("let plan_pixel = fix_off + _step;");
        } else {
            e.line("let plan_pixel = fix_off + (fix_len - 1u - _step);");
        }
        e.line("let _in_col = read_pixel_rgb(_in_buf, d.frame_idx, plan_pixel);");
        e.write_color(sample_dst, "_in_col");
        e.emit_block(&scan.body[1..]);
        let c0 = e.read_f32(scan.contribution);
        let c1 = e.read_f32(scan.contribution.channel(1));
        let c2 = e.read_f32(scan.contribution.channel(2));
        e.line(&format!(
            "_acc = vec3<f32>(real_f32(_acc.x * _decay + {c0}), real_f32(_acc.y * _decay + {c1}), real_f32(_acc.z * _decay + {c2}));"
        ));
        e.line(&format!(
            "let _sb = d.scan_base + {cache}u * show.buffer_stride + plan_pixel * 3u;"
        ));
        e.line("scan_buffers[_sb] = bitcast<u32>(_acc.x);");
        e.line("scan_buffers[_sb + 1u] = bitcast<u32>(_acc.y);");
        e.line("scan_buffers[_sb + 2u] = bitcast<u32>(_acc.z);");
        e.indent -= 1;
        e.line("}");
        e.indent -= 1;
        e.line("}");
    }

    e.out.push_str("}\n");
    assemble_wgsl(&e.out)
}

struct WgslEmitter {
    scalars: Scratch,
    rows: Scratch,
    inputs: u32,
    word_table_map: HashMap<u16, u32>,
    flag_table_map: HashMap<u16, u32>,
    out: String,
    indent: usize,
    tmp: u32,
    scans: Vec<CapturedScan>,
    in_scan_pass: bool,
    override_read_current: Option<String>,
}

impl WgslEmitter {
    fn next_tmp(&mut self, prefix: &str) -> String {
        let id = self.tmp;
        self.tmp += 1;
        format!("_{prefix}{id}")
    }

    fn line(&mut self, s: &str) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn emit_register_decls(&mut self) {
        for i in 0..self.scalars.words {
            self.line(&format!(
                "var s{i}: u32 = batch_words[d.scalar_base + {i}u];"
            ));
        }
        for i in 0..self.scalars.flags {
            self.line(&format!(
                "var sf{i}: bool = batch_words[d.flag_base + {i}u] != 0u;"
            ));
        }
        for i in 0..self.rows.words {
            self.line(&format!("var w{i}: u32 = 0u;"));
        }
        for i in 0..self.rows.flags {
            self.line(&format!("var f{i}: bool = false;"));
        }
    }

    fn word_var(&self, slot: Slot) -> String {
        match slot.kind() {
            SlotKind::Scalar(i) => format!("s{i}"),
            SlotKind::Row(i) => format!("w{i}"),
            SlotKind::Input(inp) => match inp {
                Input::PixelIndex => "bitcast<u32>(pix_index)".to_string(),
                Input::PixelX => "bitcast<u32>(pix_x)".to_string(),
                Input::PixelY => "bitcast<u32>(pix_y)".to_string(),
                Input::PixelZ => "bitcast<u32>(pix_z)".to_string(),
                Input::PixelMember => "bitcast<u32>(pix_member)".to_string(),
                Input::PixelStrand => "bitcast<u32>(pix_strand)".to_string(),
                Input::PixelAlong => "bitcast<u32>(pix_along)".to_string(),
            },
        }
    }

    fn read_u32(&self, slot: Slot) -> String {
        self.word_var(slot)
    }

    fn read_f32(&self, slot: Slot) -> String {
        match slot.kind() {
            SlotKind::Scalar(i) => format!("bitcast<f32>(s{i})"),
            SlotKind::Row(i) => format!("bitcast<f32>(w{i})"),
            SlotKind::Input(Input::PixelX) => "pix_x".to_string(),
            SlotKind::Input(Input::PixelY) => "pix_y".to_string(),
            SlotKind::Input(Input::PixelZ) => "pix_z".to_string(),
            SlotKind::Input(_) => format!("bitcast<f32>({})", self.word_var(slot)),
        }
    }

    fn read_i32(&self, slot: Slot) -> String {
        match slot.kind() {
            SlotKind::Scalar(i) => format!("bitcast<i32>(s{i})"),
            SlotKind::Row(i) => format!("bitcast<i32>(w{i})"),
            SlotKind::Input(Input::PixelIndex) => "pix_index".to_string(),
            SlotKind::Input(Input::PixelMember) => "pix_member".to_string(),
            SlotKind::Input(Input::PixelStrand) => "pix_strand".to_string(),
            SlotKind::Input(Input::PixelAlong) => "pix_along".to_string(),
            SlotKind::Input(_) => format!("bitcast<i32>({})", self.word_var(slot)),
        }
    }

    fn read_bool(&self, slot: Slot) -> String {
        match slot.kind() {
            SlotKind::Scalar(i) => format!("sf{i}"),
            SlotKind::Row(i) => format!("f{i}"),
            SlotKind::Input(_) => "false".to_string(),
        }
    }

    fn write_u32(&mut self, slot: Slot, expr: &str) {
        let dst = self.word_var(slot);
        self.line(&format!("{dst} = {expr};"));
    }

    fn write_f32(&mut self, slot: Slot, expr: &str) {
        let dst = self.word_var(slot);
        self.line(&format!("{dst} = bitcast<u32>({expr});"));
    }

    fn write_i32(&mut self, slot: Slot, expr: &str) {
        let dst = self.word_var(slot);
        self.line(&format!("{dst} = bitcast<u32>({expr});"));
    }

    fn write_bool(&mut self, slot: Slot, expr: &str) {
        let dst = self.read_bool(slot);
        self.line(&format!("{dst} = {expr};"));
    }

    fn write_color(&mut self, dst: Slot, vec_expr: &str) {
        let tmp = self.next_tmp("col");
        self.line(&format!("let {tmp} = {vec_expr};"));
        self.write_f32(dst, &format!("{tmp}.x"));
        self.write_f32(dst.channel(1), &format!("{tmp}.y"));
        self.write_f32(dst.channel(2), &format!("{tmp}.z"));
    }

    fn read_color_expr(&self, slot: Slot) -> String {
        format!(
            "vec3<f32>({}, {}, {})",
            self.read_f32(slot),
            self.read_f32(slot.channel(1)),
            self.read_f32(slot.channel(2)),
        )
    }

    fn emit_block(&mut self, code: &[InstructionWord]) {
        let mut pc = 0usize;
        while pc < code.len() {
            let inst = InstructionWord::decode(&code[pc..]);
            let width = inst.width();
            pc += width;
            match inst {
                Instruction::Branch {
                    condition,
                    then_len,
                    else_len,
                } => {
                    let then_code = &code[pc..pc + usize::from(then_len)];
                    pc += usize::from(then_len);
                    let else_code = &code[pc..pc + usize::from(else_len)];
                    pc += usize::from(else_len);
                    let cond = self.read_bool(condition);
                    self.line(&format!("if ({cond}) {{"));
                    self.indent += 1;
                    self.emit_block(then_code);
                    self.indent -= 1;
                    if !else_code.is_empty() {
                        self.line("} else {");
                        self.indent += 1;
                        self.emit_block(else_code);
                        self.indent -= 1;
                    }
                    self.line("}");
                }
                Instruction::Switch {
                    index,
                    base,
                    cases,
                    len,
                } => {
                    let nested = &code[pc..pc + usize::from(len)];
                    pc += usize::from(len);
                    let case_count = usize::from(cases);
                    let arms_code = &nested[case_count..];
                    let idx_expr = self.read_i32(index);
                    self.line(&format!("switch ({idx_expr}) {{"));
                    self.indent += 1;
                    let mut arm_groups: Vec<((u16, u16), Vec<i32>)> = Vec::new();
                    for (c, case_word) in nested.iter().enumerate().take(case_count) {
                        let (start, arm_len) = case_word.case();
                        let val = i32::from(base) + c as i32;
                        if let Some((_, vals)) =
                            arm_groups.iter_mut().find(|(k, _)| *k == (start, arm_len))
                        {
                            vals.push(val);
                        } else {
                            arm_groups.push(((start, arm_len), vec![val]));
                        }
                    }
                    for ((start, arm_len), vals) in arm_groups {
                        let mut pat = String::from("case ");
                        for (i, v) in vals.iter().enumerate() {
                            if i > 0 {
                                pat.push_str(", ");
                            }
                            let _ = write!(pat, "{v}");
                        }
                        pat.push_str(": {");
                        self.line(&pat);
                        self.indent += 1;
                        self.emit_block(
                            &arms_code
                                [usize::from(start)..usize::from(start) + usize::from(arm_len)],
                        );
                        self.indent -= 1;
                        self.line("}");
                    }
                    self.line("default: {}");
                    self.indent -= 1;
                    self.line("}");
                }
                Instruction::Reduce {
                    reducer,
                    bank,
                    acc,
                    index,
                    start,
                    end,
                    filter,
                    value,
                    loop_len,
                    contribute_len,
                } => {
                    let loop_code = &code[pc..pc + usize::from(loop_len)];
                    pc += usize::from(loop_len);
                    let contribute = &code[pc..pc + usize::from(contribute_len)];
                    pc += usize::from(contribute_len);
                    self.emit_reduce(
                        reducer, bank, acc, index, start, end, filter, value, loop_code, contribute,
                    );
                }
                Instruction::Stencil {
                    reducer,
                    edges,
                    acc,
                    index,
                    start,
                    end,
                    weight,
                    scale,
                    pixel,
                    weight_len,
                    tap_len,
                } => {
                    let source = &code[pc..pc + usize::from(weight_len)];
                    pc += usize::from(weight_len);
                    let taps = &code[pc..pc + usize::from(tap_len)];
                    pc += usize::from(tap_len);
                    self.emit_stencil(
                        reducer, edges, acc, index, start, end, weight, scale, pixel, source, taps,
                    );
                }
                Instruction::Scan {
                    direction,
                    dst,
                    decay,
                    contribution,
                    cache,
                    body_len,
                } => {
                    let scan_body = &code[pc..pc + usize::from(body_len)];
                    pc += usize::from(body_len);
                    if !self.in_scan_pass {
                        self.scans.push(CapturedScan {
                            direction,
                            decay,
                            contribution,
                            cache,
                            body: scan_body.to_vec(),
                        });
                    }
                    let c = u32::from(cache);
                    let sb = self.next_tmp("sb");
                    self.line(&format!(
                        "let {sb} = d.scan_base + {c}u * show.buffer_stride + plan_pixel * 3u;"
                    ));
                    self.write_u32(dst, &format!("scan_buffers[{sb}]"));
                    self.write_u32(dst.channel(1), &format!("scan_buffers[{sb} + 1u]"));
                    self.write_u32(dst.channel(2), &format!("scan_buffers[{sb} + 2u]"));
                }
                Instruction::Tabulate { len, .. } => {
                    // Tabulate only runs in query/target on CPU; skip if somehow encountered.
                    pc += usize::from(len);
                }
                Instruction::Guard {
                    condition,
                    holds,
                    len,
                } => {
                    let prefix = &code[pc..pc + usize::from(len)];
                    pc += usize::from(len);
                    self.emit_block(prefix);
                    let cond = self.read_bool(condition);
                    if holds {
                        self.line(&format!("if (!({cond})) {{ continue; }}"));
                    } else {
                        self.line(&format!("if ({cond}) {{ continue; }}"));
                    }
                }
                other => self.emit_step(other),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_reduce(
        &mut self,
        reducer: Reducer,
        bank: Bank,
        acc: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        filter: Slot,
        value: Slot,
        loop_code: &[InstructionWord],
        contribute: &[InstructionWord],
    ) {
        let start_e = self.read_i32(start);
        let end_e = self.read_i32(end);
        let iv = self.next_tmp("ri");
        let end_v = self.next_tmp("re");
        self.line(&format!("let {end_v} = {end_e};"));
        self.line(&format!(
            "for (var {iv}: i32 = {start_e}; {iv} < {end_v}; {iv} = {iv} + 1) {{"
        ));
        self.indent += 1;
        self.write_i32(index, &iv);

        // Handle leading Guard prefixes cleanly via `continue`.
        let mut rest = loop_code;
        while rest.first().is_some_and(InstructionWord::is_guard) {
            let Instruction::Guard {
                condition,
                holds,
                len,
            } = InstructionWord::decode(rest)
            else {
                unreachable!()
            };
            let (prefix, tail) = rest[1..].split_at(usize::from(len));
            self.emit_block(prefix);
            let cond = self.read_bool(condition);
            if holds {
                self.line(&format!("if (!({cond})) {{ continue; }}"));
            } else {
                self.line(&format!("if ({cond}) {{ continue; }}"));
            }
            rest = tail;
        }

        self.emit_block(rest);
        if !filter.is_none() {
            let f_expr = self.read_bool(filter);
            self.line(&format!("if (!({f_expr})) {{ continue; }}"));
        }
        self.emit_block(contribute);

        match reducer {
            Reducer::Sum => match bank {
                Bank::Int => {
                    let a = self.read_i32(acc);
                    let v = self.read_i32(value);
                    self.write_i32(acc, &format!("({a} + {v})"));
                }
                Bank::Float => {
                    let a = self.read_f32(acc);
                    let v = self.read_f32(value);
                    self.write_f32(acc, &format!("real_f32({a} + {v})"));
                }
                Bank::Color => {
                    for ch in 0..3 {
                        let a = self.read_f32(acc.channel(ch));
                        let v = self.read_f32(value.channel(ch));
                        self.write_f32(acc.channel(ch), &format!("real_f32({a} + {v})"));
                    }
                }
                _ => {}
            },
            Reducer::Max => match bank {
                Bank::Int => {
                    let a = self.read_i32(acc);
                    let v = self.read_i32(value);
                    self.write_i32(acc, &format!("max({a}, {v})"));
                }
                Bank::Float => {
                    let a = self.read_f32(acc);
                    let v = self.read_f32(value);
                    self.write_f32(acc, &format!("max_f32({a}, {v})"));
                }
                Bank::Color => {
                    for ch in 0..3 {
                        let a = self.read_f32(acc.channel(ch));
                        let v = self.read_f32(value.channel(ch));
                        self.write_f32(acc.channel(ch), &format!("max_f32({a}, {v})"));
                    }
                }
                _ => {}
            },
            Reducer::Min => match bank {
                Bank::Int => {
                    let a = self.read_i32(acc);
                    let v = self.read_i32(value);
                    self.write_i32(acc, &format!("min({a}, {v})"));
                }
                Bank::Float => {
                    let a = self.read_f32(acc);
                    let v = self.read_f32(value);
                    self.write_f32(acc, &format!("min_f32({a}, {v})"));
                }
                Bank::Color => {
                    for ch in 0..3 {
                        let a = self.read_f32(acc.channel(ch));
                        let v = self.read_f32(value.channel(ch));
                        self.write_f32(acc.channel(ch), &format!("min_f32({a}, {v})"));
                    }
                }
                _ => {}
            },
            Reducer::Any => {
                let v = self.read_bool(value);
                self.line(&format!("if ({v}) {{"));
                self.indent += 1;
                self.write_bool(acc, "true");
                self.line("break;");
                self.indent -= 1;
                self.line("}");
            }
            Reducer::All => {
                let v = self.read_bool(value);
                self.line(&format!("if (!({v})) {{"));
                self.indent += 1;
                self.write_bool(acc, "false");
                self.line("break;");
                self.indent -= 1;
                self.line("}");
            }
            Reducer::First => {
                self.emit_assign(bank, acc, value);
                self.line("break;");
            }
            Reducer::Last => {
                self.emit_assign(bank, acc, value);
            }
        }

        self.indent -= 1;
        self.line("}");

        // Project private +/-inf seeds to NaN on float Min/Max loop exit.
        if bank == Bank::Float && matches!(reducer, Reducer::Min | Reducer::Max) {
            let a = self.read_f32(acc);
            self.write_f32(acc, &format!("real_f32({a})"));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_stencil(
        &mut self,
        reducer: Reducer,
        edges: Edges,
        acc: Slot,
        index: Slot,
        start: Slot,
        end: Slot,
        weight: Slot,
        scale: Slot,
        pixel: Slot,
        source: &[InstructionWord],
        taps: &[InstructionWord],
    ) {
        let Some(first_word) = source.first() else {
            return;
        };
        let Instruction::Read {
            dst: sample_dst,
            input,
            ..
        } = InstructionWord::decode(std::slice::from_ref(first_word))
        else {
            return;
        };
        let start_e = self.read_i32(start);
        let end_e = self.read_i32(end);
        let s_v = self.next_tmp("st");
        let e_v = self.next_tmp("se");
        let iv = self.next_tmp("si");
        let ibuf = self.next_tmp("sib");
        let p_fac = self.next_tmp("sp");
        let pixel_e = self.read_f32(pixel);
        let edge_code = match edges {
            Edges::Skip => 0u32,
            Edges::Extend => 1u32,
            Edges::Mirror => 2u32,
        };
        self.line(&format!("let {s_v} = {start_e};"));
        self.line(&format!("let {e_v} = {end_e};"));
        self.line(&format!(
            "let {ibuf} = dispatch_in_buf(d, {input}u, {}u);",
            self.inputs
        ));
        self.line(&format!("let {p_fac} = {pixel_e};"));
        self.line(&format!(
            "for (var {iv}: i32 = {s_v}; {iv} < {e_v}; {iv} = {iv} + 1) {{"
        ));
        self.indent += 1;

        if edges == Edges::Skip {
            let tgt = self.next_tmp("tgt");
            self.line(&format!("let {tgt} = i32(plan_pixel - fix_off) + {iv};"));
            self.line(&format!(
                "if ({tgt} < 0 || u32({tgt}) >= fix_len) {{ continue; }}"
            ));
        }

        self.write_i32(index, &iv);
        let nb = self.next_tmp("nb");
        self.line(&format!(
            "let {nb} = read_signal_shifted({ibuf}, d.frame_idx, plan_pixel, fix_off, fix_len, {iv}, {edge_code}u);"
        ));

        let unit_weight = source.len() == 1 && weight.is_scalar();
        let w_expr = if unit_weight {
            self.read_f32(weight)
        } else {
            self.write_color(sample_dst, &nb);
            let prev_ov = self.override_read_current.replace(nb.clone());
            self.emit_block(&source[1..]);
            self.override_read_current = prev_ov;
            self.read_f32(weight)
        };

        let sc_expr = if taps.is_empty() {
            if let SlotKind::Row(r) = scale.kind()
                && let Some(&tbl_idx) = self.word_table_map.get(&r)
            {
                format!(
                    "bitcast<f32>(batch_words[d.table_base + {}u + u32({iv} - {s_v})])",
                    tbl_idx * 128
                )
            } else {
                self.read_f32(scale)
            }
        } else {
            self.emit_block(taps);
            self.read_f32(scale)
        };

        let fac = self.next_tmp("fac");
        self.line(&format!("let {fac} = ({w_expr}) * ({sc_expr}) * {p_fac};"));
        let is_max = reducer == Reducer::Max;
        for (ch, comp) in [(0u16, "x"), (1, "y"), (2, "z")] {
            let cur = self.read_f32(acc.channel(ch));
            let term = format!("real_f32({nb}.{comp} * {fac})");
            if is_max {
                self.write_f32(acc.channel(ch), &format!("max_f32({cur}, {term})"));
            } else {
                self.write_f32(acc.channel(ch), &format!("real_f32({cur} + {term})"));
            }
        }

        self.indent -= 1;
        self.line("}");
    }

    fn emit_assign(&mut self, bank: Bank, dst: Slot, src: Slot) {
        match bank {
            Bank::Bool => {
                let s = self.read_bool(src);
                self.write_bool(dst, &s);
            }
            Bank::Color => {
                for ch in 0..3 {
                    let s = self.read_u32(src.channel(ch));
                    self.write_u32(dst.channel(ch), &s);
                }
            }
            _ => {
                let s = self.read_u32(src);
                self.write_u32(dst, &s);
            }
        }
    }

    fn emit_step(&mut self, inst: Instruction) {
        use Instruction as I;
        match inst {
            I::Const { bank, dst, bits } => {
                match bank {
                    Bank::Float | Bank::Int => self.write_u32(dst, &format!("{bits}u")),
                    Bank::Bool => self.write_bool(dst, if bits != 0 { "true" } else { "false" }),
                    Bank::Resource => {
                        self.write_u32(
                        dst,
                        &format!("static_data[show.off_program_resources + d.prog_res_base + {bits}u]"),
                    );
                    }
                    Bank::Color => {
                        self.write_color(dst, &format!("read_color_table({bits}u)"));
                    }
                }
            }
            I::Param { bank, dst, index } => {
                let w_expr =
                    format!("static_data[show.off_param_words + d.param_words_base + {index}u]");
                match bank {
                    Bank::Float => {
                        self.write_f32(dst, &format!("real_f32(bitcast<f32>({w_expr}))"));
                    }
                    Bank::Int => self.write_u32(dst, &w_expr),
                    Bank::Bool => self.write_bool(dst, &format!("({w_expr} != 0u)")),
                    Bank::Color => {
                        self.write_color(dst, &format!("read_color_table({w_expr})"));
                    }
                    Bank::Resource => {
                        self.write_u32(
                            dst,
                            &format!(
                                "static_data[show.off_param_resources + d.param_res_base + {index}u]"
                            ),
                        );
                    }
                }
            }
            I::FloatUnary { op, dst, a } => {
                let ae = self.read_f32(a);
                let expr = match op {
                    FloatUnary::Negate => format!("(-({ae}))"),
                    FloatUnary::Smoothstep => format!("donder_smoothstep({ae})"),
                    FloatUnary::Rand => format!("donder_rand({ae})"),
                    FloatUnary::Sin => format!("real_f32(sin({ae}))"),
                    FloatUnary::Cos => format!("real_f32(cos({ae}))"),
                    FloatUnary::Tan => format!("real_f32(tan({ae}))"),
                    FloatUnary::Exp => format!("donder_exp({ae})"),
                    FloatUnary::Log => format!("donder_log({ae})"),
                    FloatUnary::Abs => format!("abs({ae})"),
                    FloatUnary::Floor => format!("floor({ae})"),
                    FloatUnary::Fract => format!("({ae} - floor({ae}))"),
                    FloatUnary::Ceil => format!("ceil({ae})"),
                    FloatUnary::Round => format!("donder_round({ae})"),
                    FloatUnary::Sqrt => format!("donder_sqrt({ae})"),
                };
                self.write_f32(dst, &expr);
            }
            I::FloatBinary {
                op,
                colors,
                dst,
                a,
                b,
            } => {
                let channels = colors.channels();
                for ch in 0..channels {
                    let sa = colors.operand(a, 0, ch);
                    let sb = colors.operand(b, 1, ch);
                    let ae = self.read_f32(sa);
                    let be = self.read_f32(sb);
                    let expr = match op {
                        FloatBinary::Add => format!("real_f32({ae} + {be})"),
                        FloatBinary::Subtract => format!("real_f32({ae} - {be})"),
                        FloatBinary::Multiply => format!("real_f32({ae} * {be})"),
                        FloatBinary::Divide => format!("real_f32({ae} / {be})"),
                        FloatBinary::Remainder => format!("donder_frem({ae}, {be})"),
                        FloatBinary::ValueOr => format!("value_or_f32({ae}, {be})"),
                        FloatBinary::Min => format!("min_f32({ae}, {be})"),
                        FloatBinary::Max => format!("max_f32({ae}, {be})"),
                        FloatBinary::Atan2 => format!("donder_atan2({ae}, {be})"),
                        FloatBinary::Power => format!("donder_pow({ae}, {be})"),
                    };
                    self.write_f32(dst.channel(ch), &expr);
                }
            }
            I::FloatTable {
                op,
                dst,
                a,
                table,
                index,
                start,
            } => {
                let ae = self.read_f32(a);
                let ie = self.read_i32(index);
                let se = self.read_i32(start);
                let be = if let SlotKind::Row(r) = table.kind()
                    && let Some(&tbl_idx) = self.word_table_map.get(&r)
                {
                    format!(
                        "bitcast<f32>(batch_words[d.table_base + {}u + u32({ie} - {se})])",
                        tbl_idx * 128
                    )
                } else {
                    self.read_f32(table)
                };
                let expr = match op {
                    FloatBinary::Add => format!("real_f32({ae} + {be})"),
                    FloatBinary::Subtract => format!("real_f32({ae} - {be})"),
                    FloatBinary::Multiply => format!("real_f32({ae} * {be})"),
                    FloatBinary::Divide => format!("real_f32({ae} / {be})"),
                    FloatBinary::Remainder => format!("donder_frem({ae}, {be})"),
                    FloatBinary::ValueOr => format!("value_or_f32({ae}, {be})"),
                    FloatBinary::Min => format!("min_f32({ae}, {be})"),
                    FloatBinary::Max => format!("max_f32({ae}, {be})"),
                    FloatBinary::Atan2 => format!("donder_atan2({ae}, {be})"),
                    FloatBinary::Power => format!("donder_pow({ae}, {be})"),
                };
                self.write_f32(dst, &expr);
            }
            I::Clamp {
                dst,
                value,
                min,
                max,
            } => {
                let ve = self.read_f32(value);
                let lo = self.read_f32(min);
                let hi = self.read_f32(max);
                self.write_f32(dst, &format!("clamp_f32({ve}, {lo}, {hi})"));
            }
            I::Mix {
                colors,
                dst,
                a,
                b,
                amount,
            } => {
                let te = self.read_f32(amount);
                let t_tmp = self.next_tmp("mt");
                self.line(&format!("let {t_tmp} = {te};"));
                for ch in 0..colors.channels() {
                    let ae = self.read_f32(colors.operand(a, 0, ch));
                    let be = self.read_f32(colors.operand(b, 1, ch));
                    self.write_f32(
                        dst.channel(ch),
                        &format!("real_f32({ae} + ({be} - {ae}) * {t_tmp})"),
                    );
                }
            }
            I::IntUnary { op, dst, a } => {
                let ae = self.read_i32(a);
                let expr = match op {
                    IntUnary::Negate => format!("(0 - {ae})"),
                    IntUnary::Abs => format!("abs({ae})"),
                };
                self.write_i32(dst, &expr);
            }
            I::IntBinary { op, dst, a, b } => {
                let ae = self.read_i32(a);
                let be = self.read_i32(b);
                let expr = match op {
                    IntBinary::Add => format!("({ae} + {be})"),
                    IntBinary::Subtract => format!("({ae} - {be})"),
                    IntBinary::Multiply => format!("({ae} * {be})"),
                    IntBinary::Remainder => format!("donder_irem({ae}, {be})"),
                    IntBinary::FloorDivide => format!("donder_idiv({ae}, {be})"),
                    IntBinary::Min => format!("min({ae}, {be})"),
                    IntBinary::Max => format!("max({ae}, {be})"),
                };
                self.write_i32(dst, &expr);
            }
            I::IntToFloat { dst, a } => {
                let ae = self.read_i32(a);
                self.write_f32(dst, &format!("f32({ae})"));
            }
            I::FloatToInt { dst, a } => {
                let ae = self.read_f32(a);
                self.write_i32(dst, &format!("donder_ftoi({ae})"));
            }
            I::Pair {
                distance,
                dst,
                x,
                a,
                y,
                b,
            } => {
                let xe = self.read_f32(x);
                let ae = self.read_f32(a);
                let ye = self.read_f32(y);
                let be = self.read_f32(b);
                if distance {
                    let dx = self.next_tmp("dx");
                    let dy = self.next_tmp("dy");
                    self.line(&format!("let {dx} = {xe} - {ae};"));
                    self.line(&format!("let {dy} = {ye} - {be};"));
                    self.write_f32(dst, &format!("real_f32({dx} * {dx} + {dy} * {dy})"));
                } else {
                    self.write_f32(dst, &format!("real_f32({xe} * {ae} + {ye} * {be})"));
                }
            }
            I::Compare {
                op,
                bank,
                dst,
                a,
                b,
            } => {
                let expr = match bank {
                    Bank::Float => {
                        let ae = self.read_f32(a);
                        let be = self.read_f32(b);
                        match op {
                            CompareOp::Less => format!("({ae} < {be})"),
                            CompareOp::LessEqual => format!("({ae} <= {be})"),
                            CompareOp::Greater => format!("({ae} > {be})"),
                            CompareOp::GreaterEqual => format!("({ae} >= {be})"),
                            CompareOp::Equal => {
                                format!(
                                    "((!is_nan_f32({ae}) && !is_nan_f32({be}) && {ae} == {be}) || (is_nan_f32({ae}) && is_nan_f32({be})))"
                                )
                            }
                            CompareOp::NotEqual => {
                                format!(
                                    "(!((!is_nan_f32({ae}) && !is_nan_f32({be}) && {ae} == {be}) || (is_nan_f32({ae}) && is_nan_f32({be}))))"
                                )
                            }
                        }
                    }
                    Bank::Int => {
                        let ae = self.read_i32(a);
                        let be = self.read_i32(b);
                        let sym = match op {
                            CompareOp::Less => "<",
                            CompareOp::LessEqual => "<=",
                            CompareOp::Greater => ">",
                            CompareOp::GreaterEqual => ">=",
                            CompareOp::Equal => "==",
                            CompareOp::NotEqual => "!=",
                        };
                        format!("({ae} {sym} {be})")
                    }
                    Bank::Bool => {
                        let ae = self.read_bool(a);
                        let be = self.read_bool(b);
                        let sym = if op == CompareOp::Equal { "==" } else { "!=" };
                        format!("({ae} {sym} {be})")
                    }
                    _ => "false".to_string(),
                };
                self.write_bool(dst, &expr);
            }
            I::ColorComponent { op, dst, color } => {
                let ce = self.read_color_expr(color);
                let expr = match op {
                    ColorComponent::Hue => format!("color_hue({ce})"),
                    ColorComponent::Saturation => format!("color_sat({ce})"),
                    ColorComponent::Intensity => format!("color_intensity({ce})"),
                };
                self.write_f32(dst, &expr);
            }
            I::Hsv {
                dst,
                hue,
                saturation,
                value,
            } => {
                let he = self.read_f32(hue);
                let se = self.read_f32(saturation);
                let ve = self.read_f32(value);
                self.write_color(dst, &format!("donder_hsv({he}, {se}, {ve})"));
            }
            I::Recolor {
                shift,
                dst,
                color,
                hue,
            } => {
                let ce = self.read_color_expr(color);
                let he = self.read_f32(hue);
                self.write_color(dst, &format!("donder_recolor({ce}, {he}, {shift})"));
            }
            I::Curve {
                op,
                dst,
                curve,
                value,
                before,
            } => {
                let ce = self.read_u32(curve);
                let ve = self.read_f32(value);
                let expr = match op {
                    CurveOp::Sample => format!("sample_curve({ce}, {ve})"),
                    CurveOp::Integral => format!("sample_curve_integral({ce}, {ve})"),
                    CurveOp::Crossing => {
                        let be = self.read_f32(before);
                        format!("sample_curve_crossing({ce}, {ve}, {be}, false)")
                    }
                    CurveOp::LastCrossing => {
                        let be = self.read_f32(before);
                        format!("sample_curve_crossing({ce}, {ve}, {be}, true)")
                    }
                };
                self.write_f32(dst, &expr);
            }
            I::Gradient {
                dst,
                gradient,
                position,
                scale,
            } => {
                let ge = self.read_u32(gradient);
                let pe = self.read_f32(position);
                if scale.is_none() {
                    self.write_color(dst, &format!("sample_gradient({ge}, {pe}, false, 1.0)"));
                } else {
                    let se = self.read_f32(scale);
                    self.write_color(dst, &format!("sample_gradient({ge}, {pe}, true, {se})"));
                }
            }
            I::Mark {
                op,
                dst,
                marks,
                operand,
            } => {
                let me = self.read_u32(marks);
                match op {
                    MarkOp::At => {
                        let oe = self.read_i32(operand);
                        self.write_f32(dst, &format!("sample_mark_at({me}, {oe})"));
                    }
                    MarkOp::Duration => {
                        let oe = self.read_i32(operand);
                        self.write_f32(dst, &format!("sample_mark_duration({me}, {oe})"));
                    }
                    MarkOp::LastIndex => {
                        let oe = self.read_f32(operand);
                        self.write_i32(dst, &format!("sample_mark_last_index({me}, {oe})"));
                    }
                }
            }
            I::Track {
                dst,
                track,
                channel,
                time,
            } => {
                let te = self.read_u32(track);
                let ce = self.read_i32(channel);
                let se = self.read_f32(time);
                self.write_f32(dst, &format!("sample_track({te}, {ce}, {se})"));
            }
            I::MarkText {
                dst,
                marks,
                index,
                char,
            } => {
                let me = self.read_u32(marks);
                let ie = self.read_i32(index);
                let ce = self.read_i32(char);
                self.write_i32(dst, &format!("sample_mark_text({me}, {ie}, {ce})"));
            }
            I::Partition {
                dst,
                table,
                len,
                value,
            } => {
                let le = self.read_i32(len);
                let ve = self.read_f32(value);
                let tbl_base = if let SlotKind::Row(r) = table.kind()
                    && let Some(&idx) = self.word_table_map.get(&r)
                {
                    idx * 128
                } else {
                    0
                };
                let lo = self.next_tmp("plo");
                let hi = self.next_tmp("phi");
                let mid = self.next_tmp("pmid");
                let vv = self.next_tmp("pv");
                self.line(&format!("let {vv} = {ve};"));
                self.line(&format!("var {lo}: u32 = 0u;"));
                self.line(&format!("var {hi}: u32 = u32(clamp({le}, 0, 128));"));
                self.line(&format!("while ({lo} < {hi}) {{"));
                self.indent += 1;
                self.line(&format!("let {mid} = ({lo} + {hi}) >> 1u;"));
                self.line(&format!(
                    "if (bitcast<f32>(batch_words[d.table_base + {tbl_base}u + {mid}]) <= {vv}) {{ {lo} = {mid} + 1u; }} else {{ {hi} = {mid}; }}"
                ));
                self.indent -= 1;
                self.line("}");
                self.write_i32(dst, &format!("i32({lo})"));
            }
            I::Glyph {
                op,
                dst,
                font,
                code,
                x,
                y,
            } => {
                let fe = self.read_u32(font);
                let expr = match op {
                    GlyphOp::Height => format!("sample_glyph_height({fe})"),
                    GlyphOp::Advance => {
                        let ce = self.read_i32(code);
                        format!("sample_glyph_advance({fe}, {ce})")
                    }
                    GlyphOp::Coverage => {
                        let ce = self.read_i32(code);
                        let xe = self.read_f32(x);
                        let ye = self.read_f32(y);
                        format!("sample_glyph_coverage({fe}, {ce}, {xe}, {ye})")
                    }
                };
                self.write_f32(dst, &expr);
            }
            I::Image {
                op,
                dst,
                image,
                frame,
                x,
                y,
            } => {
                let ie = self.read_u32(image);
                match op {
                    ImageOp::Width => {
                        self.write_f32(
                            dst,
                            &format!("f32(static_data[show.off_images + {ie}u * 5u])"),
                        );
                    }
                    ImageOp::Height => {
                        self.write_f32(
                            dst,
                            &format!("f32(static_data[show.off_images + {ie}u * 5u + 1u])"),
                        );
                    }
                    ImageOp::Frames => {
                        self.write_u32(
                            dst,
                            &format!("static_data[show.off_images + {ie}u * 5u + 2u]"),
                        );
                    }
                    ImageOp::Rate => {
                        self.write_u32(
                            dst,
                            &format!("static_data[show.off_images + {ie}u * 5u + 3u]"),
                        );
                    }
                    ImageOp::Color => {
                        let fe = self.read_i32(frame);
                        let xe = self.read_f32(x);
                        let ye = self.read_f32(y);
                        self.write_color(
                            dst,
                            &format!("sample_image_color({ie}, {fe}, {xe}, {ye})"),
                        );
                    }
                }
            }
            I::Length {
                marks,
                dst,
                resource,
            } => {
                let re = self.read_u32(resource);
                self.write_i32(dst, &format!("resource_length({marks}, {re})"));
            }
            I::Index {
                bank,
                dst,
                array,
                index,
                default,
            } => {
                let ae = self.read_u32(array);
                let ie = self.read_i32(index);
                let ab = self.next_tmp("ab");
                let astart = self.next_tmp("as");
                let alen = self.next_tmp("al");
                self.line(&format!("let {ab} = show.off_arrays + {ae} * 2u;"));
                self.line(&format!("let {astart} = static_data[{ab}];"));
                self.line(&format!("let {alen} = static_data[{ab} + 1u];"));
                self.line(&format!("if ({alen} == 0u) {{"));
                self.indent += 1;
                self.emit_assign(bank, dst, default);
                self.indent -= 1;
                self.line("} else {");
                self.indent += 1;
                let ci = self.next_tmp("ci");
                let wv = self.next_tmp("aw");
                self.line(&format!("let {ci} = u32(clamp({ie}, 0, i32({alen}) - 1));"));
                self.line(&format!(
                    "let {wv} = static_data[show.off_values + {astart} + {ci}];"
                ));
                match bank {
                    Bank::Bool => self.write_bool(dst, &format!("({wv} != 0u)")),
                    Bank::Color => self.write_color(dst, &format!("read_color_table({wv})")),
                    _ => self.write_u32(dst, &wv),
                }
                self.indent -= 1;
                self.line("}");
            }
            I::Select {
                bank,
                dst,
                condition,
                yes,
                no,
            } => {
                let ce = self.read_bool(condition);
                match bank {
                    Bank::Bool => {
                        let y = self.read_bool(yes);
                        let n = self.read_bool(no);
                        self.write_bool(dst, &format!("select({n}, {y}, {ce})"));
                    }
                    Bank::Color => {
                        let ct = self.next_tmp("sc");
                        self.line(&format!("let {ct} = {ce};"));
                        for ch in 0..3 {
                            let y = self.read_u32(yes.channel(ch));
                            let n = self.read_u32(no.channel(ch));
                            self.write_u32(dst.channel(ch), &format!("select({n}, {y}, {ct})"));
                        }
                    }
                    _ => {
                        let y = self.read_u32(yes);
                        let n = self.read_u32(no);
                        self.write_u32(dst, &format!("select({n}, {y}, {ce})"));
                    }
                }
            }
            I::Move { bank, dst, src } => self.emit_assign(bank, dst, src),
            I::Read { dst, input, pixel } => {
                if matches!(pixel, SignalPixel::Current)
                    && let Some(ov) = self.override_read_current.clone()
                {
                    self.write_color(dst, &ov);
                    return;
                }
                let ib = self.next_tmp("ib");
                self.line(&format!(
                    "let {ib} = dispatch_in_buf(d, {input}u, {}u);",
                    self.inputs
                ));
                match pixel {
                    SignalPixel::Current => {
                        self.write_color(
                            dst,
                            &format!("read_pixel_rgb({ib}, d.frame_idx, plan_pixel)"),
                        );
                    }
                    SignalPixel::Local(idx) => {
                        let ie = self.read_i32(idx);
                        self.write_color(
                            dst,
                            &format!(
                                "read_signal_local({ib}, d.frame_idx, fix_off, fix_len, {ie})"
                            ),
                        );
                    }
                    SignalPixel::Shifted(off, edges) => {
                        let oe = self.read_i32(off);
                        let ec = match edges {
                            Edges::Skip => 0u32,
                            Edges::Extend => 1u32,
                            Edges::Mirror => 2u32,
                        };
                        self.write_color(
                            dst,
                            &format!(
                                "read_signal_shifted({ib}, d.frame_idx, plan_pixel, fix_off, fix_len, {oe}, {ec}u)"
                            ),
                        );
                    }
                }
            }
            I::Lookup {
                bank,
                dst,
                table,
                index,
                start,
            } => {
                let ie = self.read_i32(index);
                let se = self.read_i32(start);
                let off_v = self.next_tmp("lo");
                self.line(&format!("let {off_v} = u32({ie} - {se});"));
                match bank {
                    Bank::Bool => {
                        if let SlotKind::Row(r) = table.kind()
                            && let Some(&tbl_idx) = self.flag_table_map.get(&r)
                        {
                            self.write_bool(
                                dst,
                                &format!(
                                    "(batch_words[d.table_base + {}u + {off_v}] != 0u)",
                                    tbl_idx * 128
                                ),
                            );
                        }
                    }
                    Bank::Color => {
                        for ch in 0..3 {
                            if let SlotKind::Row(r) = table.channel(ch).kind()
                                && let Some(&tbl_idx) = self.word_table_map.get(&r)
                            {
                                self.write_u32(
                                    dst.channel(ch),
                                    &format!(
                                        "batch_words[d.table_base + {}u + {off_v}]",
                                        tbl_idx * 128
                                    ),
                                );
                            }
                        }
                    }
                    _ => {
                        if let SlotKind::Row(r) = table.kind()
                            && let Some(&tbl_idx) = self.word_table_map.get(&r)
                        {
                            self.write_u32(
                                dst,
                                &format!(
                                    "batch_words[d.table_base + {}u + {off_v}]",
                                    tbl_idx * 128
                                ),
                            );
                        }
                    }
                }
            }
            I::Extent { bank, dst, src, .. } => {
                // GPU profile skips CPU strip-guarded folds; for any remaining
                // per-pixel Extent fallback, pass the pixel's own value.
                self.emit_assign(bank, dst, src);
            }
            // CPU strip-compaction instructions are disabled under `TargetProfile::GpuWgsl`.
            I::Context { .. }
            | I::TileBounds { .. }
            | I::Disk { .. }
            | I::Distinct { .. }
            | I::Batch { .. }
            | I::Tile { .. }
            | I::Search { .. }
            | I::Case { .. }
            | I::Branch { .. }
            | I::Switch { .. }
            | I::Reduce { .. }
            | I::Stencil { .. }
            | I::Scan { .. }
            | I::Tabulate { .. }
            | I::Guard { .. } => {}
        }
    }
}
