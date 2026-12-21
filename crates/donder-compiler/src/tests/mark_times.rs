use super::builder;
use crate::{Compiler, Target};
use donder_ir::{
    Action, Clock, Control, Domain, Edge, Event, Literal, Mark, Observation as O, Op, Program,
    Resource, Scope, Show, Transition,
};
use donder_runtime::Player;
use donder_values::{Color, Number, Primitive, Scalar, Tick};

// Encode the second mark's local time, the last index at the current local
// time and how far the first mark precedes the clip or voice iteration.
fn program(marks: Resource, clock: Clock) -> Program {
    let mut b = builder();
    let id = b.asset(marks).unwrap();
    let m = b.add(Op::Literal(Literal::Resource(id)), []).unwrap();
    let [first, second] = [0, 1].map(|i| {
        let index = b
            .add(Op::Literal(Literal::Scalar(Scalar::Int(i))), [])
            .unwrap();
        b.add(Op::Observe(O::MarkAt), [m, index]).unwrap()
    });
    let before = b.add(Op::Prim(Primitive::Neg), [first]).unwrap();
    let time = b.add(Op::Observe(O::Time), []).unwrap();
    let last = b.add(Op::Observe(O::MarkLastIndex), [m, time]).unwrap();
    let index = b.add(Op::Prim(Primitive::Float), [last]).unwrap();
    let rgb = b
        .add(Op::Prim(Primitive::Rgb), [second, index, before])
        .unwrap();
    let i = b.binder(Domain::signal().index_type()).unwrap();
    let signal = b.add(Op::Tabulate(Domain::signal(), i), [rgb]).unwrap();
    let clip = b.clip_id();
    let target = b.target(vec![vec![0]]).unwrap();
    let paint = b
        .add(Op::Clip(clip, target, Scope::WholeTarget, clock), [signal])
        .unwrap();
    let on = b
        .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
        .unwrap();
    let layer = b.add(Op::Layer, [on, paint]).unwrap();
    let transitions = match clock {
        Clock::Played => vec![
            Transition {
                edge: Edge::Press,
                control: Control(1),
                actions: vec![Action::Start(clip, Tick(1_000_000))],
            },
            Transition {
                edge: Edge::Press,
                control: Control(2),
                actions: vec![Action::Mark(id)],
            },
        ],
        Clock::Timed { .. } => vec![],
    };
    let root = b
        .add(
            Op::Show(Show {
                duration: Tick(100_000_000),
                rate: 50.try_into().unwrap(),
                outputs: vec![],
                routes: vec![],
                always: vec![],
                transitions,
            }),
            [layer],
        )
        .unwrap();
    b.finish(root).unwrap()
}

fn check(p: &Program, events: &[Event], samples: &[(Tick, [f32; 3])]) {
    let image = Compiler::default().compile(p, &Target::DESKTOP).unwrap();
    let mut player = Player::new(image).unwrap();
    for e in events {
        player
            .apply(donder_runtime::Event {
                tick: e.tick,
                control: e.control.0,
                note: e.note,
                edge: donder_machine::Edge::Press,
                value: e.value,
            })
            .unwrap();
    }
    for &(time, channels) in samples {
        let expected = Color(channels.map(Number::new));
        assert_eq!(
            donder_reference::observe(p, events, time, 0).unwrap(),
            expected
        );
        assert_eq!(player.render(time).output.get(0), Some(expected));
    }
}

#[test]
fn fixed_marks_use_signed_clip_offsets_and_include_exact_ties() {
    let marks = [61_483_932, 61_988_693, 61_988_693].map(|us| Mark {
        time: Tick(us),
        duration: Tick(0),
        text: String::new(),
    });
    let p = program(
        Resource::Marks(marks.into()),
        Clock::Timed {
            start: Tick(61_608_932),
            duration: Tick(1_000_000),
        },
    );
    check(
        &p,
        &[],
        &[
            (Tick(61_988_692), [0.379761, 0., 0.125]),
            (Tick(61_988_693), [0.379761, 2., 0.125]),
        ],
    );
}

#[test]
fn live_marks_keep_history_across_voice_iterations() {
    let p = program(Resource::LiveMarks, Clock::Played);
    let events =
        [(500_000, 1, 60), (1_250_000, 2, 61), (1_625_000, 2, 62)].map(|(us, id, note)| Event {
            tick: Tick(us),
            control: Control(id),
            note: Some(note),
            edge: Edge::Press,
            value: Number::new(1.),
        });
    check(&p, &events, &[(Tick(1_625_000), [0.125, 1., 0.25])]);
}
