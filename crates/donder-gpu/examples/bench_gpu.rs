//! Accuracy verification and CPU-vs-GPU compile & runtime benchmark across
//! real Donder shows (single-frame preview and 64-frame batch export).

#[cfg(target_os = "windows")]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

use camino::Utf8PathBuf;
use donder_compiler::Compiler;
use donder_gpu::{BatchTimings, GpuContext, GpuPlayback};
use donder_language::time::{SampleTime, sample_time_from_frame};
use donder_model::{
    Controller, DonderProject, FixtureDefinition, FixtureShape, ProjectEdit, Retain, Sequence,
    SequenceId, ShowId,
};
use donder_project_io::{ProjectSession, check_project};
use std::collections::HashMap;
use std::time::Instant;

struct ShowCase {
    label: &'static str,
    project: &'static str,
    sequence_doc: &'static str,
    /// Optional multiplier to duplicate pixels per fixture for high-pixel scaling tests.
    pixel_scale: usize,
}

const CASES: &[ShowCase] = &[
    ShowCase {
        label: "layer_test",
        project: "examples/starter",
        sequence_doc: "sequences/layer_test.data.donder",
        pixel_scale: 1,
    },
    ShowCase {
        label: "hero",
        project: "examples/stanford_room",
        sequence_doc: "sequences/hero.data.donder",
        pixel_scale: 1,
    },
    ShowCase {
        label: "fein",
        project: "examples/rydell_house",
        sequence_doc: "sequences/other_music/travis_scott/fein.data.donder",
        pixel_scale: 1,
    },
    ShowCase {
        label: "diamond_mine",
        project: "examples/rydell_house",
        sequence_doc: "sequences/christmas/diamond_mine.data.donder",
        pixel_scale: 1,
    },
    ShowCase {
        label: "ding_dong_2026",
        project: "examples/rydell_house",
        sequence_doc: "sequences/2026donder/ding_dong_2026.data.donder",
        pixel_scale: 1,
    },
    ShowCase {
        label: "most_wonderful_time_2026",
        project: "examples/rydell_house",
        sequence_doc: "sequences/2026donder/most_wonderful_time_2026.data.donder",
        pixel_scale: 1,
    },
    ShowCase {
        label: "layer_test_x10 (~34k px)",
        project: "examples/starter",
        sequence_doc: "sequences/layer_test.data.donder",
        pixel_scale: 10,
    },
];

fn repo_root() -> Utf8PathBuf {
    let manifest = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest.parent().unwrap().parent().unwrap().to_path_buf()
}

fn find_sequence(session: &ProjectSession, doc_path: &str) -> SequenceId {
    *session
        .project()
        .reusable::<Sequence>()
        .keys()
        .find(|id| {
            session
                .declaration((**id).into())
                .is_some_and(|(doc, _)| doc.path().as_str() == doc_path)
        })
        .unwrap_or_else(|| panic!("missing sequence document {doc_path}"))
}

fn scale_project_pixels(base: &DonderProject, scale: usize) -> DonderProject {
    if scale <= 1 {
        return base.clone();
    }
    let scale = scale as u32;
    let mut project = base.clone();
    let mut setup = project.root().clone();
    setup.routes.clear();
    let mut edits: Vec<ProjectEdit> = Vec::new();
    edits.push(ProjectEdit::Put(setup.into()));
    for &cid in project.reusable::<Controller>().keys() {
        edits.push(ProjectEdit::Remove(cid.into()));
    }
    for (&fid, def) in project.reusable::<FixtureDefinition>() {
        let mut updated = def.clone();
        for el in &mut updated.elements {
            match &mut el.shape {
                FixtureShape::Pixel => {
                    el.shape = FixtureShape::Line {
                        length: 0.25,
                        count: scale,
                    };
                }
                FixtureShape::Line { count, .. }
                | FixtureShape::Polyline { count, .. }
                | FixtureShape::Arc { count, .. } => {
                    *count = count.saturating_mul(scale);
                }
                FixtureShape::Grid { columns, .. } => {
                    *columns = columns.saturating_mul(scale);
                }
            }
        }
        edits.push(ProjectEdit::Put((fid, updated).into()));
    }
    project
        .apply_edits(edits)
        .expect("scaling fixture pixels should produce a valid project");
    project
}

