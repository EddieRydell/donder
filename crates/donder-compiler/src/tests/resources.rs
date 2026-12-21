use super::builder;
use crate::{Compiler, Rule, Target, support::finish};
use donder_ir::{
    Action, Analysis, Audio, Builder, Clock, Control, Domain, Driver, Edge, Event, ExprId, Font,
    Glyph, Image, Length, Literal, Mark, Observation as O, Op, Resource, Scope, Show, Space,
    Transition, Window,
};
use donder_runtime::Player;
use donder_values::{Color, Number, Primitive, Scalar, Tick};
pub(super) fn n(x: f32) -> Number {
    Number::new(x)
}
pub(super) fn number(b: &mut Builder, x: f32) -> ExprId {
    b.add(Op::Literal(Literal::Scalar(Scalar::Float(n(x)))), [])
        .unwrap()
}
fn integer(b: &mut Builder, x: i32) -> ExprId {
    b.add(Op::Literal(Literal::Scalar(Scalar::Int(x))), [])
        .unwrap()
}
pub(super) fn resource(b: &mut Builder, r: Resource) -> ExprId {
    let id = b.asset(r).unwrap();
    b.add(Op::Literal(Literal::Resource(id)), []).unwrap()
}
#[track_caller]
pub(super) fn check(p: &donder_ir::Program, time: Tick, events: &[Event], expected: Color) {
    let reference = donder_reference::observe(p, events, time, 0).unwrap();
    assert_eq!(reference, expected);
    let mut compiler = Compiler::default();
    for image in [
        compiler
            .run(p, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap(),
        compiler.compile(p, &Target::DESKTOP).unwrap(),
    ] {
        assert_eq!(image.layout().image_bytes() as usize, image.bytes().len());
        let opened = donder_machine::Executable::open(image.bytes()).unwrap();
        let mut player = Player::new(opened).unwrap();
        for e in events {
            player
                .apply(donder_runtime::Event {
                    tick: e.tick,
                    control: e.control.0,
                    note: e.note,
                    edge: match e.edge {
                        Edge::Press => donder_machine::Edge::Press,
                        Edge::Release => donder_machine::Edge::Release,
                        Edge::Move => donder_machine::Edge::Move,
                    },
                    value: e.value,
                })
                .unwrap()
        }
        assert_eq!(player.render(time).output.get(0), Some(reference));
    }
}
#[test]
fn distinct_curves_with_flat_crossings_and_signed_area() {
    let mut b = builder();
    let f = resource(
        &mut b,
        Resource::Curve(vec![
            (n(0.), n(0.)),
            (n(0.25), n(1.)),
            (n(0.5), n(1.)),
            (n(1.), n(0.)),
        ]),
    );
    let g = resource(&mut b, Resource::Curve(vec![(n(0.), n(2.))]));
    let t = number(&mut b, 1.);
    let choose = b.add(Op::Observe(O::Frame), []).unwrap();
    let zero = integer(&mut b, 0);
    let first = b.add(Op::Prim(Primitive::Equal), [choose, zero]).unwrap();
    let selected = b.add(Op::If, [first, f, g]).unwrap();
    let y = number(&mut b, 0.5);
    let a = b.add(Op::Observe(O::CurveIntegral), [selected, t]).unwrap();
    let x = b.add(Op::Observe(O::CurveFirstCrossing), [f, y]).unwrap();
    let z = b.add(Op::Observe(O::CurveLastCrossing), [f, t, t]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [a, x, z]).unwrap();
    let p = finish(b, rgb);
    check(&p, Tick(0), &[], Color([0.625, 0.125, 0.25].map(n)));
    check(&p, Tick(50000), &[], Color([2., 0.125, 0.25].map(n)));
}
#[test]
fn marks_labels_formatting_and_coverage() {
    let mut b = builder();
    let marks = resource(
        &mut b,
        Resource::Marks(vec![
            Mark {
                time: Tick(0),
                duration: Tick(0),
                text: String::new(),
            },
            Mark {
                time: Tick(0),
                duration: Tick(250000),
                text: "x".into(),
            },
        ]),
    );
    let zero = number(&mut b, 0.);
    let j = b.add(Op::Observe(O::MarkLastIndex), [marks, zero]).unwrap();
    let t = b.add(Op::Observe(O::MarkText), [marks, j]).unwrap();
    let d = b.add(Op::Observe(O::MarkDuration), [marks, j]).unwrap();
    let two = integer(&mut b, 2);
    let num = number(&mut b, -7.5);
    let decimal = b.add(Op::Observe(O::NumberText), [num, two]).unwrap();
    let joined = b.add(Op::Observe(O::Concat), [t, decimal]).unwrap();
    let code = b.add(Op::Observe(O::TextAt), [joined, two]).unwrap();
    let code = b.add(Op::Prim(Primitive::Float), [code]).unwrap();
    let font = resource(
        &mut b,
        Resource::Font(Font {
            height: 1,
            glyphs: std::collections::BTreeMap::from([(
                'x',
                Glyph {
                    width: 1,
                    advance: n(1.),
                    left: 0,
                    coverage: vec![255],
                },
            )]),
        }),
    );
    let half = number(&mut b, 0.5);
    let ink = b
        .add(Op::Observe(O::GlyphCoverage), [font, joined, half, half])
        .unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [d, code, ink]).unwrap();
    check(&finish(b, rgb), Tick(0), &[], Color([0.25, 48., 1.].map(n)));
}
#[test]
fn image_frame_and_interpolated_wave_share_one_query() {
    let mut b = builder();
    b.asset(Resource::Audio(Audio {
        analysis: Analysis::Wave,
        rate: 2000.try_into().unwrap(),
        samples: vec![n(0.), n(1.)],
    }))
    .unwrap();
    let img = resource(
        &mut b,
        Resource::Image(Image {
            width: 1,
            height: 1,
            rate: n(25.),
            frames: vec![vec![[0; 3]], vec![[255, 0, 0]]],
        }),
    );
    let k = integer(&mut b, -1);
    let x = number(&mut b, 0.);
    let y = number(&mut b, 0.5);
    let t = number(&mut b, 0.00025);
    let frame = b.add(Op::Observe(O::ImageColor), [img, k, x, y]).unwrap();
    let wave = b.add(Op::Observe(O::AudioWave), [t]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Mul), [frame, wave]).unwrap();
    check(&finish(b, rgb), Tick(0), &[], Color([0.25, 0., 0.].map(n)));
}
#[test]
fn prepared_color_spaces_observe_the_same_interpolation() {
    for space in [Space::LinearRgb, Space::Hsv, Space::Oklab] {
        let mut b = builder();
        let g = resource(
            &mut b,
            Resource::Gradient(
                space,
                vec![(n(0.), Color([1., 0., 0.].map(n))), (n(1.), Color::BLACK)],
            ),
        );
        let half = number(&mut b, 0.5);
        let rgb = b.add(Op::Observe(O::GradientAt), [g, half]).unwrap();
        let p = finish(b, rgb);
        let expected = if space == Space::Oklab {
            Color::from_lms(Color([1., 0., 0.].map(n)).to_lms().map(|x| x * 0.5))
        } else {
            Color([0.5, 0., 0.].map(n))
        };
        check(&p, Tick(0), &[], expected)
    }
}

