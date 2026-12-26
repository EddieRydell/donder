use camino::Utf8PathBuf;
use donder_project_io::check_project;

use donder_model::Retain;

use donder_language::{time::SampleTime, time::sample_time_from_frame};
use donder_runtime::SequenceFrame;

fn example(name: &str) -> donder_project_io::ProjectSession {
    let path = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("examples")
        .join(name);
    check_project(&path, &Default::default(), &mut Default::default())
        .into_session()
        .unwrap_or_else(|error| panic!("failed to load {name}: {error:?}"))
}

#[test]
fn starter_prepares_and_produces_exact_controller_widths() {
    let session = example("starter");
    let sequence_id = session
        .project()
        .reusable::<donder_model::Sequence>()
        .keys()
        .next()
        .unwrap();
    let renderer = crate::Compiler::default()
        .compile(
            session
                .project()
                .show(donder_model::ShowId::Sequence(*sequence_id), Retain::All)
                .unwrap()
                .program(),
        )
        .unwrap();
    let mut playback = renderer.into_playback();
    let frame = playback.evaluate(SampleTime::from_ticks(0));
    let controllers_store = session.project().reusable::<donder_model::Controller>();
    let expected_ports = controllers_store
        .keys()
        .map(|id| {
            session
                .project()
                .get::<donder_model::Controller>(*id)
                .unwrap()
                .outputs()
                .len()
        })
        .sum::<usize>();
    assert_eq!(frame.outputs().len(), expected_ports);
    for port_frame in frame.outputs() {
        let output = port_frame.output;
        let slots = port_frame.bytes;
        let controller = session
            .project()
            .reusable::<donder_model::Controller>()
            .get(
                controllers_store
                    .get_index(output.controller_index as usize)
                    .unwrap()
                    .0,
            )
            .unwrap();
        let width = controller
            .output_width(controller.runtime_output(output.port))
            .unwrap();
        assert_eq!(slots.len(), width as usize);
    }
}

#[test]
fn starter_sequence_behavioral_checksums_run_in_the_normal_test_gate() {
    let session = example("starter");
    let sequence_id = session
        .project()
        .reusable::<donder_model::Sequence>()
        .get_index(1)
        .unwrap()
        .0;
    let renderer = crate::Compiler::default()
        .compile(
            session
                .project()
                .show(donder_model::ShowId::Sequence(*sequence_id), Retain::All)
                .unwrap()
                .program(),
        )
        .unwrap();
    let time = sample_time_from_frame(3594, renderer.frame_rate()).unwrap();
    let mut playback = renderer.into_playback();
    let rendered = playback.evaluate(time);
    assert_eq!(checksum_frame(3594, &rendered), 0x8e17_0149_b1c7_4e56);
}

#[test]
fn output_fixtures_preserve_layout_instance_order() {
    let session = example("starter");
    let sequence_id = session
        .project()
        .reusable::<donder_model::Sequence>()
        .keys()
        .next()
        .unwrap();
    let renderer = crate::Compiler::default()
        .compile(
            session
                .project()
                .show(donder_model::ShowId::Sequence(*sequence_id), Retain::All)
                .unwrap()
                .program(),
        )
        .unwrap();
    let time = sample_time_from_frame(renderer.frame_rate(), renderer.frame_rate()).unwrap();
    let mut playback = renderer.into_playback();
    let frame = playback.evaluate(time);
    assert_eq!(
        frame
            .fixtures()
            .map(|fixture| fixture.fixture_id)
            .collect::<Vec<_>>(),
        // Item 1 is the `all_outputs` group around the 30 fixtures.
        (2..=31).collect::<Vec<_>>()
    );
    assert!(frame.fixtures().all(|fixture| fixture.pixels.len() == 113));
}

