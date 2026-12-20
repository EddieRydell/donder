use camino::Utf8PathBuf;
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use donder_compiler::Compiler;
use donder_language::{time::sample_time_from_frame, values::Color};
use donder_model::Retain;
use donder_model::{DonderProject, ProjectEdit};
use donder_project_io::check_project;
use donder_runtime::PreparedShow;
use donder_runtime::SequenceFrame;
use donder_test_support::fixtures as effect_fixtures;
use donder_test_support::marks as mark_workload;
use donder_test_support::playback;
use donder_test_support::workload;
use std::hint::black_box;
use std::time::Duration;

const BENCHMARK_SEQUENCE_DOCUMENT: &str = "sequences/layer_test.data.donder";
const BENCHMARK_SEQUENCE_OBJECT: &str = "layer_test";
const PLAYBACK_START_FRAME: u32 = 8420;
const PLAYBACK_FRAME_COUNT: u32 = 60;

const SCENARIOS: [RenderScenario; 7] = [
    RenderScenario {
        frame: 8398,
        checksum: 0xa86e_2634_3f3b_69f3,
        active_clip_count: 15,
    },
    RenderScenario {
        frame: 8450,
        checksum: 0xbc0c_32fc_34f1_6b8a,
        active_clip_count: 30,
    },
    RenderScenario {
        frame: 8494,
        checksum: 0x1eb6_eec0_ec80_1ba7,
        active_clip_count: 32,
    },
    RenderScenario {
        frame: 8530,
        checksum: 0xb133_545c_d3f7_9813,
        active_clip_count: 3,
    },
    RenderScenario {
        frame: 9270,
        checksum: 0x63b9_3b8a_48a9_04fc,
        active_clip_count: 2,
    },
    RenderScenario {
        frame: 9504,
        checksum: 0x1add_7bf1_a43b_473f,
        active_clip_count: 1,
    },
    RenderScenario {
        frame: 9650,
        checksum: 0x6f8e_096d_64eb_ecd9,
        active_clip_count: 2,
    },
];

#[derive(Clone, Copy)]
struct RenderScenario {
    frame: u32,
    checksum: u64,
    active_clip_count: usize,
}

fn bench_render(c: &mut Criterion) {
    pin_benchmark_thread();
    let session = check_project(
        &project_path(),
        &Default::default(),
        &mut Default::default(),
    )
    .into_session()
    .expect("benchmark project should load");
    let sequence_id = session
        .project()
        .reusable::<donder_model::Sequence>()
        .keys()
        .find(|id| {
            session
                .declaration((**id).into())
                .is_some_and(|(document, name)| {
                    document.path().as_str() == BENCHMARK_SEQUENCE_DOCUMENT
                        && name.as_str() == BENCHMARK_SEQUENCE_OBJECT
                })
        })
        .expect("benchmark project should include the layer_test sequence");
    let output = donder_compiler::Compiler::default()
        .compile(
            session
                .project()
                .show(donder_model::ShowId::Sequence(*sequence_id), Retain::All)
                .unwrap()
                .program(),
        )
        .expect("benchmark controller output should prepare");
    let logical_project = render_only_project(session.project());
    let renderer = donder_compiler::Compiler::default()
        .compile(
            logical_project
                .show(donder_model::ShowId::Sequence(*sequence_id), Retain::All)
                .unwrap()
                .program(),
        )
        .expect("benchmark logical fixtures should prepare");
    assert!(renderer.outputs().is_empty());
    assert!(
        renderer
            .fixtures()
            .iter()
            .map(|fixture| (fixture.id, fixture.pixel_count))
            .eq(output
                .fixtures()
                .iter()
                .map(|fixture| (fixture.id, fixture.pixel_count))),
        "render-only preparation must retain every logical fixture"
    );
    assert_scenarios(&renderer);
    let frame_rate = output.frame_rate();

    c.bench_function("prepare_starter", |b| {
        b.iter(|| {
            black_box(
                donder_compiler::Compiler::default()
                    .compile(
                        black_box(session.project())
                            .show(
                                donder_model::ShowId::Sequence(*black_box(sequence_id)),
                                Retain::All,
                            )
                            .unwrap()
                            .program(),
                    )
                    .expect("benchmark project should prepare"),
            )
        });
    });

    let mut scenario_workspace = renderer.clone().into_playback();
    c.bench_function("render_representative_frames", |b| {
        b.iter(|| {
            for scenario in SCENARIOS {
                black_box(scenario_workspace.evaluate(
                    sample_time_from_frame(black_box(scenario.frame), frame_rate).unwrap(),
                ));
            }
        });
    });

    let mut playback_workspace = renderer.clone().into_playback();
    c.bench_function("render_playback_dense_60_frames", |b| {
        b.iter(|| {
            for frame in PLAYBACK_START_FRAME..PLAYBACK_START_FRAME + PLAYBACK_FRAME_COUNT {
                black_box(
                    playback_workspace
                        .evaluate(sample_time_from_frame(black_box(frame), frame_rate).unwrap()),
                );
            }
        });
    });

    c.bench_function("render_playback_dense_cold_60_frames", |b| {
        b.iter_batched(
            || renderer.clone().into_playback(),
            |mut workspace| {
                for frame in PLAYBACK_START_FRAME..PLAYBACK_START_FRAME + PLAYBACK_FRAME_COUNT {
                    black_box(
                        workspace.evaluate(
                            sample_time_from_frame(black_box(frame), frame_rate).unwrap(),
                        ),
                    );
                }
            },
            BatchSize::SmallInput,
        );
    });

    let mut output_workspace = output.into_playback();
    c.bench_function("controller_output_dense_60_frames", |b| {
        b.iter(|| {
            for frame in PLAYBACK_START_FRAME..PLAYBACK_START_FRAME + PLAYBACK_FRAME_COUNT {
                let sample_time = sample_time_from_frame(frame, frame_rate)
                    .expect("benchmark frame should fit the controller clock");
                black_box(output_workspace.evaluate(black_box(sample_time)));
            }
        });
    });
}

