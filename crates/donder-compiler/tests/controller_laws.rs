//! Hand-computed port bytes and console histories. Neither evaluator
//! supplies the expected values for the other.
use donder_compiler::{Compiler, Target};
use donder_ir::{
    Action, Builder, Clock, Control, Domain, Edge, Encoding, Event, ExprId, Length, Literal,
    Observation, Op, Pixel, Program, Route, Scope, Show, Transition,
};
use donder_machine::Executable;
use donder_runtime::Player;
use donder_values::{Color, Number, Primitive, Scalar, Tick};

fn layout(selected: bool) -> Builder {
    let mut b = Builder::new(
        (0..10)
            .map(|i| Pixel {
                fixture: 0,
                local: i,
                along: i,
                strand: 0,
                position: [Number::ZERO; 3],
            })
            .collect(),
    )
    .unwrap();
    if selected {
        b.select_outputs();
    }
    b
}
fn literal(b: &mut Builder, s: Scalar) -> ExprId {
    b.add(Op::Literal(Literal::Scalar(s)), []).unwrap()
}
fn signal(b: &mut Builder, color: ExprId) -> ExprId {
    let d = Domain::signal();
    let i = b.binder(d.index_type()).unwrap();
    b.add(Op::Tabulate(d, i), [color]).unwrap()
}
fn show() -> Show {
    Show {
        duration: Tick(1_000_000),
        rate: 100.try_into().unwrap(),
        outputs: vec![],
        routes: vec![],
        always: vec![],
        transitions: vec![],
    }
}
fn rgb(values: [f32; 3]) -> Color {
    Color(values.map(Number::new))
}

fn patches(selection: Option<&[usize]>) -> Program {
    let mut b = layout(selection.is_some());
    let index = b.add(Op::Observe(Observation::Index), []).unwrap();
    let five = literal(&mut b, Scalar::Int(5));
    let left = b.add(Op::Prim(Primitive::Less), [index, five]).unwrap();
    let a = literal(
        &mut b,
        Scalar::Color(Color([
            Number::new(0.25),
            Number::MISSING,
            Number::new(0.75),
        ])),
    );
    let z = literal(&mut b, Scalar::Color(rgb([0.5, 0.25, 1.])));
    let value = b.add(Op::If, [left, a, z]).unwrap();
    let field = signal(&mut b, value);
    let mut s = show();
    for &port in selection.unwrap_or(&[0, 1, 2, 3]) {
        let output = s.outputs.len();
        s.outputs.push([11, 10, 5, 8][port]);
        let encoding = match port {
            0 => Encoding::Channels(vec![
                rgb([1., 0., 0.5]),
                rgb([0.25, 0.5, 1.]),
                rgb([0.125, 0., 0.25]),
                rgb([0.5; 3]),
            ]),
            1 => Encoding::Rgbw([3, 2, 0, 1]),
            2 => continue,
            _ => Encoding::Rgb([2, 0, 1]),
        };
        s.routes.push(Route {
            output,
            offset: 1,
            pixels: vec![9, 2],
            encoding,
            gamma: Number::new(if port == 3 { 2. } else { 1. }),
            brightness: Number::new(if port == 3 { 0.5 } else { 1. }),
            dither: port == 3,
        });
    }
    let root = b.add(Op::Show(s), [field]).unwrap();
    b.finish(root).unwrap()
}