#[test]
fn played_axis_integrals_move_with_reused_voices() {
    let mut b = builder();
    let c = Control(17);
    let press = Control(23);
    let axis = resource(&mut b, Resource::Automation(Driver::Axis(c)));
    let a = b.add(Op::Observe(O::Integral), [axis]).unwrap();
    let value = b.add(Op::Observe(O::Automation), [axis]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [a, value, a]).unwrap();
    let i = b.binder(Domain::signal().index_type()).unwrap();
    let signal = b.add(Op::Tabulate(Domain::signal(), i), [rgb]).unwrap();
    let id = b.clip_id();
    let group = b.target(vec![vec![0]]).unwrap();
    let clip = b
        .add(
            Op::Clip(id, group, Scope::WholeTarget, Clock::Played),
            [signal],
        )
        .unwrap();
    let on = b
        .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
        .unwrap();
    let layer = b.add(Op::Layer, [on, clip]).unwrap();
    let root = b
        .add(
            Op::Show(Show {
                duration: Tick(10_000_000),
                rate: 30.try_into().unwrap(),
                outputs: vec![],
                routes: vec![],
                always: vec![],
                transitions: vec![
                    Transition {
                        edge: Edge::Press,
                        control: press,
                        actions: vec![Action::Play(id, 2, Length::Fixed(Tick(10_000_000)))],
                    },
                    Transition {
                        edge: Edge::Move,
                        control: c,
                        actions: vec![],
                    },
                ],
            }),
            [layer],
        )
        .unwrap();
    let program = b.finish(root).unwrap();
    let event = |s: u32, control, note, value| Event {
        tick: Tick(s * 1_000_000),
        control,
        note,
        edge: if control == c {
            Edge::Move
        } else {
            Edge::Press
        },
        value: n(value),
    };
    let events = [
        event(0, c, None, 1.),
        event(1, press, Some(1), 1.),
        event(2, press, Some(2), 1.),
        event(3, c, None, 0.5),
        event(4, press, Some(3), 1.),
    ];
    check(
        &program,
        Tick(5_000_000),
        &events,
        Color([2., 0.5, 2.].map(n)),
    );
}
#[test]
fn automation_reversed_range_holds_over_gap() {
    let mut b = builder();
    let window = |start, low, high| Window {
        start: Tick(start),
        duration: Tick(1_000_000),
        low: n(low),
        high: n(high),
        points: vec![(n(0.), n(0.)), (n(1.), n(1.))],
    };
    let driver = resource(
        &mut b,
        Resource::Automation(Driver::Timeline(vec![
            window(0, 4., 2.),
            window(2_000_000, 6., 8.),
        ])),
    );
    let a = b.add(Op::Observe(O::Integral), [driver]).unwrap();
    let v = b.add(Op::Observe(O::Automation), [driver]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [a, v, a]).unwrap();
    check(
        &finish(b, rgb),
        Tick(2_500_000),
        &[],
        Color([8.25, 7., 8.25].map(n)),
    );
}