// Ding Dong from `examples/rydell_house`: a full show imported from Vixen.
// Its audio is not committed, so the benchmark needs the author's
// `audio/dingdong.mp3` in place.
fn bench_large_show(c: &mut Criterion) {
    pin_benchmark_thread();
    let root = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("examples/rydell_house");
    let session = check_project(&root, &Default::default(), &mut Default::default())
        .into_session()
        .expect("rydell_house should load; it needs its uncommitted audio/dingdong.mp3");
    let sequence_id = session
        .project()
        .reusable::<donder_model::Sequence>()
        .keys()
        .find(|id| {
            session
                .source()
                .declared_name((**id).into())
                .is_some_and(|name| name.as_str() == "ding_dong_2026")
        })
        .expect("rydell_house should include the ding_dong_2026 sequence");

    c.bench_function("prepare_large_show_cold", |b| {
        b.iter(|| {
            black_box(
                donder_compiler::Compiler::default()
                    .compile(
                        black_box(session.project())
                            .show(
                                donder_model::ShowId::Sequence(*black_box(sequence_id)),
                                Retain::All,
                            )
                            .unwrap()
                            .program(),
                    )
                    .expect("large show should prepare"),
            )
        });
    });

    let mut compiler = Compiler::default();
    compiler
        .compile(
            session
                .project()
                .show(donder_model::ShowId::Sequence(*sequence_id), Retain::All)
                .unwrap()
                .program(),
        )
        .expect("large show should prepare");
    c.bench_function("prepare_large_show_warm", |b| {
        b.iter(|| {
            black_box(
                compiler
                    .compile(
                        black_box(session.project())
                            .show(
                                donder_model::ShowId::Sequence(*black_box(sequence_id)),
                                Retain::All,
                            )
                            .unwrap()
                            .program(),
                    )
                    .expect("large show should prepare"),
            )
        });
    });

    let output = donder_compiler::Compiler::default()
        .compile(
            session
                .project()
                .show(donder_model::ShowId::Sequence(*sequence_id), Retain::All)
                .unwrap()
                .program(),
        )
        .expect("large show should prepare");
    let frame_rate = output.frame_rate();
    let start = output.frame_count() / 2;
    let mut workspace = output.into_playback();
    c.bench_function("controller_output_large_show_60_frames", |b| {
        b.iter(|| {
            for frame in start..start + PLAYBACK_FRAME_COUNT {
                let sample_time = sample_time_from_frame(frame, frame_rate)
                    .expect("benchmark frame should fit the controller clock");
                black_box(workspace.evaluate(black_box(sample_time)));
            }
        });
    });
}

