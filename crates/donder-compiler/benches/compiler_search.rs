//! Controlled search comparison; the same checked source and samples for every profile.
use camino::Utf8PathBuf;
use criterion::{Criterion, criterion_group, criterion_main};
use donder_compiler::{Compiler, tooling::{SearchConfig, profile, with_config, without_rule}};
use donder_model::{Retain, ShowId};
use donder_project_io::check_project;
use donder_runtime::PreparedShow;
use std::hint::black_box;

fn frame_indices(show: &PreparedShow) -> Vec<u32> {
    let count = show.frame_count();
    let samples = count.min(64);
    (0..samples).map(|i| (u64::from(i) * u64::from(count) / u64::from(samples)) as u32).collect()
}

fn compare(reference: &PreparedShow, candidate: &PreparedShow, frames: &[u32]) {
    assert_eq!(reference.frame_count(), candidate.frame_count());
    assert_eq!(reference.frame_rate(), candidate.frame_rate());
    assert_eq!(reference.pixel_count(), candidate.pixel_count());
    let mut a = reference.clone().into_playback();
    let mut b = candidate.clone().into_playback();
    let mut changed = 0u64;
    let mut channels = 0u64;
    let mut max_delta = 0u8;
    let mut examples = 0;
    for &i in frames {
        let a = a.evaluate(reference.frame_time(i));
        let b = b.evaluate(candidate.frame_time(i));
        let mut af = a.fixtures();
        let mut bf = b.fixtures();
        loop {
            match (af.next(), bf.next()) {
                (Some(a), Some(b)) => {
                    assert_eq!(a.fixture_id, b.fixture_id);
                    assert_eq!(a.pixels.len(), b.pixels.len());
                    let fixture = a.fixture_id;
                    for (pixel, (a, b)) in a.pixels.iter().zip(b.pixels).enumerate() {
                        for (channel, (x, y)) in a.to_bytes().into_iter().zip(b.to_bytes()).enumerate() {
                            let delta = x.abs_diff(y);
                            channels += 1;
                            changed += u64::from(delta != 0);
                            max_delta = max_delta.max(delta);
                            if delta >= 128 && examples < 16 {
                                println!("large RGB difference: frame={i} fixture={fixture:?} pixel={pixel} channel={channel} reference={a:?} candidate={b:?} bytes={x}->{y}");
                                examples += 1;
                            }
                        }
                    }
                }
                (None, None) => break,
                _ => panic!("different fixture counts"),
            }
        }
    }
    println!("RGB8 sampled channels={channels} changed={changed} max_delta={max_delta}");
}