/// Choose `count` consecutive frames inside the busiest window of the show.
fn choose_active_frames(prepared: &donder_runtime::PreparedShow, count: usize) -> Vec<SampleTime> {
    let fps = prepared.frame_rate();
    let total_ticks = prepared.duration().as_ticks();
    let total_frames = ((u64::from(total_ticks) * u64::from(fps)) / 1_000_000) as u32;
    if total_frames == 0 {
        return vec![SampleTime::from_ticks(0); count];
    }
    // Sample ~20 candidate windows across the show and pick the one with highest
    // non-black pixel count on its middle frame.
    let mut pb = prepared.clone().into_playback();
    let mut best_start = 0u32;
    let mut best_lit = 0usize;
    let max_start = total_frames.saturating_sub(count as u32);
    let step = (max_start / 24).max(1);
    let mut s = 0u32;
    while s <= max_start {
        let mid = s + (count as u32) / 2;
        if let Ok(t) = sample_time_from_frame(mid, fps) {
            let lit = pb
                .evaluate(t)
                .colors()
                .iter()
                .filter(|c| c.to_bytes() != [0, 0, 0])
                .count();
            if lit > best_lit {
                best_lit = lit;
                best_start = s;
            }
        }
        if s == max_start {
            break;
        }
        s = (s + step).min(max_start);
    }
    (0..count as u32)
        .map(|i| {
            sample_time_from_frame((best_start + i).min(total_frames.saturating_sub(1)), fps)
                .unwrap_or(SampleTime::from_ticks(0))
        })
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let filter = args.first().map(String::as_str);

    let mut ctx = match GpuContext::new() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR: Failed to initialize GPU context: {e}");
            std::process::exit(1);
        }
    };
    let info = ctx.adapter_info();
    println!(
        "GPU Adapter: {} | Backend: {} | Type: {}",
        info.name, info.backend, info.device_type
    );
    println!();

    let root = repo_root();
    let mut sessions: HashMap<&'static str, ProjectSession> = HashMap::new();

    println!(
        "{:<26} {:>7} {:>5} | {:>8} {:>8} {:>8} {:>7} | {:>6} {:>7} | {:>8} {:>8} {:>8} {:>8} {:>8}",
        "Show",
        "Pixels",
        "Progs",
        "CPU cmp",
        "GPU cmp",
        "WGPU cld",
        "WGPU wrm",
        "MaxDiff",
        "<=1 %",
        "CPU ms/f",
        "GPU1-noR",
        "GPU1+R",
        "B64-noR",
        "B64+R"
    );
    println!("{}", "-".repeat(144));

    for case in CASES {
        if let Some(f) = filter
            && !case.label.contains(f)
        {
            continue;
        }
        let session = sessions.entry(case.project).or_insert_with(|| {
            let path = root.join(case.project);
            check_project(&path, &Default::default(), &mut Default::default())
                .into_session()
                .unwrap_or_else(|e| panic!("failed to load {}: {e:?}", case.project))
        });
        let seq_id = find_sequence(session, case.sequence_doc);
        let project = scale_project_pixels(session.project(), case.pixel_scale);
        let selected = project
            .show(ShowId::Sequence(seq_id), Retain::All)
            .expect("show selection should succeed");

        // 1. CPU compile (cold compiler)
        let t_cpu_cmp = Instant::now();
        let cpu_prepared = Compiler::default()
            .compile(selected.program())
            .expect("CPU compile should succeed");
        let cpu_cmp_ms = t_cpu_cmp.elapsed().as_secs_f64() * 1e3;

        // 2. GPU compile (cold compiler: esat + WGSL emission)
        let t_gpu_cmp = Instant::now();
        let gpu_prepared = Compiler::default()
            .compile_gpu(selected.program())
            .expect("GPU compile should succeed");
        let gpu_cmp_ms = t_gpu_cmp.elapsed().as_secs_f64() * 1e3;

        // 3. wgpu cold pipeline compile
        ctx.clear_pipeline_cache();
        let t_cold_pipe = Instant::now();
        if let Err(e) = ctx.ensure_pipelines(&gpu_prepared) {
            eprintln!("FAILED compiling WGSL for {}: {e}", case.label);
            for (idx, p) in gpu_prepared.programs.iter().enumerate() {
                if let Some(src) = &p.wgsl {
                    eprintln!("--- Program #{idx} WGSL ({} bytes) ---", src.len());
                }
            }
            std::process::exit(1);
        }
        let wgpu_cold_ms = t_cold_pipe.elapsed().as_secs_f64() * 1e3;

        // 4. wgpu warm pipeline check (simulating edit with unchanged program fingerprints)
        let t_warm_pipe = Instant::now();
        let recompiled = ctx.ensure_pipelines(&gpu_prepared).unwrap();
        let wgpu_warm_ms = t_warm_pipe.elapsed().as_secs_f64() * 1e3;
        assert_eq!(recompiled, 0, "warm pipeline cache should hit 100%");

        let plan_pixels = gpu_prepared.prepared.gpu_static_data().offsets.plan_pixels as usize;
        let prog_count = gpu_prepared.programs.len();
        let batch_n = 64usize;
        let frames = choose_active_frames(&cpu_prepared, batch_n);

        // 5. Accuracy verification across all 64 active frames
        let mut cpu_pb = cpu_prepared.clone().into_playback();
        let mut gpu_pb =
            GpuPlayback::new_with_cached_pipelines(&ctx, &gpu_prepared, batch_n as u32)
                .expect("GpuPlayback init should succeed");

        let gpu_batch_colors = gpu_pb
            .evaluate_batch(&ctx, &frames)
            .expect("GPU batch evaluation should succeed");

        let mut max_diff: u8 = 0;
        let mut total_channels: u64 = 0;
        let mut exact_channels: u64 = 0;
        let mut within1_channels: u64 = 0;
        let mut worst_sample: Option<(usize, usize, [u8; 3], [u8; 3])> = None;

        for (fi, &t) in frames.iter().enumerate() {
            let cpu_cols = cpu_pb.evaluate(t).colors();
            let gpu_cols = &gpu_batch_colors[fi * plan_pixels..(fi + 1) * plan_pixels];
            assert_eq!(cpu_cols.len(), gpu_cols.len());
            for (pi, (c, g)) in cpu_cols.iter().zip(gpu_cols.iter()).enumerate() {
                let cb = c.to_bytes();
                let gb = g.to_bytes();
                for ch in 0..3 {
                    let d = cb[ch].abs_diff(gb[ch]);
                    total_channels += 1;
                    if d == 0 {
                        exact_channels += 1;
                    }
                    if d <= 1 {
                        within1_channels += 1;
                    }
                    if d > max_diff {
                        max_diff = d;
                        worst_sample = Some((fi, pi, cb, gb));
                    }
                }
            }
        }
        let within1_pct = if total_channels == 0 {
            100.0
        } else {
            (within1_channels as f64) * 100.0 / (total_channels as f64)
        };
        let exact_pct = if total_channels == 0 {
            100.0
        } else {
            (exact_channels as f64) * 100.0 / (total_channels as f64)
        };

        // 6. Runtime benchmarks (warmup + measured passes)
        let cpu_iters = if plan_pixels > 10_000 { 1 } else { 3 };
        // warmup
        for &t in &frames[..8] {
            std::hint::black_box(cpu_pb.evaluate(t).colors());
        }
        let t_cpu_run = Instant::now();
        for _ in 0..cpu_iters {
            for &t in &frames {
                std::hint::black_box(cpu_pb.evaluate(t).colors());
            }
        }
        let cpu_ms_per_frame =
            t_cpu_run.elapsed().as_secs_f64() * 1e3 / ((cpu_iters * frames.len()) as f64);

        // Warm up GPU boost clocks with sustained batch work before timing.
        let warmup_start = Instant::now();
        while warmup_start.elapsed().as_millis() < 250 {
            gpu_pb.evaluate_batch_gpu_only(&ctx, &frames).unwrap();
        }
        // GPU 1-frame no readback (preview path)
        for &t in &frames[..8] {
            gpu_pb.evaluate_batch_gpu_only(&ctx, &[t]).unwrap();
        }
        let one_count = 32usize;
        let mut g1_nor_samples = Vec::with_capacity(one_count);
        for &t in &frames[..one_count] {
            let s = Instant::now();
            gpu_pb.evaluate_batch_gpu_only(&ctx, &[t]).unwrap();
            g1_nor_samples.push(s.elapsed().as_secs_f64() * 1e3);
        }
        g1_nor_samples.sort_by(f64::total_cmp);
        let g1_nor_ms = g1_nor_samples[one_count / 2];

        // GPU 1-frame with readback
        let mut g1_r_samples = Vec::with_capacity(one_count);
        for &t in &frames[..one_count] {
            let s = Instant::now();
            std::hint::black_box(gpu_pb.evaluate_frame(&ctx, t).unwrap());
            g1_r_samples.push(s.elapsed().as_secs_f64() * 1e3);
        }
        g1_r_samples.sort_by(f64::total_cmp);
        let g1_r_ms = g1_r_samples[one_count / 2];

        // GPU 64-frame batch no readback (median of 7 batches after 2 warmups)
        let batch_iters = 7usize;
        for _ in 0..2 {
            gpu_pb.evaluate_batch_gpu_only(&ctx, &frames).unwrap();
        }
        let mut b64_nor_samples: Vec<(f64, BatchTimings)> = Vec::with_capacity(batch_iters);
        for _ in 0..batch_iters {
            let (tm, _) = gpu_pb.evaluate_batch_timed(&ctx, &frames, false).unwrap();
            b64_nor_samples.push((tm.total_us / (1e3 * frames.len() as f64), tm));
        }
        b64_nor_samples.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (b64_nor_ms, last_nor_timings) = b64_nor_samples[batch_iters / 2];

        // GPU 64-frame batch with readback (export path — median of 7 batches after 2 warmups)
        for _ in 0..2 {
            std::hint::black_box(gpu_pb.evaluate_batch(&ctx, &frames).unwrap());
        }
        let mut b64_r_samples: Vec<(f64, BatchTimings)> = Vec::with_capacity(batch_iters);
        for _ in 0..batch_iters {
            let (tm, cols) = gpu_pb.evaluate_batch_timed(&ctx, &frames, true).unwrap();
            std::hint::black_box(cols);
            b64_r_samples.push((tm.total_us / (1e3 * frames.len() as f64), tm));
        }
        b64_r_samples.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (b64_r_ms, last_r_timings) = b64_r_samples[batch_iters / 2];

        println!(
            "{:<26} {:>7} {:>5} | {:>7.1}m {:>7.1}m {:>7.1}m {:>6.2}m | {:>6} {:>6.2}% | {:>8.3} {:>8.3} {:>8.3} {:>8.3} {:>8.3}",
            case.label,
            plan_pixels,
            prog_count,
            cpu_cmp_ms,
            gpu_cmp_ms,
            wgpu_cold_ms,
            wgpu_warm_ms,
            max_diff,
            within1_pct,
            cpu_ms_per_frame,
            g1_nor_ms,
            g1_r_ms,
            b64_nor_ms,
            b64_r_ms,
        );
        println!(
            "    exact={:.2}% | B64+R breakdown (64f): sched={:.2}ms encode={:.2}ms wait+read={:.2}ms (passes={}, dispatches={}) | B64-noR wait={:.2}ms",
            exact_pct,
            last_r_timings.schedule_us / 1e3,
            last_r_timings.encode_submit_us / 1e3,
            last_r_timings.gpu_wait_us / 1e3,
            last_r_timings.pass_count,
            last_r_timings.dispatch_count,
            last_nor_timings.gpu_wait_us / 1e3,
        );
        if max_diff > 2
            && let Some((fi, pi, cb, gb)) = worst_sample
        {
            println!(
                "    NOTE: worst pixel diff={max_diff} at frame_idx={fi} pixel={pi} CPU={cb:?} GPU={gb:?}"
            );
        }
    }
}