fn bench_mark_playback(c: &mut Criterion) {
    use donder_language::time::SampleTime;
    use donder_language::values::Identifier;
    use donder_language::{DonderDuration, DonderTime};
    use donder_language::{values::Curve, values::CurvePoint};
    use donder_model::{CurveValue, ParamValue};
    use donder_model::{MarkCollection, MarkCollectionId};
    pin_benchmark_thread();
    let session = check_project(
        &project_path(),
        &Default::default(),
        &mut Default::default(),
    )
    .into_session()
    .unwrap();
    let source_project = render_only_project(session.project());
    for (name, pulse) in [("pulse", true), ("chase", false)] {
        let mut project = source_project.clone();
        let id = *project
            .reusable::<donder_model::Sequence>()
            .keys()
            .find(|id| {
                session
                    .source()
                    .declared_name((**id).into())
                    .is_some_and(|name| name.as_str() == "layer_test")
            })
            .unwrap();
        let mut source = project.get::<donder_model::Sequence>(id).unwrap().clone();
        let mut clip = (*source.composition.clips[0]).clone();
        let effect = clip.effect_mut().unwrap();
        let gradient = effect.params.get("gradient").unwrap().clone();
        let mark_key = MarkCollectionId(0);
        source.composition.marks = vec![MarkCollection {
            id: mark_key,
            name: donder_language::object_name("profile_beats"),
            description: None,
            display_color: source.composition.layers[0].color,
            marks: (0..32)
                .map(|i| donder_model::Mark::at(DonderTime(Duration::from_millis(2000 + i * 50))))
                .collect(),
        }];
        let effect_name = if pulse { "MarkPulse" } else { "MarkChase" };
        let definition_id = *project
            .reusable::<donder_model::ScriptDefinition>()
            .iter()
            .find(|(_, definition)| definition.name() == effect_name)
            .expect("standard mark effect must be imported")
            .0;
        effect.definition = definition_id;
        effect.layer = source.composition.layers[0].id.clone();
        effect.params.clear();
        clip.placement = donder_model::Placement::Timed {
            start: DonderTime(Duration::ZERO),
            duration: DonderDuration(Duration::from_secs(8)),
        };
        let ramp = ParamValue::Curve(CurveValue::Literal(Curve {
            points: vec![
                CurvePoint {
                    position: 0.0,
                    value: 0.0,
                },
                CurvePoint {
                    position: 1.0,
                    value: 1.0,
                },
            ],
        }));
        let mut values = vec![("beats", ParamValue::Marks(Some(mark_key)))];
        let falloff = ParamValue::Curve(CurveValue::Literal(Curve {
            points: vec![
                CurvePoint {
                    position: 0.0,
                    value: 1.0,
                },
                CurvePoint {
                    position: 1.0,
                    value: 0.0,
                },
            ],
        }));
        if pulse {
            values.extend([
                ("accent", gradient),
                ("pulse_shape", falloff),
                ("decay_seconds", ParamValue::Float(1.2)),
            ]);
        } else {
            values.extend([
                ("gradients", ParamValue::Array(vec![gradient])),
                ("chase_position", ramp),
                ("pulse_shape", falloff),
                ("chase_seconds", ParamValue::Float(1.2)),
            ]);
        }
        clip.effect_mut().unwrap().params.extend(
            values
                .into_iter()
                .map(|(name, value)| (Identifier::new(name.into()).unwrap(), value)),
        );
        source.composition.clips = vec![std::sync::Arc::new(clip)];
        project.put((id, source)).unwrap();
        let prepared = donder_compiler::Compiler::default()
            .compile(
                project
                    .show(donder_model::ShowId::Sequence(id), Retain::All)
                    .unwrap()
                    .program(),
            )
            .unwrap();
        assert!(prepared.outputs().is_empty());
        let (_, duration) = prepared
            .clip_windows()
            .next()
            .expect("constructed fixture must contain a mark effect");
        assert!(duration.as_ticks() > 0);
        assert_eq!(prepared.clip_count(), 1);
        let start = 3_000_000;
        let mut workspace = prepared.clone().into_playback();
        let black = Color::BLACK;
        for frame in [0, 15, 3, 0] {
            let time = SampleTime::from_ticks(start + frame * 8333);
            let colors = workspace.evaluate(time).colors();
            let mut fresh = prepared.clone().into_playback();
            let expected = fresh.evaluate(time).colors();
            assert_eq!(colors, expected);
            assert!(
                colors.iter().any(|&color| color != black),
                "mark window must produce light"
            );
        }
        let mut frame = 0;
        c.bench_function(&format!("prepared_marks/{name}"), |b| {
            b.iter(|| {
                frame = (frame + 1) % 16;
                let colors = workspace
                    .evaluate(black_box(SampleTime::from_ticks(start + frame * 8333)))
                    .colors();
                black_box(colors);
            })
        });
    }
}

