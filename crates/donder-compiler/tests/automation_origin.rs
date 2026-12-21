//! The same two automation sources are sampled against three origins.
//! Times are multiples of 1/8 second so every area in this test is exact.
use donder_compiler::{Compiler, Target};
use donder_ir::{
    Action, Builder, Clock, Control, Domain, Driver, Edge, Encoding, Event, ExprId, Literal,
    Observation, Op, Pixel, Program, Resource, Route, Scope, Show, Transition, Window,
};
use donder_runtime::Player;
use donder_values::{Color, Number, Primitive, Scalar, Tick};

const KNOB: Control = Control(1);
const START: Control = Control(2);
const LEVEL: Control = Control(3);

fn tick(eighths: u32) -> Tick {
    Tick(eighths * 125_000)
}

fn signal(b: &mut Builder, rgb: ExprId) -> ExprId {
    let domain = Domain::signal();
    let i = b.binder(domain.index_type()).unwrap();
    b.add(Op::Tabulate(domain, i), [rgb]).unwrap()
}

fn program(selected: bool) -> Program {
    let mut b = Builder::new(
        (0..4)
            .map(|local| Pixel {
                fixture: 0,
                local,
                strand: 0,
                along: local,
                position: [Number::ZERO; 3],
            })
            .collect(),
    )
    .unwrap();
    if selected {
        b.select_outputs();
    }
    let zero = Number::ZERO;
    let one = Number::new(1.);
    let window = |start, low, high| Window {
        start: tick(start),
        duration: tick(8),
        low,
        high,
        points: vec![(zero, zero), (one, one)],
    };
    let mut resource = |driver| {
        let id = b.asset(Resource::Automation(driver)).unwrap();
        b.add(Op::Literal(Literal::Resource(id)), []).unwrap()
    };
    let axis = resource(Driver::Axis(LEVEL));
    let timeline = resource(Driver::Timeline(vec![
        window(0, zero, one),
        window(12, one, zero),
    ]));
    let live_area = b.add(Op::Observe(Observation::Integral), [axis]).unwrap();
    let curve_area = b
        .add(Op::Observe(Observation::Integral), [timeline])
        .unwrap();
    let value = b.add(Op::Observe(Observation::Automation), [axis]).unwrap();
    let rgb = b
        .add(Op::Prim(Primitive::Rgb), [live_area, curve_area, value])
        .unwrap();
    let field = signal(&mut b, rgb);
    let timed = b.clip_id();
    let voice = b.clip_id();
    let mut clip = |index, id, clock| {
        let target = b.target(vec![vec![index]]).unwrap();
        b.add(Op::Clip(id, target, Scope::WholeTarget, clock), [field])
            .unwrap()
    };
    let first = clip(
        1,
        timed,
        Clock::Timed {
            start: tick(4),
            duration: tick(16),
        },
    );
    let second = clip(3, voice, Clock::Played);
    let on = b
        .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
        .unwrap();
    let layer = b.add(Op::Layer, [on, first, second]).unwrap();

    // Pixel 0 uses show time. Pixel 1 has a fixed clip origin. Pixel 3
    // has a repeating voice origin. Pixel 2 is unpatched and black.
    let i = b.add(Op::Observe(Observation::Index), []).unwrap();
    let n = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])
        .unwrap();
    let here = b.add(Op::Prim(Primitive::Equal), [i, n]).unwrap();
    let black = b
        .add(
            Op::Literal(Literal::Scalar(Scalar::Color(Color::BLACK))),
            [],
        )
        .unwrap();
    let sample = b.add(Op::If, [here, rgb, black]).unwrap();
    let monitor = signal(&mut b, sample);
    let output = b.add(Op::Mix, [monitor, layer]).unwrap();
    let show = Show {
        duration: tick(32),
        rate: 50.try_into().unwrap(),
        outputs: vec![9],
        routes: vec![Route {
            output: 0,
            offset: 0,
            pixels: vec![3, 1, 0],
            encoding: Encoding::Rgb([0, 1, 2]),
            gamma: one,
            brightness: one,
            dither: false,
        }],
        always: vec![],
        transitions: vec![
            Transition {
                edge: Edge::Move,
                control: KNOB,
                actions: vec![Action::Set(LEVEL, one, zero)],
            },
            Transition {
                edge: Edge::Press,
                control: START,
                actions: vec![Action::Start(voice, tick(8))],
            },
        ],
    };
    let root = b.add(Op::Show(show), [output]).unwrap();
    b.finish(root).unwrap()
}

