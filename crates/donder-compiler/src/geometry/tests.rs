use crate::{Compiler, Rule, Target};
use donder_ir::{Builder, Clock, Domain, Literal, Observation, Op, Pixel, Program, Scope, Show};
use donder_machine::Instruction;
use donder_runtime::Player;
use donder_values::{Number, Primitive, Scalar, Tick};

// A pair of disjoint target slices on one fixture. Both see the same
// physical x, but the extrema are local to their respective slices.
fn slices(remapped: bool) -> Program {
    let mut b = Builder::new(
        (0..32)
            .map(|i| Pixel {
                fixture: 0,
                local: i,
                along: i,
                strand: 0,
                position: [Number::new(i as f32 / 32.); 3],
            })
            .collect(),
    )
    .unwrap();
    let x = b.add(Op::Observe(Observation::X), []).unwrap();
    let min = b.add(Op::Observe(Observation::MinY), []).unwrap();
    let max = b.add(Op::Observe(Observation::MaxY), []).unwrap();
    let color = b.add(Op::Prim(Primitive::Rgb), [x, min, max]).unwrap();
    let d = Domain::signal();
    let i = b.binder(d.index_type()).unwrap();
    let mut field = b.add(Op::Tabulate(d.clone(), i), [color]).unwrap();
    if remapped {
        // Cross the target boundary. Pixel 31 belongs to neither target.
        let last = b
            .add(Op::Literal(Literal::Scalar(Scalar::Int(31))), [])
            .unwrap();
        let sample = b.add(Op::At, [field, last]).unwrap();
        let j = b.binder(d.index_type()).unwrap();
        field = b.add(Op::Tabulate(d, j), [sample]).unwrap();
    }
    let on = b
        .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
        .unwrap();
    let duration = Tick(100);
    let mut entries = vec![on];
    for slice in [2..12, 13..28] {
        let target = b.target(vec![slice.collect()]).unwrap();
        let clip = b.clip_id();
        entries.push(
            b.add(
                Op::Clip(
                    clip,
                    target,
                    Scope::WholeTarget,
                    Clock::Timed {
                        start: Tick(0),
                        duration,
                    },
                ),
                [field],
            )
            .unwrap(),
        );
    }
    let layer = b.add(Op::Layer, entries).unwrap();
    let root = b
        .add(
            Op::Show(Show {
                duration,
                rate: 50.try_into().unwrap(),
                outputs: vec![],
                routes: vec![],
                always: vec![],
                transitions: vec![],
            }),
            [layer],
        )
        .unwrap();
    b.finish(root).unwrap()
}

#[test]
fn physical_columns_are_shared_and_constants_require_membership() {
    for remapped in [false, true] {
        let program = slices(remapped);
        let mut c = Compiler::default();
        let direct = c
            .run(&program, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap();
        let optimized = c.compile(&program, &Target::DESKTOP).unwrap();
        let shared = c
            .evidence()
            .steps
            .iter()
            .filter(|step| step.rule == Rule::SharedCoordinate.name())
            .map(|step| match step.instruction {
                Some(Instruction::Column(_, id)) => id,
                _ => panic!("expected a physical coordinate read"),
            })
            .collect::<Vec<_>>();
        assert_eq!(shared.len(), 2);
        assert_eq!(shared[0], shared[1]);
        assert_eq!(
            c.evidence()
                .steps
                .iter()
                .any(|step| step.rule == Rule::ConstantCoordinate.name()),
            !remapped
        );
        assert!(optimized.bytes().len() < direct.bytes().len());
        for image in [direct, optimized] {
            let mut player = Player::new(image).unwrap();
            let expected =
                (0..32).map(|p| donder_reference::observe(&program, &[], Tick(42), p).unwrap());
            assert!(player.render(Tick(42)).output.iter().eq(expected));
        }
    }
}