fn bench_chase_pulse(c: &mut Criterion) {
    pin_benchmark_thread();
    let cases = [1, 4, 16]
        .into_iter()
        .map(|layers| {
            (
                format!("prepared_chase_pulse/{layers}"),
                workload::chase_pulse_show(200, layers),
            )
        })
        .chain([
            (
                "prepared_device_marks/pulse".into(),
                mark_workload::mark_show(200, true),
            ),
            (
                "prepared_device_marks/chase".into(),
                mark_workload::mark_show(200, false),
            ),
        ]);
    for (name, show) in cases {
        let mut workspace = show.clone().prepare().into_playback();
        let mut output = [vec![0; 600]];
        let mut expected = [vec![0; 600]];
        for frame in [0, 31, 4, 0] {
            for (snapshot, output) in output
                .iter_mut()
                .zip(workspace.evaluate(playback::time(frame)).outputs())
            {
                snapshot.copy_from_slice(output.bytes);
            }
            for (snapshot, output) in expected.iter_mut().zip(
                show.clone()
                    .prepare()
                    .into_playback()
                    .evaluate(playback::time(frame))
                    .outputs(),
            ) {
                snapshot.copy_from_slice(output.bytes);
            }
            assert_eq!(output, expected);
            assert!(output[0].iter().any(|&byte| byte != 0));
        }
        let mut frame = 0;
        c.bench_function(&name, |b| {
            b.iter(|| {
                frame = (frame + 1) % workload::FRAMES;
                black_box(workspace.evaluate(black_box(playback::time(frame))));
            })
        });
    }
}

fn bench_layers(c: &mut Criterion) {
    pin_benchmark_thread();
    for (name, source, params) in effect_fixtures::layer_cases() {
        let invocation = effect_fixtures::prepared_effect(name, source, params);
        for layers in [1, 4, 16] {
            let show = workload::layered_show(200, &invocation, layers);
            let mut workspace = show.clone().prepare().into_playback();
            let mut frame = 0;
            c.bench_function(&format!("prepared_layers/{name}/{layers}"), |b| {
                b.iter(|| {
                    frame = (frame + 1) % workload::FRAMES;
                    black_box(workspace.evaluate(black_box(playback::time(frame))));
                })
            });
        }
    }
}

fn bench_operators(c: &mut Criterion) {
    pin_benchmark_thread();
    let (name, source, params) = effect_fixtures::layer_cases().into_iter().nth(1).unwrap();
    let invocation = effect_fixtures::prepared_effect(name, source, params);
    for (group, modes) in [(
        "prepared_operator",
        [
            ("full", workload::OPERATOR_SOURCE, false),
            ("reuse", workload::OPERATOR_SOURCE, true),
        ],
    )] {
        for count in workload::COUNTS {
            let mut expected = None;
            for (mode, source, reuse) in modes {
                let operator = donder_frontend::check_script(source)
                    .unwrap()
                    .script
                    .into_definitions()
                    .remove(0);
                let mut show = workload::layered_show(count, &invocation, 1);
                workload::apply_operator(&mut show, &operator, reuse);
                let mut workspace = show.clone().prepare().into_playback();
                let mut output = [vec![0; count * 3]];
                let mut checksums = Vec::new();
                for frame in 0..workload::FRAMES {
                    for (snapshot, output) in output
                        .iter_mut()
                        .zip(workspace.evaluate(playback::time(frame)).outputs())
                    {
                        snapshot.copy_from_slice(output.bytes);
                    }
                    checksums.push(workload::checksum(&output[0]));
                }
                if let Some(expected) = &expected {
                    assert_eq!(&checksums, expected);
                } else {
                    expected = Some(checksums);
                }
                let mut frame = 0;
                c.bench_function(&format!("{group}/{mode}/{count}"), |b| {
                    b.iter(|| {
                        frame = (frame + 1) % workload::FRAMES;
                        black_box(workspace.evaluate(black_box(playback::time(frame))));
                    })
                });
            }
        }
    }

    let standard = donder_frontend::check_script(include_str!(
        "../../../examples/starter/operators/standard.donder"
    ))
    .unwrap()
    .script
    .into_definitions();
    let trail = standard
        .iter()
        .find(|operator| operator.name().as_str() == "Trail")
        .unwrap();
    let invert = standard
        .iter()
        .find(|operator| operator.name().as_str() == "Invert")
        .unwrap();
    for count in workload::COUNTS {
        for (name, nested) in [
            ("standard_trail", false),
            ("standard_trail_nested_invert", true),
        ] {
            let mut show = workload::chase_pulse_show(count, 4);
            workload::apply_operator(&mut show, trail, true);
            if nested {
                // Layer -> Trail -> Invert -> Trail: two whole-fixture scans.
                workload::insert_invert(&mut show, invert);
            }
            let mut workspace = show.clone().prepare().into_playback();
            let mut output = [vec![0; count * 3]];
            let mut any_lit = false;
            for frame in (0..workload::FRAMES).chain([12, 0, workload::FRAMES - 1]) {
                let time = playback::time(frame);
                for (snapshot, output) in output.iter_mut().zip(workspace.evaluate(time).outputs())
                {
                    snapshot.copy_from_slice(output.bytes);
                }
                any_lit |= output[0].iter().any(|&byte| byte != 0);
            }
            assert!(any_lit, "{name}/{count} produced only black frames");
            let mut frame = 0;
            c.bench_function(&format!("prepared_operator_chain/{name}/{count}"), |b| {
                b.iter(|| {
                    frame = (frame + 1) % workload::FRAMES;
                    black_box(workspace.evaluate(black_box(playback::time(frame))));
                })
            });
        }
    }
}

