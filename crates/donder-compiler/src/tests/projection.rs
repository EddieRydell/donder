//! Projection laws on an interleaved pair of fixtures. The second route
//! addresses disjoint pieces of one fixture in reverse order.
use crate::{Compiler, Rule, Target};
use donder_ir::{Builder, Clock, Encoding, Literal, Op, Pixel, Program, Route, Scope, Show};
use donder_runtime::Player;
use donder_values::{Number, Scalar, Tick};

fn build(sample: &str, selected: Option<&[usize]>, enabled: bool) -> Program {
    let library = donder_frontend::check(&format!(
        r#"
        effect Ramp {{
            sample {{ rgb(pixel.fraction, pixel.index / 15.0, target.count / 17.0) }}
        }}
        operator Filter {{
            input source;
            sample {{ {sample} }}
        }}
    "#
    ))
    .unwrap();
    let mut b = Builder::new(
        (0..16)
            .map(|p| Pixel {
                fixture: p % 2,
                local: p / 2,
                along: p / 2,
                strand: 0,
                position: [Number::new(p as f32); 3],
            })
            .collect(),
    )
    .unwrap();
    if selected.is_some() {
        b.select_outputs()
    }
    let functions = b.import(&library.ir).unwrap();
    let args = b.add(Op::Tuple, []).unwrap();
    let ramp = b.add(Op::Apply, [functions[0], args]).unwrap();
    let target = b
        .target(vec![
            (0..16).step_by(2).collect(),
            (1..16).step_by(2).collect(),
        ])
        .unwrap();
    let duration = Tick(1_000_000);
    let clip = b.clip_id();
    let c = b
        .add(
            Op::Clip(
                clip,
                target,
                Scope::WholeTarget,
                Clock::Timed {
                    start: Tick(0),
                    duration,
                },
            ),
            [ramp],
        )
        .unwrap();
    let flag = b
        .add(Op::Literal(Literal::Scalar(Scalar::Bool(enabled))), [])
        .unwrap();
    let layer = b.add(Op::Layer, [flag, c]).unwrap();
    let args = b.add(Op::Tuple, [layer]).unwrap();
    let signal = b.add(Op::Apply, [functions[1], args]).unwrap();
    let mut show = Show {
        duration,
        rate: 50.try_into().unwrap(),
        outputs: vec![],
        routes: vec![],
        always: vec![],
        transitions: vec![],
    };
    for (output, &port) in selected.unwrap_or(&[0, 1, 2]).iter().enumerate() {
        show.outputs.push(17);
        let pixels = match port {
            0 => vec![6, 8, 10, 12],
            1 => vec![14, 4, 2, 0],
            2 => continue,
            _ => unreachable!(),
        };
        show.routes.push(Route {
            encoding: Encoding::Rgb([1, 0, 2]),
            gamma: Number::new(1.),
            brightness: Number::new(1.),
            dither: true,
            offset: 2,
            pixels,
            output,
        });
    }
    let root = b.add(Op::Show(show), [signal, c]).unwrap();
    b.finish(root).unwrap()
}