#[test]
fn duplicate_steps_hold_right_values_and_integrate_the_left_limit() {
    let points = [
        (0., 0.25),
        (0., 0.5),
        (0.5, 0.5),
        (0.5, 1.),
        (0.75, 1.),
        (0.75, 0.),
        (1., 0.),
        (1., 0.125),
    ];
    for (op, at, expected) in [
        (O::CurveAt, [0., 0.5, 1.], [0.5, 1., 0.125]),
        (O::CurveIntegral, [0.5, 0.75, 1.], [0.25, 0.5, 0.5]),
        (O::CurveIntegral, [-0.5, 0.625, 2.], [-0.125, 0.375, 0.625]),
        (O::CurveFirstCrossing, [0.5, 0.75, 0.125], [0., 0.5, 0.75]),
        (O::CurveLastCrossing, [0.5, 0.75, 1.], [0.75, 0.75, 0.5]),
    ] {
        let mut b = builder();
        let f = resource(
            &mut b,
            Resource::Curve(points.map(|(x, y)| (n(x), n(y))).to_vec()),
        );
        let args = at.map(|t| {
            let x = number(&mut b, t);
            if op == O::CurveLastCrossing {
                let end = number(&mut b, 1.);
                b.add(Op::Observe(op), [f, x, end]).unwrap()
            } else {
                b.add(Op::Observe(op), [f, x]).unwrap()
            }
        });
        let rgb = b.add(Op::Prim(Primitive::Rgb), args).unwrap();
        check(&finish(b, rgb), Tick(0), &[], Color(expected.map(n)));
    }
}

#[test]
fn duplicate_gradient_stops_keep_authored_order() {
    for mode in [Space::LinearRgb, Space::Hsv, Space::Oklab] {
        let mut b = builder();
        let red = Color([1., 0., 0.].map(n));
        let g = resource(
            &mut b,
            Resource::Gradient(
                mode,
                vec![
                    (n(0.), red),
                    (n(0.5), red),
                    (n(0.5), Color::BLACK),
                    (n(1.), red),
                ],
            ),
        );
        let half = number(&mut b, 0.5);
        let rgb = b.add(Op::Observe(O::GradientAt), [g, half]).unwrap();
        check(&finish(b, rgb), Tick(0), &[], Color::BLACK);
    }
}

#[test]
fn gradient_stop_channels_remain_present_after_color_conversion() {
    let mut maximum = [0f32; 2];
    for r in 0..=16 {
        for g in 0..=16 {
            for b in 0..=16 {
                let original = Color([r, g, b].map(|x| n(x as f32 / 16.)));
                let [h, s, v] = original.components();
                for (max, converted) in maximum
                    .iter_mut()
                    .zip([Color::hsv(h, s, v), Color::from_lms(original.to_lms())])
                {
                    for (a, b) in original.0.into_iter().zip(converted.0) {
                        *max = max.max((a.get().unwrap() - b.get().unwrap()).abs());
                    }
                }
            }
        }
    }
    eprintln!("HSV and OKLab round-trip maximum component errors {maximum:?}");
    assert!(maximum.into_iter().all(|error| error < 1. / 255.));
}
