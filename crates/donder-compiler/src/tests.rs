use camino::Utf8PathBuf;
use donder_project_io::check_project;

use crate::{Retain, compile_sequence};
use donder_runtime::SequenceFrame;
use donder_runtime_types::{SampleTime, sample_time_from_frame};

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
    let renderer = compile_sequence(session.project(), sequence_id, Retain::All).unwrap();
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
    let renderer = compile_sequence(session.project(), sequence_id, Retain::All).unwrap();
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
    let renderer = compile_sequence(session.project(), sequence_id, Retain::All).unwrap();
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
fn libraries_elaborate_only_core_and_lower_without_optional_rules() {
    for project in ["starter", "stanford_room", "rydell_house"] {
        for directory in ["effects", "operators"] {
            let path = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples")
                .join(project)
                .join(directory);
            for entry in fs_err::read_dir(path).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_none_or(|e| e != "donder") {
                    continue;
                }
                let source = fs_err::read_to_string(&path).unwrap();
                let defs = donder_language::script::check_script(&source)
                    .unwrap_or_else(|e| panic!("{path:?}: {e:?}"));
                for d in defs {
                    let g = d.body().graph;
                    assert!(g.nodes().all(|n| g.op(n).is_core()));
                    crate::compile_baseline(&d)
                        .unwrap_or_else(|e| panic!("{path:?} {:?}: {e:?}", d.name()));
                }
            }
        }
    }
}

#[test]
fn target_limits_do_not_define_the_source_language() {
    let source =
        "effect Large { sample { let a = table for i in 0..200 { i }; rgb(a[0],0.0,0.0) } }";
    let defs = donder_language::script::check_script(source).unwrap();
    let diagnostic = crate::compile_baseline(&defs[0]).unwrap_err();
    assert!(diagnostic.message.contains("table"));
    assert_eq!(
        crate::compile_script(source).unwrap_err(),
        vec![diagnostic.clone()]
    );
    assert_eq!(crate::analyze_script(source).diagnostics, vec![diagnostic]);
}
