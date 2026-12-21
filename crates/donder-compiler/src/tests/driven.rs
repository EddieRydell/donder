//! Check exact results independently of both evaluators, then compare
//! direct and optimized images to the reference on the same event history.
use super::{
    builder,
    resources::{check, n, number, resource},
};
use crate::support::finish;
use donder_ir::{
    Action, Builder, Clock, Control, Domain, DrivenCurve, Edge, Event, ExprId, Length, Literal,
    Observation as O, Op, Program, Resource, Scope, Show, Transition,
};
use donder_values::{Color, Primitive, Scalar, Tick};

fn timeline(b: &mut Builder, points: &[(f32, f32)]) -> ExprId {
    resource(
        b,
        Resource::DrivenCurve(DrivenCurve::Timeline {
            start: Tick(250_000),
            duration: Tick(500_000),
            points: points.iter().map(|&(x, y)| (n(x), n(y))).collect(),
        }),
    )
}

#[test]
fn timeline_samples_and_signed_area_shift_but_static_lookups_do_not() {
    let mut b = builder();
    let curve = timeline(&mut b, &[(0., 0.), (1., 1.)]);
    let fixed = resource(
        &mut b,
        Resource::Curve(vec![(n(0.), n(0.)), (n(1.), n(1.))]),
    );
    let half = number(&mut b, 0.5);
    let back = number(&mut b, -0.5);
    let sample = b.add(Op::Observe(O::CurveAt), [curve, half]).unwrap();
    let area = b.add(Op::Observe(O::CurveIntegral), [curve, back]).unwrap();
    let lookup = b.add(Op::Observe(O::CurveAt), [fixed, half]).unwrap();
    let color = b
        .add(Op::Prim(Primitive::Rgb), [sample, area, lookup])
        .unwrap();
    let p = finish(b, color);
    for (tick, values) in [
        (0, [0., -0., 0.5]),
        (375_000, [0.75, -0.03125, 0.5]),
        (500_000, [1., -0.125, 0.5]),
        (875_000, [1., -0.46875, 0.5]),
    ] {
        check(&p, Tick(tick), &[], Color(values.map(n)));
    }
}

#[test]
fn timeline_crossings_search_from_the_current_offset_in_each_direction() {
    let mut b = builder();
    let curve = timeline(&mut b, &[(0., 0.), (0.5, 1.), (1., 0.)]);
    let ramp = timeline(&mut b, &[(0., 0.), (1., 1.)]);
    let half = number(&mut b, 0.5);
    let before = number(&mut b, -0.25);
    let high = number(&mut b, 0.75);
    let next = b
        .add(Op::Observe(O::CurveFirstCrossing), [curve, half])
        .unwrap();
    let prev = b
        .add(Op::Observe(O::CurveLastCrossing), [curve, half, before])
        .unwrap();
    let future = b
        .add(Op::Observe(O::CurveFirstCrossing), [ramp, high])
        .unwrap();
    let color = b
        .add(Op::Prim(Primitive::Rgb), [next, prev, future])
        .unwrap();
    let p = finish(b, color);
    for (tick, values) in [
        (0, [0.75, f32::NAN, 1.25]),
        (375_000, [0., f32::NAN, 0.5]),
        (500_000, [0.25, -0.25, 0.25]),
        (625_000, [0., -0.5, 0.]),
        (875_000, [f32::NAN, -0.5, f32::NAN]),
    ] {
        check(&p, Tick(tick), &[], Color(values.map(n)));
    }
}

const PRESS: Control = Control(11);
const KNOB: Control = Control(22);
const AXIS: Control = Control(33);

fn live(mut b: Builder, rgb: ExprId, played: bool) -> Program {
    let i = b.binder(Domain::signal().index_type()).unwrap();
    let signal = b.add(Op::Tabulate(Domain::signal(), i), [rgb]).unwrap();
    let mut transitions = vec![Transition {
        control: KNOB,
        edge: Edge::Move,
        actions: vec![Action::Set(AXIS, n(1.5), n(0.5))],
    }];
    let output = if played {
        let id = b.clip_id();
        let group = b.target(vec![vec![0]]).unwrap();
        let clip = b
            .add(
                Op::Clip(id, group, Scope::WholeTarget, Clock::Played),
                [signal],
            )
            .unwrap();
        transitions.push(Transition {
            control: PRESS,
            edge: Edge::Press,
            actions: vec![Action::Play(id, 2, Length::Fixed(Tick(500_000)))],
        });
        let on = b
            .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
            .unwrap();
        b.add(Op::Layer, [on, clip]).unwrap()
    } else {
        signal
    };
    let root = b
        .add(
            Op::Show(Show {
                duration: Tick(1_000_000),
                rate: 60.try_into().unwrap(),
                outputs: vec![],
                routes: vec![],
                always: vec![],
                transitions,
            }),
            [output],
        )
        .unwrap();
    b.finish(root).unwrap()
}