fn bench_uniform_resources(c: &mut Criterion) {
    pin_benchmark_thread();
    let invocation = effect_fixtures::uniform_resources();
    let mut expected = None;
    for (name, reuse) in [("full", false), ("reuse", true)] {
        let mut show = workload::layered_show(200, &invocation, 1);
        if !reuse {
            workload::edit_clip(&mut show, workload::unstaged);
        }
        let mut workspace = show.clone().prepare().into_playback();
        let mut output = [vec![0; 600]];
        let checksums = (0..workload::FRAMES)
            .map(|frame| {
                for (snapshot, output) in output
                    .iter_mut()
                    .zip(workspace.evaluate(playback::time(frame)).outputs())
                {
                    snapshot.copy_from_slice(output.bytes);
                }
                assert!(output[0].iter().any(|&byte| byte != 0));
                workload::checksum(&output[0])
            })
            .collect::<Vec<_>>();
        if let Some(expected) = &expected {
            assert_eq!(&checksums, expected);
        } else {
            expected = Some(checksums);
        }
        let mut frame = 0;
        c.bench_function(&format!("prepared_uniform_resources/{name}"), |b| {
            b.iter(|| {
                frame = (frame + 1) % workload::FRAMES;
                black_box(workspace.evaluate(black_box(playback::time(frame))));
            })
        });
    }
}

fn bench_uniform_upstream(c: &mut Criterion) {
    pin_benchmark_thread();
    let (name, source, params) = effect_fixtures::layer_cases().into_iter().next().unwrap();
    let invocation = effect_fixtures::prepared_effect(name, source, params);
    let operator = donder_frontend::check_script(playback::IDENTITY_SOURCE)
        .unwrap()
        .script
        .into_definitions()
        .remove(0);
    for count in [200, 1600] {
        let mut expected = None;
        for reuse in [false, true] {
            let mut show = workload::layered_show(count, &invocation, 1);
            workload::set_uniform_upstream(&mut show, reuse);
            workload::apply_operator(&mut show, &operator, true);
            let mut workspace = show.clone().prepare().into_playback();
            let mut output = [vec![0; count * 3]];
            let mut checksums = Vec::new();
            for frame in 0..workload::FRAMES {
                for (snapshot, output) in output
                    .iter_mut()
                    .zip(workspace.evaluate(playback::time(frame)).outputs())
                {
                    snapshot.copy_from_slice(output.bytes);
                }
                checksums.push(workload::checksum(&output[0]));
            }
            if let Some(expected) = &expected {
                assert_eq!(&checksums, expected);
            } else {
                expected = Some(checksums);
            }
            let mode = if reuse { "reuse" } else { "full" };
            let mut frame = 0;
            c.bench_function(&format!("prepared_uniform_upstream/{mode}/{count}"), |b| {
                b.iter(|| {
                    frame = (frame + 1) % workload::FRAMES;
                    black_box(workspace.evaluate(black_box(playback::time(frame))));
                })
            });
        }
    }
}