#[test]
fn reversed_noncontiguous_routes_keep_channel_mixtures_and_original_dither_phase() {
    // Gamma 2 and half brightness give levels 127.5, 31.875 and 7.969
    // for pixel 9 and 71.719, 7.969 and 0 for pixel 2 in BGR order.
    // Their first threshold indices are 5 and 2, even when densely packed.
    let blue9 = [128, 127, 128, 127, 128, 127, 128, 127];
    let red9 = [32, 32, 32, 31, 32, 32, 32, 32];
    let blue2 = [72, 72, 71, 72, 72, 72, 71, 72];
    for selection in [
        None,
        Some(&[3, 1, 0, 2][..]),
        Some(&[3, 2]),
        Some(&[2]),
        Some(&[]),
    ] {
        let p = patches(selection);
        let image = Compiler::default().compile(&p, &Target::DESKTOP).unwrap();
        let mut player = Player::new(image).unwrap();
        for i in [0, 1, 2, 3, 4, 5, 6, 7, 0, 7, 2] {
            let time = Tick(i as u32 * 10_000);
            let ports = [
                vec![0, 128, 128, 255, 128, 64, 0, 255, 96, 0, 0],
                vec![0, 64, 191, 64, 0, 0, 191, 64, 0, 0],
                vec![0; 5],
                vec![0, blue9[i], red9[i], 8, blue2[i], 8, 0, 0],
            ];
            let expected: Vec<_> = selection
                .unwrap_or(&[0, 1, 2, 3])
                .iter()
                .map(|&j| ports[j].clone())
                .collect();
            assert_eq!(donder_reference::outputs(&p, &[], time).unwrap(), expected);
            let frame = player.render(time);
            assert_eq!(
                frame.ports().map(Vec::from_iter).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                frame.output.iter().len(),
                match selection {
                    None => 10,
                    Some([] | [2]) => 0,
                    _ => 2,
                }
            );
        }
    }
}

fn console(selected: bool) -> Program {
    let mut b = layout(selected);
    let channels = [
        Observation::Velocity,
        Observation::PitchClass,
        Observation::Progress,
    ]
    .map(|o| b.add(Op::Observe(o), []).unwrap());
    let value = b.add(Op::Prim(Primitive::Rgb), channels).unwrap();
    let field = signal(&mut b, value);
    let target = b.target(vec![vec![9]]).unwrap();
    let [one_shot, held] = [b.clip_id(), b.clip_id()];
    let [first, second] = [one_shot, held].map(|id| {
        b.add(
            Op::Clip(id, target, Scope::WholeTarget, Clock::Played),
            [field],
        )
        .unwrap()
    });
    let yes = literal(&mut b, Scalar::Bool(true));
    let layer = b.add(Op::Layer, [yes, first, second]).unwrap();
    let mut s = show();
    s.outputs.push(3);
    s.routes.push(Route {
        output: 0,
        offset: 0,
        pixels: vec![9],
        encoding: Encoding::Rgb([0, 1, 2]),
        gamma: Number::new(1.),
        brightness: Number::new(1.),
        dither: false,
    });
    let press = |key, actions| Transition {
        edge: Edge::Press,
        control: Control(key),
        actions,
    };
    s.transitions = vec![
        press(
            1,
            vec![Action::Play(
                one_shot,
                2,
                Length::Scaled {
                    axis: Some(Control(2)),
                    shortest: Tick(20),
                    longest: Tick(40),
                },
            )],
        ),
        press(3, vec![Action::Start(held, Tick(20))]),
        press(4, vec![Action::Toggle(held, Tick(20))]),
        press(
            5,
            vec![Action::Stop(one_shot), Action::Start(held, Tick(20))],
        ),
    ];
    let root = b.add(Op::Show(s), [layer]).unwrap();
    b.finish(root).unwrap()
}

fn input(e: Event) -> donder_runtime::Event {
    donder_runtime::Event {
        tick: e.tick,
        control: e.control.0,
        note: e.note,
        value: e.value,
        edge: match e.edge {
            Edge::Press => donder_runtime::Edge::Press,
            Edge::Release => donder_runtime::Edge::Release,
            Edge::Move => donder_runtime::Edge::Move,
        },
    }
}