fn turn() -> Event {
    Event {
        tick: Tick(300_000),
        control: KNOB,
        note: None,
        edge: Edge::Move,
        value: n(0.75),
    }
}

#[test]
fn zero_length_integral_and_initial_hit_use_positive_zero() {
    let mut b = builder();
    let axis = resource(&mut b, Resource::DrivenCurve(DrivenCurve::Axis(AXIS)));
    let curve = timeline(&mut b, &[(0., 1.5), (1., 1.)]);
    let y = number(&mut b, 1.5);
    let x = number(&mut b, -0.);
    let first = b
        .add(Op::Observe(O::CurveFirstCrossing), [curve, y])
        .unwrap();
    let last = b
        .add(Op::Observe(O::CurveLastCrossing), [curve, y, x])
        .unwrap();
    let area = b.add(Op::Observe(O::CurveIntegral), [axis, x]).unwrap();
    let rgb = b
        .add(Op::Prim(Primitive::Rgb), [first, last, area])
        .unwrap();
    check(&live(b, rgb, false), Tick(250_000), &[], Color::BLACK);
}

#[test]
fn set_curve_uses_final_units_and_has_only_the_initial_hit() {
    let mut b = builder();
    let axis = resource(&mut b, Resource::DrivenCurve(DrivenCurve::Axis(AXIS)));
    let y = number(&mut b, 0.75);
    let x = number(&mut b, 2.);
    let first = b
        .add(Op::Observe(O::CurveFirstCrossing), [axis, y])
        .unwrap();
    let last = b
        .add(Op::Observe(O::CurveLastCrossing), [axis, y, x])
        .unwrap();
    let area = b.add(Op::Observe(O::CurveIntegral), [axis, x]).unwrap();
    let rgb = b
        .add(Op::Prim(Primitive::Rgb), [first, last, area])
        .unwrap();
    let p = live(b, rgb, false);
    check(&p, Tick(0), &[], Color([f32::NAN, f32::NAN, 3.].map(n)));
    check(&p, Tick(300_000), &[turn()], Color([0., 0., 1.5].map(n)));
}

#[test]
fn active_voices_keep_their_own_velocity_and_pitch_while_set_changes() {
    let mut b = builder();
    let velocity = resource(
        &mut b,
        Resource::DrivenCurve(DrivenCurve::Played {
            pitch_class: false,
            low: n(0.5),
            high: n(1.5),
        }),
    );
    let pitch = resource(
        &mut b,
        Resource::DrivenCurve(DrivenCurve::Played {
            pitch_class: true,
            low: n(0.),
            high: n(1.),
        }),
    );
    let axis = resource(&mut b, Resource::DrivenCurve(DrivenCurve::Axis(AXIS)));
    let x = number(&mut b, 2.);
    let v = b.add(Op::Observe(O::CurveAt), [velocity, x]).unwrap();
    let p = b.add(Op::Observe(O::CurveIntegral), [pitch, x]).unwrap();
    let a = b.add(Op::Observe(O::CurveAt), [axis, x]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [v, p, a]).unwrap();
    let program = live(b, rgb, true);
    let press = |time, note, value| Event {
        tick: Tick(time),
        control: PRESS,
        note: Some(note),
        edge: Edge::Press,
        value: n(value),
    };
    let events = [press(100_000, 63, 0.75), press(200_000, 69, 0.25), turn()];
    for (tick, count, values) in [
        (100_000, 1, [1.25, 0.5, 1.5]),
        (200_000, 2, [1.25, 1.5, 1.5]),
        (300_000, 3, [1.25, 1.5, 0.75]),
        (600_000, 3, [0.75, 1.5, 0.75]),
    ] {
        check(&program, Tick(tick), &events[..count], Color(values.map(n)));
    }
}