fn checksum_frame(frame_index: u32, frame: &SequenceFrame<'_>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    hash = checksum_u64(hash, u64::from(frame_index));
    for fixture in frame.fixtures() {
        hash = checksum_u32(hash, fixture.fixture_id);
        for color in fixture.pixels {
            hash = color.to_bytes().into_iter().fold(hash, checksum_u8);
        }
    }
    hash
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

#[test]
fn target_limits_do_not_define_the_source_language() {
    let source =
        "effect Large { sample { let a = table for i in 0..200 { i }; rgb(a[0],0.0,0.0) } }";
    let defs = donder_frontend::check_script(source)
        .unwrap()
        .script
        .into_definitions();
    let diagnostic = crate::compile_baseline(&defs[0]).unwrap_err();
    assert!(diagnostic.to_string().contains("table"));
    assert!(
        donder_frontend::analyze_script(source)
            .diagnostics
            .is_empty()
    );
    assert!(matches!(
        crate::compile_definition(&defs[0]),
        Err(crate::TargetError::Target {
            limit: crate::LowerError::Table(_),
            ..
        })
    ));
}

#[test]
fn every_signature_elaborates_and_has_a_source_observation() {
    use donder_frontend::{ArgType, BUILTINS};

    use donder_language::{values::Type, values::Value};
    struct Query;
    impl crate::Observation for Query {
        fn context(&self, name: donder_language::ir::Context) -> Option<Value> {
            match name {
                donder_language::ir::Context::Time => Some(Value::Float(0.25)),
                _ => None,
            }
        }
    }
    for builtin in BUILTINS {
        for signature in builtin.signatures {
            let args = signature
                .args
                .iter()
                .map(|(_, arg)| match arg {
                    ArgType::Point => "(0.25,0.75)",
                    ArgType::Array => "[1,2]",
                    ArgType::Text | ArgType::Is(Type::Text) => r#""abc""#,
                    ArgType::Is(Type::Color) => "#804020",
                    ArgType::Is(Type::Int) => "1",
                    ArgType::Is(Type::Float) => "amount",
                    ArgType::Is(Type::Bool) => "true",
                    ArgType::Is(Type::Marks) => "events",
                    ArgType::Is(Type::Image) => "picture",
                    ArgType::Is(Type::Font) => "face",
                    ArgType::Is(Type::Curve) => "path",
                    _ => panic!("supply an input for {arg:?}"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let result = match &signature.result {
                ArgType::Point => "rgb(x.0,x.1,0.0)",
                ArgType::Is(Type::Color) => "x",
                ArgType::Is(Type::Bool) => "if x { #ffffff } else { #000000 }",
                ArgType::Is(Type::Text) => "rgb(text_length(x),0.0,0.0)",
                ArgType::Is(Type::Float | Type::Int) => "rgb(x,0.0,0.0)",
                other => panic!("supply an observation for {other:?}"),
            };
            let source = format!(
                "effect Probe {{ param amount: float in 0.0..1.0; param events: marks; param face: font; param picture: image; param path: curve in 0.0..1.0; sample {{ let x = {}({args}); {result} }} }}",
                builtin.name
            );
            let defs = donder_frontend::check_script(&source)
                .unwrap_or_else(|err| panic!("{source}: {err:?}"))
                .script
                .into_definitions();
            crate::compile_definition(&defs[0]).unwrap_or_else(|err| panic!("{source}: {err:?}"));
            crate::compile_baseline(&defs[0]).unwrap_or_else(|err| panic!("{source}: {err:?}"));
            let d = &defs[0];
            let values = d
                .body()
                .graph
                .params()
                .iter()
                .map(|p| p.ty.default_value())
                .collect();
            assert!(
                crate::reference(d, values)
                    .unwrap()
                    .sample(&Query)
                    .is_some(),
                "{source}"
            );
        }
    }
}

#[test]
fn a_concrete_application_can_fit_when_its_open_definition_cannot() {
    use donder_language::values::Value;
    let d=donder_frontend::check_script(
        "effect Lookup { param n: int in 1..200; sample { let a = table for i in 0..n { sin(time + i) }; rgb(a[pixel.index],0.0,0.0) } }"
    ).unwrap().script.into_definitions().remove(0);
    assert!(matches!(
        crate::compile_definition(&d),
        Err(crate::TargetError::Target {
            limit: crate::LowerError::Table(_),
            ..
        })
    ));
    let compile = |n| {
        crate::compile_application(
            &d.invoke(vec![Value::Int(n)], Box::default()).unwrap(),
            Default::default(),
            &[],
        )
    };
    assert!(compile(16).is_ok());
    let error = compile(200).unwrap_err();
    assert!(error.to_string().contains("Lookup"));
    assert!(matches!(
        error,
        crate::TargetError::Target {
            limit: crate::LowerError::Table(_),
            ..
        }
    ));
}

#[test]
fn show_lists_applications_and_reuses_no_event_identity() {
    let session = example("starter");
    let project = session.project();
    let id = donder_model::ShowId::Sequence(
        *project
            .reusable::<donder_model::Sequence>()
            .keys()
            .find(|&&id| {
                session
                    .source()
                    .declared_name(id.into())
                    .is_some_and(|name| name.as_str() == "layer_test")
            })
            .unwrap(),
    );
    let mut compiler = crate::Compiler::default();
    let cold = compiler
        .compile(project.show(id, Retain::All).unwrap().program())
        .unwrap();
    assert_eq!(compiler.db.eg.get_size("Show"), 0);
    assert!(compiler.show.chosen.is_empty());
    assert!(compiler.show.functions.is_empty());
    let rows = compiler.db.eg.num_tuples();
    let (warm, text) = compiler
        .compile_with_listing(project.show(id, Retain::All).unwrap().program())
        .unwrap();
    assert_eq!(cold.encode(), warm.encode());
    assert_eq!(compiler.db.eg.num_tuples(), rows);
    let exact = crate::VmTarget {
        image_limit: Some(warm.image_bytes()),
        workspace_limit: Some(warm.workspace_bytes()),
    };
    let bounded = crate::Compiler::new(exact)
        .compile(project.show(id, Retain::All).unwrap().program())
        .unwrap();
    assert_eq!(bounded.encode(), warm.encode());

    compiler.target.image_limit = Some(warm.image_bytes() - 1);
    assert!(matches!(
        compiler.compile(project.show(id, Retain::All).unwrap().program()),
        Err(crate::TargetError::Capacity { .. })
    ));
    for table in ["Show", "Clip", "Execute", "group-id", "Equivalent"] {
        assert_eq!(compiler.db.eg.get_size(table), 0, "{table}");
    }
    assert!(compiler.show.chosen.is_empty());
    assert!(compiler.show.functions.is_empty());
    compiler.target = exact;
    let retry = compiler
        .compile(project.show(id, Retain::All).unwrap().program())
        .unwrap();
    assert_eq!(retry.encode(), warm.encode());

    assert!(text.contains("selected additive score"));
    for term in [
        "definition ",
        "Invoke",
        "Arguments",
        "Placement(",
        "Timing(",
        "Slots(",
        "Execute(",
        "program ",
    ] {
        assert!(text.contains(term), "missing {term}");
    }
    assert_eq!(text.matches("   Clip(").count(), warm.clip_count());
    assert!(!text.contains("Bindings("));
}

#[test]
fn standalone_and_cached_applications_preserve_argument_identity() {
    use donder_language::values::Value;
    use donder_test_support::playback;
    let def=donder_frontend::check_script(
        "effect Gain { param gain: float in 0.0..1.0; sample { rgb(pixel.fraction * gain, gain, progress) } }"
    ).unwrap().script.into_definitions().remove(0);
    let mut compiler = crate::Compiler::default();
    let mut template = None;
    for gain in [0.25, 0.75, 0.25] {
        let call = def
            .invoke(vec![Value::Float(gain)], Box::default())
            .unwrap();
        let (_, input) = compiler.db.input(
            crate::show::Binding {
                invocation: &call,
                constants: Default::default(),
                live: vec![],
            },
            &[],
        );
        let app = compiler.db.bound(input);
        let (key, args) = compiler.db.closed(app);
        assert_eq!(*template.get_or_insert(key), key);
        let choices = compiler.db.implementations(key, None);
        let cached = crate::vm::cost::standalone::minimum(&mut compiler.db.eg, &choices)
            .unwrap()
            .program(&compiler.db.eg)
            .clone();
        compiler.finish();
        let standalone = crate::compile_application(&call, Default::default(), &[]).unwrap();
        let mut expected = None;
        for program in [
            crate::compile_definition(&def)
                .unwrap()
                .bind(call.params().values().to_vec())
                .unwrap(),
            cached.as_ref().clone().bind(args.to_vec()).unwrap(),
            standalone.program.bind(standalone.values).unwrap(),
        ] {
            let mut player = playback::show(41, &program, 1, &[]).into_playback();
            let colors = player.evaluate(playback::time(0)).colors().to_vec();
            assert_eq!(colors[5].green, gain);
            assert_eq!(expected.get_or_insert_with(|| colors.clone()), &colors);
        }
    }
}

#[test]
fn flat_tables_observe_missing_positions_only_when_interpolating() {
    use donder_language::{
        Shared,
        values::{Color, Curve, CurvePoint, Gradient, GradientSpace, GradientStop, Value},
    };
    use donder_test_support::playback;
    let d = donder_frontend::check_script(
        "effect Flat {
           param ramp: curve in 0..1;
           param palette: gradient;
           sample {
             let t = if pixel.index == 0 { missing } else { 0.5 };
             rgb(value_or(ramp[t], 1.0), value_or(red(palette[t]), 1.0), 0.0)
           }
        }",
    )
    .unwrap()
    .script
    .into_definitions()
    .remove(0);
    for n in [1, 2, 3] {
        let curve = Value::Curve(Shared::new(Curve {
            points: (0..n)
                .map(|i| CurvePoint {
                    position: i as f32 * 0.5,
                    value: 0.25,
                })
                .collect(),
        }));
        let gradient = Value::Gradient(Shared::new(Gradient {
            space: GradientSpace::LinearRgb,
            stops: (0..n)
                .map(|i| GradientStop {
                    position: i as f32 * 0.5,
                    color: Color {
                        red: 0.5,
                        green: 0.0,
                        blue: 0.0,
                    },
                })
                .collect(),
        }));
        let call = d.invoke(vec![curve, gradient], Box::default()).unwrap();
        let selected = crate::compile_application(&call, Default::default(), &[]).unwrap();
        let program = selected.program.bind(selected.values).unwrap();
        let mut player = playback::show(2, &program, 1, &[]).into_playback();
        let frame = player.evaluate(playback::time(0));
        let pair = |c: &Color| (c.red, c.green);
        assert_eq!(
            pair(&frame.colors()[0]),
            if n == 1 { (0.25, 0.5) } else { (1.0, 1.0) }
        );
        assert_eq!(pair(&frame.colors()[1]), (0.25, 0.5));
    }
}

#[test]
fn automation_must_preserve_the_extent_proof() {
    use donder_language::{AutomationBinding, AutomationMapping, AutomationSource, values::Value};
    let d=donder_frontend::check_script(
        "effect LiveTable { param n: int in 1..128; sample { let a = table for i in 0..n { sin(time + i) }; rgb(a[pixel.index],0.0,0.0) } }"
    ).unwrap().script.into_definitions().remove(0);
    let driven = |max| {
        d.invoke(
            vec![Value::Int(16)],
            Box::new([AutomationBinding {
                source: AutomationSource::Live(0),
                mapping: AutomationMapping::Int { min: 1, max },
                param_index: 0,
            }]),
        )
    };
    assert!(driven(129).is_err());
    let live = driven(128).unwrap();
    assert!(matches!(
        crate::compile_application(&live, Default::default(), &[]),
        Err(crate::TargetError::Arguments)
    ));
    crate::compile_application(
        &live,
        Default::default(),
        &[crate::LiveWords {
            value: 0,
            snapshot: None,
        }],
    )
    .unwrap();
}

#[test]
fn jam_routes_live_events_through_the_selected_show() {
    use donder_language::{ConsoleEvent, InputEvent, InputHappening, values::Color};
    let session = example("starter");
    let project = session.project();
    let id = *project
        .reusable::<donder_model::Console>()
        .keys()
        .next()
        .unwrap();
    let mut compiler = crate::Compiler::default();
    let armed = compiler
        .compile(
            project
                .show(donder_model::ShowId::Console(id), Retain::All)
                .unwrap()
                .program(),
        )
        .unwrap();
    let (show, listing) = compiler
        .compile_with_listing(
            project
                .show(donder_model::ShowId::Console(id), Retain::All)
                .unwrap()
                .program(),
        )
        .unwrap();
    assert_eq!(show.encode(), armed.encode());
    assert!(listing.contains("ConsoleProgram") && listing.contains("LiveStore"));
    assert!(listing.contains("selected additive score"));
    let mut player = show.into_playback();
    assert!(
        player
            .evaluate(SampleTime::from_ticks(0))
            .colors()
            .iter()
            .all(|&c| c == Color::BLACK)
    );
    // The first press in Jam starts a 400 ms flash.
    player.apply(ConsoleEvent {
        time: SampleTime::from_ticks(100_000),
        input: InputEvent {
            control: 0,
            note: None,
            happening: InputHappening::Press,
            value: 1.0,
        },
    });
    assert!(
        player
            .evaluate(SampleTime::from_ticks(110_000))
            .colors()
            .iter()
            .any(|&c| c != Color::BLACK)
    );
    assert!(
        player
            .evaluate(SampleTime::from_ticks(510_000))
            .colors()
            .iter()
            .all(|&c| c == Color::BLACK)
    );
}
