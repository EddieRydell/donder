//! Measure the compiler and playback on real shows, optionally compare a saved reference image.
mod support;

use camino::Utf8PathBuf;
use criterion::{Criterion, criterion_group, criterion_main};
use donder_compiler::Compiler;
use donder_model::{Retain, ShowId};
use donder_project_io::check_project;
use donder_runtime::PreparedShow;
use std::hint::black_box;

// Clip binding allocates many small objects on multiple threads. Measure
// the same heap as the Windows CLI and desktop application.
#[cfg(windows)]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn frame_indices(show: &PreparedShow) -> Vec<u32> {
    let count = show.frame_count();
    let samples = count.min(64);
    (0..samples)
        .map(|i| (u64::from(i) * u64::from(count) / u64::from(samples)) as u32)
        .collect()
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
                        for (channel, (x, y)) in
                            a.to_bytes().into_iter().zip(b.to_bytes()).enumerate()
                        {
                            let delta = x.abs_diff(y);
                            channels += 1;
                            changed += u64::from(delta != 0);
                            max_delta = max_delta.max(delta);
                            if delta >= 128 && examples < 16 {
                                println!(
                                    "large RGB difference: frame={i} fixture={fixture:?} pixel={pixel} channel={channel} reference={a:?} candidate={b:?} bytes={x}->{y}"
                                );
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
    support::pin_benchmark_thread();
    let workload = std::env::var("DONDER_SEARCH_SHOW").unwrap_or_else(|_| "layer_test".into());
    let (project, document) = match workload.as_str() {
        "layer_test" => ("starter", "sequences/layer_test.data.donder"),
        "hero" => ("stanford_room", "sequences/hero.data.donder"),
        "diamond_mine" => (
            "rydell_house",
            "sequences/christmas/diamond_mine.data.donder",
        ),
        "most_wonderful_time_2026" => (
            "rydell_house",
            "sequences/2026donder/most_wonderful_time_2026.data.donder",
        ),
        "ding_dong_2026" => (
            "rydell_house",
            "sequences/2026donder/ding_dong_2026.data.donder",
        ),
        "fein" => (
            "rydell_house",
            "sequences/other_music/travis_scott/fein.data.donder",
        ),
        _ => panic!("unknown compiler-search workload: {workload}"),
    };
    let path = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(project);
    let report = check_project(&path, &Default::default(), &mut Default::default());
    println!(
        "workload={workload}, project={project}, diagnostics={}",
        report.diagnostics.len()
    );
    for diagnostic in &report.diagnostics {
        if diagnostic.severity == donder_project_io::IoDiagnosticSeverity::Error {
            eprintln!("{diagnostic}");
        }
    }
    let session = report.into_session().expect("benchmark project");
    let sequence = *session
        .project()
        .reusable::<donder_model::Sequence>()
        .keys()
        .find(|id| {
            session
                .declaration((**id).into())
                .is_some_and(|(file, name)| {
                    file.path().as_str() == document && name.as_str() == workload.as_str()
                })
        })
        .expect("selected sequence");
    let compile = |compiler: &mut Compiler| {
        compiler
            .compile(
                session
                    .project()
                    .show(ShowId::Sequence(sequence), Retain::All)
                    .expect("selected show")
                    .program(),
            )
            .expect("compiled show")
    };
    // Load the rules, then benchmark a fresh compiler and a reused one
    // in this same process. Project loading never enters a Criterion sample.
    let show = compile(&mut Compiler::default());
    println!(
        "image_bytes={} workspace_bytes={}",
        show.image_bytes(),
        show.workspace_bytes()
    );
    let frames = frame_indices(&show);
    assert!(!frames.is_empty());
    let start = if workload == "layer_test" {
        8420
    } else {
        show.frame_count() / 2
    };
    let dense: Vec<_> = (start..start + 60)
        .filter(|&i| i < show.frame_count())
        .collect();
    assert!(!dense.is_empty());
    if let Some(path) = std::env::var_os("DONDER_REFERENCE") {
        if std::env::var_os("DONDER_RECORD").is_some() {
            fs_err::write(path, show.encode()).expect("save reference image");
        } else {
            let reference = PreparedShow::decode(&fs_err::read(path).expect("reference image"))
                .expect("decode reference");
            println!("spread frames");
            compare(&reference, &show, &frames);
            println!("adjacent frames");
            compare(&reference, &show, &dense);
            if workload == "most_wonderful_time_2026" {
                println!("regression interval");
                let nearby = (14510..=14526).collect::<Vec<_>>();
                // Reassociation may change the raw bits of deterministic random seeds.
                // Report all differences, including this known sensitive interval.
                compare(&reference, &show, &nearby);
            }
        }
    }
    c.bench_function(&format!("compiler_search/{workload}/cold_compile"), |b| {
        b.iter(|| black_box(compile(&mut Compiler::default())));
    });
    let mut compiler = Compiler::default();
    compile(&mut compiler);
    c.bench_function(&format!("compiler_search/{workload}/warm_compile"), |b| {
        b.iter(|| black_box(compile(&mut compiler)));
    });
    let mut playback = show.clone().into_playback();
    c.bench_function(
        &format!("compiler_search/{workload}/uniform_64_frames"),
        |b| {
            b.iter(|| {
                playback.restart();
                for &i in &frames {
                    black_box(playback.evaluate(show.frame_time(i)));
                }
            });
        },
    );
    c.bench_function(
        &format!("compiler_search/{workload}/dense_60_frames"),
        |b| {
            b.iter(|| {
                playback.restart();
                for &i in &dense {
                    black_box(playback.evaluate(show.frame_time(i)));
                }
            });
        },
    );
}
criterion_group!(benches, compiler_search);
criterion_main!(benches);
