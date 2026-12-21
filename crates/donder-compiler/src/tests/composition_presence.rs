//! Hand-computed component laws on either side of composition. A retained
//! source exposes the distinction between a missing channel and zero light.
use super::builder;
use crate::{Compiler, Rule, Target};
use donder_ir::{
    Action, Builder, Clock, Control, Domain, Edge, Event, ExprId, Length, Literal, Observation, Op,
    Program, Resource, Scope, Show, Space, Transition,
};
use donder_runtime::Player;
use donder_values::{Color, Number, Primitive, Scalar, Tick};

const A: Color = Color([Number::MISSING, Number::new(-0.5), Number::new(1.5)]);
const B: Color = Color([Number::new(0.25), Number::MISSING, Number::new(-1.)]);
const LIT: Color = Color([Number::new(0.25), Number::ZERO, Number::new(1.5)]);
const BLUE: Color = Color([Number::ZERO, Number::ZERO, Number::new(1.5)]);

fn scalar(b: &mut Builder, v: Scalar) -> ExprId {
    b.add(Op::Literal(Literal::Scalar(v)), []).unwrap()
}
fn field(b: &mut Builder, v: ExprId) -> ExprId {
    let d = Domain::signal();
    let i = b.binder(d.index_type()).unwrap();
    b.add(Op::Tabulate(d, i), [v]).unwrap()
}
fn show(mut b: Builder, entries: Vec<ExprId>, transitions: Vec<Transition>) -> Program {
    let show = Show {
        duration: Tick(1000),
        rate: 50.try_into().unwrap(),
        outputs: vec![],
        routes: vec![],
        always: vec![],
        transitions,
    };
    let root = b.add(Op::Show(show), entries).unwrap();
    b.finish(root).unwrap()
}

#[track_caller]
fn check(p: &Program, events: &[Event], expected: &[Color]) {
    let t = Tick(100);
    let mut reference = vec![donder_reference::observe(p, events, t, 0).unwrap()];
    reference.extend(
        (0..expected.len() - 1).map(|i| donder_reference::retained(p, events, t, 0, i).unwrap()),
    );
    assert_eq!(reference, expected, "reference output and retained entries");
    let mut compiler = Compiler::default();
    for image in [
        compiler
            .run(p, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap(),
        compiler.compile(p, &Target::DESKTOP).unwrap(),
    ] {
        let mut player = Player::new(image).unwrap();
        for e in events {
            player
                .apply(donder_runtime::Event {
                    tick: e.tick,
                    control: e.control.0,
                    edge: donder_runtime::Edge::Press,
                    note: e.note,
                    value: e.value,
                })
                .unwrap();
        }
        let mut actual = vec![player.render(t).output.get(0).unwrap()];
        actual
            .extend((0..expected.len() - 1).map(|i| player.sample(i, t).unwrap().get(0).unwrap()));
        assert_eq!(actual, expected, "player output and retained entries");
    }
}

#[test]
fn single_wire_preserves_the_signal_and_multiple_wires_combine_light() {
    let mut b = builder();
    let x = scalar(&mut b, Scalar::Color(A));
    let y = scalar(&mut b, Scalar::Color(B));
    let a = field(&mut b, x);
    let c = field(&mut b, y);
    let one = b.add(Op::Mix, [a]).unwrap();
    let blank = b.add(Op::Mix, []).unwrap();
    let duplicate = b.add(Op::Mix, [a, a]).unwrap();
    let both = b.add(Op::Mix, [a, c]).unwrap();
    let reversed = b.add(Op::Mix, [c, a]).unwrap();
    let p = show(b, vec![one, blank, duplicate, both, reversed], vec![]);
    check(&p, &[], &[A, Color::BLACK, BLUE, LIT, LIT]);
}

#[test]
fn layers_ignore_absent_channels_but_timed_clip_samples_preserve_them() {
    let mut b = builder();
    let target = b.target(vec![vec![0]]).unwrap();
    let [a, c] = [A, B].map(|color| {
        let x = scalar(&mut b, Scalar::Color(color));
        let signal = field(&mut b, x);
        let id = b.clip_id();
        b.add(
            Op::Clip(
                id,
                target,
                Scope::WholeTarget,
                Clock::Timed {
                    start: Tick(1),
                    duration: Tick(500),
                },
            ),
            [signal],
        )
        .unwrap()
    });
    let on = scalar(&mut b, Scalar::Bool(true));
    let both = b.add(Op::Layer, [on, a, c]).unwrap();
    let reversed = b.add(Op::Layer, [on, c, a]).unwrap();
    let one = b.add(Op::Layer, [on, a]).unwrap();
    let empty = b.add(Op::Layer, [on]).unwrap();
    let p = show(b, vec![both, reversed, one, empty, a, c], vec![]);
    check(&p, &[], &[LIT, LIT, BLUE, Color::BLACK, A, B]);
}

#[test]
fn played_copies_combine_present_channels_even_before_layering() {
    let mut b = builder();
    let v = b.add(Op::Observe(Observation::Velocity), []).unwrap();
    let half = scalar(&mut b, Scalar::Float(Number::new(0.5)));
    let soft = b.add(Op::Prim(Primitive::Less), [v, half]).unwrap();
    let a = scalar(&mut b, Scalar::Color(A));
    let c = scalar(&mut b, Scalar::Color(B));
    let chosen = b.add(Op::If, [soft, a, c]).unwrap();
    let signal = field(&mut b, chosen);
    let id = b.clip_id();
    let target = b.target(vec![vec![0]]).unwrap();
    let clip = b
        .add(
            Op::Clip(id, target, Scope::WholeTarget, Clock::Played),
            [signal],
        )
        .unwrap();
    let on = scalar(&mut b, Scalar::Bool(true));
    let layer = b.add(Op::Layer, [on, clip]).unwrap();
    let press = Transition {
        edge: Edge::Press,
        control: Control(0),
        actions: vec![Action::Play(id, 2, Length::Fixed(Tick(500)))],
    };
    let p = show(b, vec![layer, clip], vec![press]);
    let events = [(0.25, 60), (0.75, 61)].map(|(velocity, note)| Event {
        tick: Tick(10),
        control: Control(0),
        edge: Edge::Press,
        note: Some(note),
        value: Number::new(velocity),
    });
    check(&p, &events[..1], &[BLUE, BLUE]);
    check(&p, &events, &[LIT, LIT]);
}

#[test]
fn gradient_at_missing_position_distinguishes_empty_and_populated_resources() {
    let mut b = builder();
    let missing = scalar(&mut b, Scalar::Float(Number::MISSING));
    let mut fields = vec![];
    for stops in [vec![(Number::ZERO, Color::BLACK)], vec![]] {
        let id = b
            .asset(Resource::Gradient(Space::LinearRgb, stops))
            .unwrap();
        let g = b.add(Op::Literal(Literal::Resource(id)), []).unwrap();
        let color = b
            .add(Op::Observe(Observation::GradientAt), [g, missing])
            .unwrap();
        fields.push(field(&mut b, color));
    }
    let p = show(b, fields, vec![]);
    check(&p, &[], &[Color([Number::MISSING; 3]), Color::BLACK]);
}
