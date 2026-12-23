//! Controlled search comparison; the same checked source and samples for every profile.
use camino::Utf8PathBuf;
use criterion::{Criterion, criterion_group, criterion_main};
use donder_compiler::{Compiler, tooling::{SearchConfig, profile, with_config}};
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
                    for (a, b) in a.pixels.iter().zip(b.pixels) {
                        for (x, y) in a.to_bytes().into_iter().zip(b.to_bytes()) {
                            let delta = x.abs_diff(y);
                            channels += 1;
                            changed += u64::from(delta != 0);
                            max_delta = max_delta.max(delta);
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
    let path = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    let session = check_project(&path, &Default::default(), &mut Default::default())
        .into_session().expect("starter project");
    let sequence = *session.project().reusable::<donder_model::Sequence>().keys()
        .find(|id| session.declaration((**id).into()).is_some_and(|(file, name)| {
            file.path().as_str() == "sequences/layer_test.data.donder" && name.as_str() == "layer_test"
        })).expect("layer_test");
    let compile = |compiler: &mut Compiler| {
        compiler.compile(session.project().show(ShowId::Sequence(sequence), Retain::All)
            .expect("selected show").program()).expect("compiled show")
    };
    let baseline = with_config(SearchConfig::default(), || compile(&mut Compiler::default()));
    let frames = frame_indices(&baseline);
    assert!(!frames.is_empty());
    let dense: Vec<_> = (8420..8480).filter(|&i| i < baseline.frame_count()).collect();
    assert!(!dense.is_empty());
    let cases = [
        ("baseline", SearchConfig::default()),
        ("greedy_same_budget", SearchConfig { greedy: true, ..SearchConfig::default() }),
        ("greedy_expanded", SearchConfig { rounds: 20, unions: 64, extra_nodes: 512, greedy: true }),
    ];
    for (name, config) in cases {
        let (show, stats) = with_config(config, || profile(|| compile(&mut Compiler::default())));
        println!("{name} {config:?} image_bytes={} workspace_bytes={} {stats:?}", show.image_bytes(), show.workspace_bytes());
        compare(&baseline, &show, &frames);
        compare(&baseline, &show, &dense);
        c.bench_function(&format!("compiler_search/{name}/cold_compile"), |b| {
            b.iter(|| with_config(config, || black_box(compile(&mut Compiler::default()))));
        });
        let mut compiler = Compiler::default();
        with_config(config, || { compile(&mut compiler); });
        c.bench_function(&format!("compiler_search/{name}/warm_compile"), |b| {
            b.iter(|| with_config(config, || black_box(compile(&mut compiler))));
        });
        let mut playback = show.clone().into_playback();
        c.bench_function(&format!("compiler_search/{name}/uniform_64_frames"), |b| {
            b.iter(|| {
                playback.restart();
                for &i in &frames {
                    black_box(playback.evaluate(show.frame_time(i)));
                }
            });
        });
        c.bench_function(&format!("compiler_search/{name}/dense_60_frames"), |b| {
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