#[test]
fn played_notes_keep_pitch_velocity_and_length_through_replay_and_selection() {
    let press = |control, note, value| (control, Some(note), Edge::Press, value);
    let axis = |value| (2, None, Edge::Move, value);
    // When several actions share a tick, observe the intermediate prefixes
    // as well as their final combination. MIDI 71 and 83 are both B.
    let b = 11. / 12.;
    let a = 9. / 12.;
    let events = [
        (0, Some(axis(1.)), [0.; 3]),
        (0, Some(press(1, 71, 0.25)), [0.25, b, 0.]),
        (0, Some(press(1, 71, 1.)), [0.25, b, 0.]),
        (10, Some(axis(0.)), [0.25, b, 0.25]),
        (10, Some(press(1, 60, 0.75)), [0.75, b, 0.25]),
        (10, Some(press(1, 64, 0.5)), [0.75, 4. / 12., 0.]),
        (10, Some(press(1, 69, 0.125)), [0.5, a, 0.]),
        (20, Some(axis(1.)), [0.5, a, 0.5]),
        (25, Some((1, Some(69), Edge::Release, 0.)), [0.5, a, 0.75]),
        (30, None, [0.; 3]),
        (30, Some(press(1, 69, 0.25)), [0.25, a, 0.]),
        (40, Some(press(5, 83, 0.875)), [0.875, b, 0.]),
        (45, Some(press(3, 72, 1.)), [0.875, b, 0.25]),
        (60, None, [0.875, b, 0.]),
        (61, Some(press(4, 72, 0.25)), [0.; 3]),
        (62, Some(press(4, 69, 0.5)), [0.5, a, 0.]),
        (77, None, [0.5, a, 0.75]),
    ];
    for selected in [false, true] {
        let p = console(selected);
        let image = Compiler::default().compile(&p, &Target::DESKTOP).unwrap();
        let mut warm = Player::new(Executable::open(image.bytes()).unwrap()).unwrap();
        let mut history = vec![];
        for (t, action, channels) in events {
            let tick = Tick(t);
            if let Some((id, note, edge, value)) = action {
                let event = Event {
                    tick,
                    control: Control(id),
                    note,
                    edge,
                    value: Number::new(value),
                };
                history.push(event);
                warm.apply(input(event)).unwrap();
            }
            let expected = rgb(channels);
            assert_eq!(
                donder_reference::observe(&p, &history, tick, 9).unwrap(),
                expected,
                "reference at {t}"
            );
            let mut late = Player::new(Executable::open(image.bytes()).unwrap()).unwrap();
            for &event in &history {
                late.apply(input(event)).unwrap();
            }
            for player in [&mut warm, &mut late] {
                let frame = player.render(tick);
                assert_eq!(
                    frame.output.get(if selected { 0 } else { 9 }),
                    Some(expected),
                    "player at {t}"
                );
                let bytes = channels.map(|x| (255. * x).round() as u8);
                assert!(frame.ports().next().unwrap().eq(bytes));
            }
        }
    }
}