fn bench_gamma(c: &mut Criterion) {
    pin_benchmark_thread();
    let (name, source, params) = effect_fixtures::layer_cases().into_iter().nth(1).unwrap();
    let invocation = effect_fixtures::prepared_effect(name, source, params);
    for count in workload::COUNTS {
        let mut show = workload::layered_show(count, &invocation, 1);
        workload::apply_gamma(&mut show, workload::gamma_lookup());
        let mut workspace = show.clone().prepare().into_playback();
        let mut frame = 0;
        c.bench_function(&format!("prepared_gamma/lookup/{count}"), |b| {
            b.iter(|| {
                frame = (frame + 1) % workload::FRAMES;
                black_box(workspace.evaluate(black_box(playback::time(frame))));
            })
        });
    }
}

#[cfg(windows)]
fn pin_benchmark_thread() {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadAffinityMask(thread: *mut c_void, affinity_mask: usize) -> usize;
        fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
    }

    // Logical CPU 0 commonly handles extra OS work. A fixed nonzero CPU also prevents
    // migrations between unlike cores; smaller systems fall back to their final CPU.
    let cpu = std::thread::available_parallelism()
        .map(|count| 2.min(count.get().saturating_sub(1)))
        .unwrap_or(0);
    let thread = unsafe { GetCurrentThread() };
    let previous = unsafe { SetThreadAffinityMask(thread, 1usize << cpu) };
    assert_ne!(previous, 0, "benchmark thread affinity should be set");
    assert_ne!(
        unsafe { SetThreadPriority(thread, 2) },
        0,
        "benchmark thread priority should be raised"
    );
}

#[cfg(target_os = "macos")]
fn pin_benchmark_thread() {
    // macOS has no thread affinity. The user-interactive QoS class keeps the thread on
    // performance cores, so samples are not split between unlike cores.
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }
    assert_eq!(
        unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) },
        0,
        "benchmark thread QoS should be raised"
    );
}

#[cfg(not(any(windows, target_os = "macos")))]
fn pin_benchmark_thread() {}

fn assert_scenarios(sequence: &PreparedShow) {
    let mut playback = sequence.clone().into_playback();
    for scenario in SCENARIOS {
        let time = sample_time_from_frame(scenario.frame, sequence.frame_rate()).unwrap();
        let rendered = playback.evaluate(time);
        assert_eq!(checksum_frame(scenario.frame, &rendered), scenario.checksum);
        assert_eq!(sequence.active_clip_count(time), scenario.active_clip_count);
    }
}

// All logical fixtures remain selected while normal playback has no bytes to pack.
fn render_only_project(source: &DonderProject) -> DonderProject {
    let mut project = source.clone();
    let mut setup = project.root().clone();
    setup.routes.clear();
    let controllers = project
        .reusable::<donder_model::Controller>()
        .keys()
        .map(|&id| ProjectEdit::Remove(id.into()))
        .collect::<Vec<_>>();
    project
        .apply_edits(std::iter::once(ProjectEdit::Put(setup.into())).chain(controllers))
        .expect("render-only fixture should retain a valid typed project");
    project
}

fn project_path() -> Utf8PathBuf {
    Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("examples/starter")
}

fn checksum_frame(frame_index: u32, frame: &SequenceFrame<'_>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    hash = checksum_u64(hash, u64::from(frame_index));
    for element in frame.fixtures() {
        hash = checksum_u32(hash, element.fixture_id);
        hash = checksum_colors_with_seed(hash, element.pixels);
    }
    hash
}

fn checksum_colors_with_seed(hash: u64, colors: &[Color]) -> u64 {
    colors
        .iter()
        .fold(hash, |hash, color| checksum_color(hash, *color))
}

fn checksum_color(hash: u64, color: Color) -> u64 {
    color.to_bytes().into_iter().fold(hash, checksum_u8)
}

fn checksum_u64(hash: u64, value: u64) -> u64 {
    value.to_le_bytes().into_iter().fold(hash, checksum_u8)
}

fn checksum_u32(hash: u64, value: u32) -> u64 {
    value.to_le_bytes().into_iter().fold(hash, checksum_u8)
}

fn checksum_u8(hash: u64, value: u8) -> u64 {
    (hash ^ u64::from(value)).wrapping_mul(0x0000_0100_0000_01b3)
}

fn criterion_config() -> Criterion {
    Criterion::default()
        .warm_up_time(Duration::from_secs(3))
        .measurement_time(Duration::from_secs(5))
        .noise_threshold(0.05)
}

criterion_group! {
    name = benches;
    config = criterion_config();
    targets = bench_render, bench_large_show, bench_layers, bench_gamma, bench_operators, bench_chase_pulse, bench_mark_playback, bench_uniform_resources, bench_uniform_upstream
}
criterion_main!(benches);