#[track_caller]
fn verify(sample: &str, selected: &[usize], expected: usize, enabled: bool) {
    let whole = build(sample, None, enabled);
    let projected = build(sample, Some(selected), enabled);
    let mut compiler = Compiler::default();
    let mut full = Player::new(compiler.compile(&whole, &Target::DESKTOP).unwrap()).unwrap();
    let isolated = full
        .sample(0, Tick(0))
        .expect("full preview retains the clip");
    assert_eq!(isolated.iter().len(), 16);
    assert_eq!(isolated.get(14).unwrap().0[0], Number::new(7. / 15.));
    for image in [
        compiler
            .run(&projected, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap(),
        compiler.compile(&projected, &Target::DESKTOP).unwrap(),
    ] {
        let mut player = Player::new(image).unwrap();
        assert!(player.sample(0, Tick(0)).is_none());
        for t in (0..8).map(|i| Tick(i * 20_000)) {
            let reference = donder_reference::outputs(&whole, &[], t).unwrap();
            let all = full.render(t);
            assert!(all.output.get(15).is_some());
            assert_eq!(
                all.ports().map(Vec::from_iter).collect::<Vec<_>>(),
                reference
            );
            let frame = player.render(t);
            assert_eq!(frame.output.get(expected), None);
            if expected > 0 {
                assert!(frame.output.get(expected - 1).is_some())
            }
            let ports = frame.ports().map(Vec::from_iter).collect::<Vec<_>>();
            assert_eq!(
                ports,
                selected
                    .iter()
                    .map(|&i| reference[i].clone())
                    .collect::<Vec<_>>()
            );
        }
    }
}

#[test]
fn projection_witness_counts_the_original_program_even_for_empty_demand() {
    let mut compiler = Compiler::default();
    let mut original = None;
    for selected in [None, Some(&[1][..]), Some(&[][..])] {
        let p = build("source + #ffffff", selected, false);
        compiler
            .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap();
        let evidence = compiler.evidence();
        assert_eq!(
            evidence.original,
            *original.get_or_insert(evidence.original)
        );
        assert_eq!(evidence.optional, 0);
        let projected = evidence
            .equalities
            .iter()
            .find(|(_, name)| *name == "selected-output-projection");
        assert_eq!(projected.is_some(), selected.is_some());
        if let Some((class, _)) = projected {
            assert!(
                evidence
                    .steps
                    .iter()
                    .any(|w| w.source == p.root() && w.class == *class)
            );
        }
    }
}

#[test]
fn dense_reversed_slices_keep_geometry_and_dither_phase() {
    verify("source", &[1], 4, true);
    verify("source", &[1, 0], 8, true);
}

#[test]
fn blur_and_scans_retain_unpatched_neighbors() {
    verify(
        "(source[pixel.index - 1] + source[pixel.index + 1]) * 0.5",
        &[1],
        8,
        true,
    );
    verify(
        "scan forward source decay 0.5 as light { light }",
        &[1],
        8,
        true,
    );
}

#[test]
fn disabled_input_still_drives_the_operator() {
    verify("source + #ffffff", &[1], 4, false);
}

#[test]
fn no_demand_keeps_an_unused_stream_but_no_pixels() {
    verify("source", &[2], 0, true);
    verify("source", &[], 0, true);
}

#[test]
fn removed_console_clip_keeps_commands_and_voices() {
    use donder_ir::{Action, Control, Domain, Edge, Length, Transition};
    use donder_values::Color;
    let mut b = Builder::new(
        (0..2)
            .map(|i| Pixel {
                fixture: i,
                local: 0,
                along: 0,
                strand: 0,
                position: [Number::ZERO; 3],
            })
            .collect(),
    )
    .unwrap();
    b.select_outputs();
    let target = b.target(vec![vec![1]]).unwrap();
    let color = b
        .add(
            Op::Literal(Literal::Scalar(Scalar::Color(Color([Number::new(1.); 3])))),
            [],
        )
        .unwrap();
    let i = b.binder(Domain::signal().index_type()).unwrap();
    let signal = b.add(Op::Tabulate(Domain::signal(), i), [color]).unwrap();
    let clip = b.clip_id();
    let c = b
        .add(
            Op::Clip(clip, target, Scope::WholeTarget, Clock::Played),
            [signal],
        )
        .unwrap();
    let on = b
        .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
        .unwrap();
    let root = b.add(Op::Layer, [on, c]).unwrap();
    let duration = Tick(1_000_000);
    let show = Show {
        duration,
        rate: 50.try_into().unwrap(),
        outputs: vec![3],
        routes: vec![Route {
            encoding: Encoding::Rgb([0, 1, 2]),
            gamma: Number::new(1.),
            brightness: Number::new(1.),
            dither: false,
            offset: 0,
            pixels: vec![0],
            output: 0,
        }],
        always: vec![],
        transitions: vec![Transition {
            edge: Edge::Press,
            control: Control(7),
            actions: vec![Action::Play(clip, 2, Length::Fixed(duration))],
        }],
    };
    let expr = b.add(Op::Show(show), [root, c]).unwrap();
    let image = Compiler::default()
        .compile(&b.finish(expr).unwrap(), &Target::DESKTOP)
        .unwrap();
    assert!(image.entry(1).is_none());
    assert!(image.instructions().any(|i| matches!(
        i,
        donder_machine::Instruction::Setup(donder_machine::Setup::Pool { copies: 2, .. })
    )));
    let mut player = Player::new(image).unwrap();
    for tick in [Tick(0), Tick(5_000), Tick(10_000)] {
        player
            .apply(donder_runtime::Event {
                tick,
                control: 7,
                note: None,
                edge: donder_runtime::Edge::Press,
                value: Number::new(1.),
            })
            .unwrap();
        let frame = player.render(tick);
        assert_eq!(frame.output.iter().collect::<Vec<_>>(), [Color::BLACK]);
        assert_eq!(frame.ports().next().unwrap().collect::<Vec<_>>(), [0; 3]);
    }
}

#[test]
fn starter_first_fixture_is_a_projection_of_all_thirty() {
    use donder_model::{
        Selection,
        data::{Declaration, Target as Object},
    };
    use std::{path::Path, sync::Arc};
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    let mut session = donder_project_io::load(path).unwrap();
    let id = session.find(Object::Sequence, "layer_test").unwrap();
    let controller = session
        .find(Object::Controller, "output_controller")
        .unwrap();
    let mut compiler = Compiler::default();
    let all = session.program_unprepared(id, &Selection::All).unwrap();
    let mut full = Player::new(compiler.compile(&all.program, &Target::DESKTOP).unwrap()).unwrap();
    // The starter's one E1.31 stream spans all 30 universes. Keep only
    // its first route in this in-memory candidate without changing the layout.
    let root = session.project.root;
    let Declaration::Project(settings) =
        Arc::make_mut(session.project.objects.get_mut(&root).unwrap())
    else {
        unreachable!()
    };
    settings.routes.truncate(1);
    let part = session
        .program_unprepared(id, &Selection::Controllers(vec![controller]))
        .unwrap();
    assert_eq!(part.program.definitions().pixels().len(), 3390);
    let mut selected =
        Player::new(compiler.compile(&part.program, &Target::DESKTOP).unwrap()).unwrap();
    for tick in [Tick(0), Tick(59_000_000), Tick(117_800_000)] {
        let complete = full.render(tick);
        let projected = selected.render(tick);
        assert_eq!(complete.output.iter().len(), 3390);
        assert_eq!(projected.output.iter().len(), 113);
        assert!(complete.output.iter().take(113).eq(projected.output.iter()));
        let mut bytes = projected.ports().next().unwrap();
        assert!(
            bytes
                .by_ref()
                .take(339)
                .eq(complete.ports().next().unwrap().take(339))
        );
        assert!(bytes.all(|v| v == 0));
    }
}