// One fixture spans two E1.31 universes and a reversed device port.
// Both patch order and controller order differ from the selected order.
#[test]
fn reordered_controller_selection_preserves_operator_and_clip_clocks() {
    use donder_model::{Output, Selection, data::Target as Object};
    use donder_project_io::{ROOT, load_documents};
    let script = r#"
        effect Ramp { sample { rgb(time, 0.0, pixel.index / 4.0) } }
        operator Clock { input source; sample { source + rgb(0.0, time, 0.0) } }
    "#;
    let project = r#"
        import lib from <strip.donder>;
        Project clock_test {
          format: 10, description: none, layout: rig,
          routes: [
            Route { target: strip, pixels: PixelSpan { start: 0, count: 2 }, reverse: false,
              controller: network, port: "a", start: Next, encoding: Rgb { order: (0,1,2) },
              gamma: 1, brightness: 1, dither: false },
            Route { target: strip, pixels: PixelSpan { start: 2, count: 2 }, reverse: true,
              controller: led, port: "b", start: Next, encoding: Rgb { order: (0,1,2) },
              gamma: 1, brightness: 1, dither: false },
          ],
        }
        Controller network { description: none, protocol: E131 {
          sender_name: "Test", bind_address: "0.0.0.0", priority: 100,
          mode: Unicast { destination: "127.0.0.1" }, start_universe: 1, universes: 2, channels: 3,
          fseq_channel: 1, ports: [Port { name: "a", description: none }],
        } }
        Controller led { description: none, protocol: Donder {
          device: "112233445566", ports: [
            DonderPort { name: "b", description: none, output: 1, slots: 6 },
            DonderPort { name: "unused", description: none, output: 2, slots: 3 },
          ],
        } }
        Layout rig { description: none, root: [strip], items: [
          Fixture { name: strip, description: none, definition: row,
            transform: Transform { position: (0m,0m,0m), rotation: (0,0,0), scale: (1,1,1) } },
        ] }
        FixtureDefinition row { description: none, shapes: [
          Shape { name: wire, diameter: 0.01m, reverse: false,
            transform: Transform { position: (0m,0m,0m), rotation: (0,0,0), scale: (1,1,1) },
            geometry: Line { length: 3, count: 4 } },
        ] }
        Sequence clocks {
          description: none, duration: 2s, frame_rate: 50, audio: none, marks: [],
          layers: [Layer { name: base, description: none, color: #000000, enabled: true }],
          clips: [Clip { name: ramp, description: none, target: strip,
            placement: Timed { start: 0.5s, duration: 0.5s },
            content: Effect { layer: base, scope: WholeTarget, effect: lib.Ramp, params: {} } }],
          graph: Graph {
            nodes: [LayerNode { layer: base, position: (0,0) },
                    OperatorNode { name: clock, operator: lib.Clock, params: {}, position: (1,0) },
                    RootNode { position: (2,0) }],
            edges: [Edge { from: layers.base, to: clock.source }, Edge { from: clock, to: root }],
          },
        }
    "#;
    let mut session = load_documents(
        &[
            (ROOT.into(), project.into()),
            ("strip.donder".into(), script.into()),
        ]
        .into(),
    )
    .unwrap();
    let network = session.find(Object::Controller, "network").unwrap();
    let led = session.find(Object::Controller, "led").unwrap();
    let sequence = session.find(Object::Sequence, "clocks").unwrap();
    let ports = [
        Output {
            controller: network,
            port: 0,
        },
        Output {
            controller: led,
            port: 0,
        },
        Output {
            controller: led,
            port: 1,
        },
    ];
    for (selection, order) in [
        (Selection::All, &[0, 1, 2][..]),
        (Selection::Controllers(vec![led, network, led]), &[1, 2, 0]),
        (
            Selection::Ports(vec![ports[2], ports[1], ports[2]]),
            &[2, 1],
        ),
    ] {
        let built = session.program_unprepared(sequence, &selection).unwrap();
        assert!(
            built
                .outputs
                .iter()
                .copied()
                .eq(order.iter().map(|&i| ports[i]))
        );
        let image = Compiler::default()
            .compile(&built.program, &Target::DESKTOP)
            .unwrap();
        let mut player = Player::new(image).unwrap();
        // Before and at the exclusive end of the clip only the operator
        // contributes. At 750 ms, red has 250 ms of local clip time.
        for (tick, r, g, active) in [
            (250_000, 0, 64, false),
            (750_000, 64, 191, true),
            (1_000_000, 0, 255, false),
        ] {
            let [x, y, z] = if active { [64, 128, 191] } else { [0; 3] };
            let all = [vec![r, g, 0, r, g, x], vec![r, g, z, r, g, y], vec![0; 3]];
            let bytes = order.iter().map(|&i| all[i].clone()).collect::<Vec<_>>();
            assert_eq!(
                donder_reference::outputs(&built.program, &[], Tick(tick)).unwrap(),
                bytes
            );
            let frame = player.render(Tick(tick));
            assert_eq!(frame.ports().map(Vec::from_iter).collect::<Vec<_>>(), bytes);
        }
    }
}