fn compiler_search(c: &mut Criterion) {
    let workload = std::env::var("DONDER_SEARCH_SHOW").unwrap_or_else(|_| "layer_test".into());
    let (project, document) = match workload.as_str() {
        "layer_test" => ("starter", "sequences/layer_test.data.donder"),
        "diamond_mine" => ("rydell_house", "sequences/christmas/diamond_mine.data.donder"),
        "most_wonderful_time_2026" => ("rydell_house", "sequences/2026donder/most_wonderful_time_2026.data.donder"),
        "ding_dong_2026" => ("rydell_house", "sequences/2026donder/ding_dong_2026.data.donder"),
        "fein" => ("rydell_house", "sequences/other_music/travis_scott/fein.data.donder"),
        _ => panic!("unknown compiler-search workload: {workload}"),
    };
    let path = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(project);
    let report = check_project(&path, &Default::default(), &mut Default::default());
    println!("workload={workload}, project={project}, diagnostics={}", report.diagnostics.len());
    for diagnostic in &report.diagnostics {
        if diagnostic.severity == donder_project_io::IoDiagnosticSeverity::Error {
            eprintln!("{diagnostic}");
        }
    }
    let session = report.into_session().expect("benchmark project");
    let sequence = *session.project().reusable::<donder_model::Sequence>().keys()
        .find(|id| session.declaration((**id).into()).is_some_and(|(file, name)| {
            file.path().as_str() == document && name.as_str() == workload.as_str()
        })).expect("selected sequence");
    let compile = |compiler: &mut Compiler| {
        compiler.compile(session.project().show(ShowId::Sequence(sequence), Retain::All)
            .expect("selected show").program()).expect("compiled show")
    };
    let legacy = SearchConfig { rounds: 3, unions: 6, extra_nodes: 48, greedy: false, simple: false };
    let baseline = with_config(legacy, || compile(&mut Compiler::default()));
    let frames = frame_indices(&baseline);
    assert!(!frames.is_empty());
    let start = if workload == "layer_test" { 8420 } else { baseline.frame_count() / 2 };
    let dense: Vec<_> = (start..start + 60).filter(|&i| i < baseline.frame_count()).collect();
    assert!(!dense.is_empty());
    let cases = [
        ("baseline", legacy),
        ("greedy_expanded", SearchConfig { rounds: 20, unions: 64, extra_nodes: 512, greedy: true, simple: false }),
        ("simple_expanded", SearchConfig { rounds: 20, unions: 64, extra_nodes: 512, greedy: true, simple: true }),
    ];
    // Isolate the large observed RGB discontinuity from the scoring change
    // and the increased rewrite budget without affecting Criterion timing.
    if workload == "most_wonderful_time_2026" {
        let frame = 14518;
        let nearby: Vec<_> = (frame - 8..=frame + 8)
            .filter(|&i| i < baseline.frame_count()).collect();
        let diagnostic_cases = [
            ("simple_legacy_budget", SearchConfig { simple: true, greedy: true, ..legacy }),
            ("legacy_expanded_budget", SearchConfig { rounds: 20, unions: 64, extra_nodes: 512, ..legacy }),
            ("simple_no_scope_unions", SearchConfig { rounds: 20, unions: 0, extra_nodes: 512, greedy: true, simple: true }),
            ("simple_expanded", cases[2].1),
        ];
        for (name, config) in diagnostic_cases {
            let show = with_config(config, || compile(&mut Compiler::default()));
            println!("diagnostic {name}");
            for &i in &nearby {
                println!("diagnostic frame={i}");
                compare(&baseline, &show, &[i]);
            }
        }
    }
    if workload == "most_wonderful_time_2026" || workload == "diamond_mine" {
        let config = cases[2].1;
        // Use the same sample times and the old reference. A rule whose
        // omission removes the discrepancy is a candidate for investigation.
        for rule in ["seed", "affine", "integer_power", "mix_zero", "clamp_twice",
            "minimum", "maximum", "tail_below", "tail_above", "factor",
            "gradient_bounds", "add", "subtract", "product"] {
            let show = without_rule(rule, || with_config(config, || compile(&mut Compiler::default())));
            println!("rule diagnostic without {rule}");
            compare(&baseline, &show, &frames);
            if workload == "most_wonderful_time_2026" {
                compare(&baseline, &show, &(14510..=14526).collect::<Vec<_>>());
            }
        }
    }
    for (name, config) in cases {
        let (show, stats) = with_config(config, || profile(|| compile(&mut Compiler::default())));
        println!("{name} {config:?} image_bytes={} workspace_bytes={} {stats:?}", show.image_bytes(), show.workspace_bytes());
        compare(&baseline, &show, &frames);
        compare(&baseline, &show, &dense);
        c.bench_function(&format!("compiler_search/{workload}/{name}/cold_compile"), |b| {
            b.iter(|| with_config(config, || black_box(compile(&mut Compiler::default()))));
        });
        let mut compiler = Compiler::default();
        with_config(config, || { compile(&mut compiler); });
        c.bench_function(&format!("compiler_search/{workload}/{name}/warm_compile"), |b| {
            b.iter(|| with_config(config, || black_box(compile(&mut compiler))));
        });
        let mut playback = show.clone().into_playback();
        c.bench_function(&format!("compiler_search/{workload}/{name}/uniform_64_frames"), |b| {
            b.iter(|| {
                playback.restart();
                for &i in &frames {
                    black_box(playback.evaluate(show.frame_time(i)));
                }
            });
        });
        c.bench_function(&format!("compiler_search/{workload}/{name}/dense_60_frames"), |b| {
            b.iter(|| {
                playback.restart();
                for &i in &dense {
                    black_box(playback.evaluate(show.frame_time(i)));
                }
            });
        });
    }
}
criterion_group!(benches, compiler_search);
criterion_main!(benches);
