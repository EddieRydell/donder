use crate::{Compiler, Rule, Target, support::finish};
use donder_ir::{Builder, Domain, Literal, Observation, Op, Pixel, Type};
use donder_runtime::Player;
use donder_values::{Kind, Number, Primitive, Scalar, Tick};

#[test]
fn a_lexical_reduction_supplies_the_seed_and_step_of_an_indexed_scan() {
    lexical_scan(false);
}

#[test]
fn a_lexical_scan_argument_also_captured_by_a_neighbor_keeps_the_callers_pixel() {
    lexical_scan(true);
}

fn lexical_scan(neighbor: bool) {
    let mut b = Builder::new(
        (0..17)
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
    let [lo, hi] = [0, 4].map(|v| {
        b.add(Op::Literal(Literal::Scalar(Scalar::Int(v))), [])
            .unwrap()
    });
    let time = b.add(Op::Observe(Observation::Time), []).unwrap();
    let seed = if neighbor {
        b.add(Op::Observe(Observation::Fraction), []).unwrap()
    } else {
        time
    };
    let a = b.binder(Type::Scalar(Kind::Float)).unwrap();
    let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
    let old = b.add(Op::Var(a), []).unwrap();
    let step = b.add(Op::Prim(Primitive::Add), [old, time]).unwrap();
    let sum = b
        .add(Op::Fold(Domain::Range, a, i), [lo, hi, seed, step])
        .unwrap();
    let x = b.binder(Type::Scalar(Kind::Float)).unwrap();
    let value = b.add(Op::Var(x), []).unwrap();
    let acc = b.binder(Type::Scalar(Kind::Float)).unwrap();
    let j = b.binder(Type::Scalar(Kind::Int)).unwrap();
    let prev = b.add(Op::Var(acc), []).unwrap();
    let update = b.add(Op::Prim(Primitive::Add), [prev, value]).unwrap();
    let scan = b
        .add(Op::Scan(Domain::Range, acc, j), [lo, hi, value, update])
        .unwrap();
    let index = b.add(Op::Observe(Observation::Index), []).unwrap();
    let read = b.add(Op::At, [scan, index, time]).unwrap();
    let (captured, fraction) = if neighbor {
        // Read pixel zero. The free value still belongs to the caller,
        // while the producer's own fraction belongs to the neighbor.
        let domain = Domain::signal();
        let p = b.binder(domain.index_type()).unwrap();
        let channels = b
            .add(Op::Prim(Primitive::Rgb), [value, seed, value])
            .unwrap();
        let signal = b.add(Op::Tabulate(domain, p), [channels]).unwrap();
        let sample = b.add(Op::At, [signal, lo]).unwrap();
        (
            b.add(Op::Prim(Primitive::Red), [sample]).unwrap(),
            b.add(Op::Prim(Primitive::Green), [sample]).unwrap(),
        )
    } else {
        (value, read)
    };
    let rgb = b
        .add(Op::Prim(Primitive::Rgb), [read, captured, fraction])
        .unwrap();
    let body = b.add(Op::Let(x), [sum, rgb]).unwrap();
    let p = finish(b, body);
    let mut compiler = Compiler::default();
    for image in [
        compiler
            .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap(),
        compiler.compile(&p, &Target::DESKTOP).unwrap(),
    ] {
        let mut player = Player::new(image).unwrap();
        for t in [Tick(234_567), Tick(0), Tick(123_456)] {
            for (pixel, color) in player.render(t).output.iter().enumerate() {
                assert_eq!(color, donder_reference::observe(&p, &[], t, pixel).unwrap());
            }
        }
    }
}