#[test]
fn integral_snapshots_follow_clip_start_and_each_voice_iteration() {
    let history = [
        (1, KNOB, 0.5),
        (2, START, 1.),
        (6, KNOB, 0.25),
        (12, KNOB, 1.),
        (14, KNOB, 0.5),
    ]
    .map(|(time, control, value)| Event {
        tick: tick(time),
        control,
        note: None,
        edge: if control == KNOB {
            Edge::Move
        } else {
            Edge::Press
        },
        value: Number::new(value),
    });
    // The reversed knob starts at 1. Its level is held between writes.
    // The timeline rises from 0 to 1 in one second, holds for half a
    // second, then falls to zero in one second. The two area columns
    // below count rectangles and triangles from show time zero.
    let queries: &[(u32, f32, f32, f32)] = &[
        (0, 0., 0., 1.),
        (1, 0.125, 0.0078125, 0.5),
        (2, 0.1875, 0.03125, 0.5),
        (4, 0.3125, 0.125, 0.5),
        (6, 0.4375, 0.28125, 0.75),
        (7, 0.53125, 0.3828125, 0.75),
        (10, 0.8125, 0.75, 0.75),
        (12, 1., 1., 0.),
        (14, 1., 1.21875, 0.5),
        (16, 1.125, 1.375, 0.5),
        (18, 1.25, 1.46875, 0.5),
        (20, 1.375, 1.5, 0.5),
        (22, 1.5, 1.5, 0.5),
    ];
    for selected in [false, true] {
        let p = program(selected);
        let mut player =
            Player::new(Compiler::default().compile(&p, &Target::DESKTOP).unwrap()).unwrap();
        // Rewind with a replayed event prefix.
        for pass in [queries, &queries[5..10]] {
            player.reset();
            let mut next = 0;
            for &(time, red, green, level) in pass {
                let t = tick(time);
                while let Some(e) = history.get(next).filter(|e| e.tick <= t) {
                    player
                        .apply(donder_runtime::Event {
                            tick: e.tick,
                            control: e.control.0,
                            note: None,
                            value: e.value,
                            edge: if e.edge == Edge::Press {
                                donder_runtime::Edge::Press
                            } else {
                                donder_runtime::Edge::Move
                            },
                        })
                        .unwrap();
                    next += 1;
                }
                let at = |r: f32, g: f32| Color([red - r, green - g, level].map(Number::new));
                let show = at(0., 0.);
                let timed = if (4..20).contains(&time) {
                    at(0.3125, 0.125)
                } else {
                    Color::BLACK
                };
                let voice = match time {
                    0..2 => Color::BLACK,
                    2..10 => at(0.1875, 0.03125),
                    10..18 => at(0.8125, 0.75),
                    _ => at(1.25, 1.46875),
                };
                let expected = [show, timed, Color::BLACK, voice];
                let frame = player.render(t);
                for (index, color) in expected.into_iter().enumerate() {
                    assert_eq!(
                        donder_reference::observe(&p, &history[..next], t, index).unwrap(),
                        color,
                        "reference pixel {index} at {t:?}"
                    );
                }
                let logical = if selected {
                    vec![show, timed, voice]
                } else {
                    expected.to_vec()
                };
                assert_eq!(
                    frame.output.iter().collect::<Vec<_>>(),
                    logical,
                    "selected={selected} at {t:?}"
                );
                let bytes = [voice, timed, show]
                    .into_iter()
                    .flat_map(|color| color.0.map(|n| (255. * n.get().unwrap()).round() as u8));
                assert!(frame.ports().next().unwrap().eq(bytes));
            }
        }
    }
}
