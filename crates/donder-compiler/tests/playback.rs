use donder_compiler::{CompileError, Compiler, Target};
use donder_machine::{Executable, Instruction, Width};
use donder_runtime::Player;
use donder_values::{Color, Tick};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Count;
static CALLS: AtomicUsize = AtomicUsize::new(0);

// This integration binary runs a single test. Forward every allocation
// unchanged to the system allocator and count calls in the render loop.
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        CALLS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static ALLOCATOR: Count = Count;

mod support;
use donder_ir::{Builder, Domain, Literal, Observation, Op, Pixel, Type};
use donder_values::{Kind, Number, Primitive, Scalar};
use support::{constant, finish};
#[test]
fn reference_owned_and_in_place() {
    strips();
    packing();
    live();
    let mut compiler = Compiler::default();
    for n in [0, 1, 15, 16, 17] {
        let (program, _) = constant(n);
        let compiled = compiler.compile(&program, &Target::DESKTOP).unwrap();
        let bytes = compiled.bytes();
        let layout = compiled.layout();
        assert_eq!(layout.image_bytes() as usize, bytes.len());
        assert_eq!(
            layout.workspace_bytes() as usize,
            (n as usize + 1) * size_of::<Color>()
        );
        let again = compiler.compile(&program, &Target::DESKTOP).unwrap();
        assert_eq!(again.bytes(), bytes);
        let mut owned = Player::new(again).unwrap();
        let mut region = vec![0; layout.workspace_words()];
        assert!(Player::in_place(Executable::open(bytes).unwrap(), &mut region[1..]).is_err());
        let mut borrowed = Player::in_place(Executable::open(bytes).unwrap(), &mut region).unwrap();
        let expected: Vec<_> = (0..n)
            .map(|i| donder_reference::observe(&program, &[], Tick(7), i as usize).unwrap())
            .collect();
        let before = CALLS.load(Ordering::Relaxed);
        for t in 0..64 {
            let time = std::hint::black_box(Tick(t));
            assert!(
                owned
                    .render(time)
                    .output
                    .iter()
                    .eq(expected.iter().copied())
            );
            assert!(
                borrowed
                    .render(time)
                    .output
                    .iter()
                    .eq(expected.iter().copied())
            );
        }
        assert_eq!(CALLS.load(Ordering::Relaxed), before);
        for i in 0..bytes.len() {
            let mut broken = bytes.to_vec();
            broken[i] ^= 1;
            assert!(Executable::open(&broken).is_err());
            assert!(Executable::open(&bytes[..i]).is_err());
        }
        let small = Target {
            max_width: Width::One,
            region: layout.required(),
            ..Target::DESKTOP
        };
        let scalar = compiler.compile(&program, &small).unwrap();
        assert_eq!(
            scalar.instructions().last(),
            Some(Instruction::Paint(Width::One))
        );
        if n > 1 {
            assert_eq!(
                compiled.instructions().last(),
                Some(Instruction::Paint(Width::Sixteen))
            );
        }
        let limit = Target {
            region: small.region - 1,
            ..small
        };
        assert!(matches!(
            compiler.compile(&program, &limit),
            Err(CompileError::Capacity { .. })
        ));
    }
}

fn strips() {
    for n in [1, 15, 16, 17, 33] {
        let mut b = Builder::new(
            (0..n)
                .map(|local| Pixel {
                    fixture: 3,
                    local,
                    along: local,
                    strand: 0,
                    position: [Number::ZERO; 3],
                })
                .collect(),
        )
        .unwrap();
        let index = b.add(Op::Observe(Observation::Index), []).unwrap();
        let fraction = b.add(Op::Observe(Observation::Fraction), []).unwrap();
        let zero = b
            .add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])
            .unwrap();
        let pivot = b
            .add(Op::Literal(Literal::Scalar(Scalar::Int(7))), [])
            .unwrap();
        let a = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let av = b.add(Op::Var(a), []).unwrap();
        let iv = b.add(Op::Var(i), []).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [av, iv]).unwrap();
        let sum = b
            .add(Op::Fold(Domain::Range, a, i), [zero, index, zero, step])
            .unwrap();
        let mask = b.add(Op::Prim(Primitive::Less), [index, pivot]).unwrap();
        let result = b.add(Op::If, [mask, index, sum]).unwrap();
        let f = b.add(Op::Prim(Primitive::Float), [result]).unwrap();
        let t = b.add(Op::Observe(Observation::Time), []).unwrap();
        let color = b.add(Op::Prim(Primitive::Rgb), [fraction, f, t]).unwrap();
        let program = finish(b, color);
        let mut compiler = Compiler::default();
        let single = compiler
            .compile(
                &program,
                &Target {
                    max_width: Width::One,
                    ..Target::DESKTOP
                },
            )
            .unwrap();
        let limit = single.layout().required();
        let compact = compiler
            .compile(
                &program,
                &Target {
                    region: limit,
                    ..Target::DESKTOP
                },
            )
            .unwrap();
        assert_eq!(single.bytes(), compact.bytes());
        let wide = compiler.compile(&program, &Target::DESKTOP).unwrap();
        if n > 1 {
            assert_eq!(
                wide.instructions().next(),
                Some(Instruction::Strip(Width::Sixteen))
            );
            assert!(wide.layout().required() > limit);
        }
        let mut one = Player::new(single).unwrap();
        let mut many = Player::new(wide).unwrap();
        for time in [Tick(0), Tick(999_999), Tick(15)] {
            let want: Vec<_> = (0..n)
                .map(|pixel| {
                    donder_reference::observe(&program, &[], time, pixel as usize).unwrap()
                })
                .collect();
            let before = CALLS.load(Ordering::Relaxed);
            assert!(one.render(time).output.iter().eq(want.iter().copied()));
            assert!(many.render(time).output.iter().eq(want.iter().copied()));
            assert_eq!(before, CALLS.load(Ordering::Relaxed));
        }
    }
}

fn packing() {
    use donder_ir::{Encoding, Route, Show};
    let mut b = Builder::new(
        (0..3)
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
    let f = b.add(Op::Observe(Observation::Fraction), []).unwrap();
    let literal = |b: &mut Builder, x| {
        b.add(
            Op::Literal(Literal::Scalar(Scalar::Float(Number::new(x)))),
            [],
        )
        .unwrap()
    };
    let half = literal(&mut b, 0.5);
    let quarter = literal(&mut b, 0.25);
    let rgb = b.add(Op::Prim(Primitive::Rgb), [f, half, quarter]).unwrap();
    let d = Domain::signal();
    let i = b.binder(d.index_type()).unwrap();
    let signal = b.add(Op::Tabulate(d, i), [rgb]).unwrap();
    let route = |output, offset, encoding| Route {
        output,
        offset,
        pixels: vec![2, 1, 0],
        encoding,
        gamma: Number::new(1.),
        brightness: Number::new(1.),
        dither: false,
    };
    let gray = Color([Number::new(0.5); 3]);
    let red = Color([Number::new(1.), Number::ZERO, Number::ZERO]);
    let mut corrected = route(3, 0, Encoding::Rgb([2, 1, 0]));
    corrected.gamma = Number::new(2.2);
    corrected.brightness = Number::new(0.9);
    corrected.dither = true;
    let show = Show {
        duration: Tick(1_000_000),
        rate: 100.try_into().unwrap(),
        outputs: vec![11, 7, 18, 10, 0],
        routes: vec![
            route(0, 1, Encoding::Rgb([1, 0, 2])),
            route(2, 0, Encoding::Rgbw([3, 0, 1, 2])),
            route(2, 12, Encoding::Channels(vec![gray, red])),
            corrected,
        ],
        always: vec![],
        transitions: vec![],
    };
    let root = b.add(Op::Show(show), [signal]).unwrap();
    let program = b.finish(root).unwrap();
    let image = Compiler::default()
        .compile(&program, &Target::DESKTOP)
        .unwrap();
    let expected = donder_reference::outputs(&program, &[], Tick(0)).unwrap();
    assert_eq!(expected[0], [0, 128, 255, 64, 128, 128, 64, 128, 0, 64, 0]);
    assert_eq!(expected[1], [0; 7]);
    assert_eq!(
        expected[2],
        [
            64, 191, 64, 0, 64, 64, 64, 0, 0, 0, 128, 64, 128, 255, 64, 128, 64, 0
        ]
    );
    let mut storage = vec![u32::MAX; image.layout().workspace_words()];
    let mut player =
        Player::in_place(Executable::open(image.bytes()).unwrap(), &mut storage).unwrap();
    let mut varied = false;
    for i in 0..16 {
        let t = Tick(i * 10000);
        let want = donder_reference::outputs(&program, &[], t).unwrap();
        varied |= want[3] != expected[3];
        let before = CALLS.load(Ordering::Relaxed);
        let frame = player.render(t);
        assert_eq!(frame.ports().count(), want.len());
        for (port, bytes) in frame.ports().zip(&want) {
            assert!(port.eq(bytes.iter().copied()));
        }
        assert_eq!(
            frame.output.get(1),
            Some(Color([
                Number::new(0.5),
                Number::new(0.5),
                Number::new(0.25)
            ]))
        );
        assert_eq!(before, CALLS.load(Ordering::Relaxed));
    }
    assert!(varied);
}

fn live() {
    use donder_ir::{
        Action, Clock, Control, Edge, Event, Length, ResourceKind, Scope, Show, Transition,
    };
    use donder_runtime::{Edge as InputEdge, Event as Input, InputError};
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
    let marks = b.resource(ResourceKind::Marks);
    let m = b.add(Op::Literal(Literal::Resource(marks)), []).unwrap();
    let count = b.add(Op::Observe(Observation::MarkCount), [m]).unwrap();
    let count = b.add(Op::Prim(Primitive::Float), [count]).unwrap();
    let v = b.add(Op::Observe(Observation::Velocity), []).unwrap();
    let pitch = b.add(Op::Observe(Observation::PitchClass), []).unwrap();
    let progress = b.add(Op::Observe(Observation::Progress), []).unwrap();
    let axis = b
        .add(Op::Observe(Observation::Axis(Control(3))), [])
        .unwrap();
    let time = b.add(Op::Observe(Observation::Time), []).unwrap();
    let first = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])
        .unwrap();
    let at = b.add(Op::Observe(Observation::MarkAt), [m, first]).unwrap();
    let last = b
        .add(Op::Observe(Observation::MarkLastIndex), [m, time])
        .unwrap();
    let last = b.add(Op::Prim(Primitive::Float), [last]).unwrap();
    let mut signal = |channels| {
        let rgb = b.add(Op::Prim(Primitive::Rgb), channels).unwrap();
        let d = Domain::signal();
        let i = b.binder(d.index_type()).unwrap();
        b.add(Op::Tabulate(d, i), [rgb]).unwrap()
    };
    let monitor = signal([count, at, last]);
    let driven = signal([axis, time, progress]);
    let seed = b
        .add(Op::Prim(Primitive::Rgb), [v, pitch, progress])
        .unwrap();
    let end = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(3))), [])
        .unwrap();
    let a = b
        .binder(donder_ir::Type::Scalar(donder_values::Kind::Color))
        .unwrap();
    let i = b
        .binder(donder_ir::Type::Scalar(donder_values::Kind::Int))
        .unwrap();
    let old = b.add(Op::Var(a), []).unwrap();
    let step = b.add(Op::Prim(Primitive::Add), [old, seed]).unwrap();
    let table = b
        .add(Op::Scan(Domain::Range, a, i), [first, end, seed, step])
        .unwrap();
    let color = b.add(Op::At, [table, end, seed]).unwrap();
    let d = Domain::signal();
    let i = b.binder(d.index_type()).unwrap();
    let field = b.add(Op::Tabulate(d, i), [color]).unwrap();
    let id = b.clip_id();
    let repeat = b.clip_id();
    let target = b.target(vec![vec![0, 16]]).unwrap();
    let clip = b
        .add(
            Op::Clip(id, target, Scope::WholeTarget, Clock::Played),
            [field],
        )
        .unwrap();
    let looped = b
        .add(
            Op::Clip(repeat, target, Scope::WholeTarget, Clock::Played),
            [driven],
        )
        .unwrap();
    let on = b
        .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
        .unwrap();
    let layer = b.add(Op::Layer, [on, clip, looped]).unwrap();
    let length = Length::Scaled {
        axis: Some(Control(2)),
        shortest: Tick(10),
        longest: Tick(40),
    };
    let show = Show {
        duration: Tick(1000000),
        rate: 100.try_into().unwrap(),
        outputs: vec![],
        routes: vec![],
        always: vec![(repeat, Tick(17))],
        transitions: vec![
            Transition {
                edge: Edge::Press,
                control: Control(1),
                actions: vec![Action::Mark(marks), Action::Play(id, 2, length)],
            },
            Transition {
                edge: Edge::Move,
                control: Control(2),
                actions: vec![Action::Set(Control(3), Number::new(1.), Number::ZERO)],
            },
            Transition {
                edge: Edge::Press,
                control: Control(4),
                actions: vec![Action::Toggle(repeat, Tick(10)), Action::Stop(id)],
            },
            Transition {
                edge: Edge::Release,
                control: Control(4),
                actions: vec![Action::Start(repeat, Tick(15))],
            },
        ],
    };
    let mut duplicate = show.clone();
    duplicate.always.push((repeat, Tick(23)));
    assert_eq!(
        b.add(Op::Show(duplicate), [layer, clip, looped, monitor]),
        Err(donder_ir::Error::InvalidTransition)
    );
    let root = b
        .add(Op::Show(show), [layer, clip, looped, monitor])
        .unwrap();
    let p = b.finish(root).unwrap();
    let program = Compiler::default().compile(&p, &Target::DESKTOP).unwrap();
    let mut storage = vec![u32::MAX; program.layout().workspace_words()];
    let mut player =
        Player::in_place(Executable::open(program.bytes()).unwrap(), &mut storage).unwrap();
    let event = |t, control, edge, note, v| Event {
        tick: Tick(t),
        control: Control(control),
        edge,
        note,
        value: Number::new(v),
    };
    let mut history = vec![
        event(0, 2, Edge::Move, None, 0.5),
        event(1, 1, Edge::Press, Some(60), 1.),
        event(2, 1, Edge::Press, Some(60), 0.2),
        event(5, 1, Edge::Press, Some(61), 0.7),
        event(5, 1, Edge::Press, Some(62), 0.4),
        event(6, 2, Edge::Move, None, 1.),
        event(8, 1, Edge::Release, Some(60), 0.),
        event(10, 1, Edge::Press, Some(60), 0.8),
        event(16, 4, Edge::Press, None, 1.),
        event(17, 4, Edge::Release, None, 0.),
    ];
    for i in 20..1050 {
        history.push(event(i, 1, Edge::Press, None, 0.7));
        history.push(event(i, 1, Edge::Release, None, 0.));
    }
    let input = |e: Event| Input {
        tick: e.tick,
        control: e.control.0,
        note: e.note,
        value: e.value,
        edge: match e.edge {
            Edge::Press => InputEdge::Press,
            Edge::Release => InputEdge::Release,
            Edge::Move => InputEdge::Move,
        },
    };
    for &end in &[history.len(), 6] {
        player.reset();
        for (i, &e) in history[..end].iter().enumerate() {
            let before = CALLS.load(Ordering::Relaxed);
            player.apply(input(e)).unwrap();
            assert_eq!(before, CALLS.load(Ordering::Relaxed));
            if i >= 10 && i + 1 != end {
                continue;
            }
            for pixel in [0, 1, 16] {
                let t = e.tick;
                let expected = donder_reference::observe(&p, &history[..=i], t, pixel).unwrap();
                let retained = [0, 1, 2]
                    .map(|j| donder_reference::retained(&p, &history[..=i], t, pixel, j).unwrap());
                let before = CALLS.load(Ordering::Relaxed);
                assert_eq!(
                    player.render(t).output.get(pixel),
                    Some(expected),
                    "event {i}"
                );
                for (j, value) in retained.into_iter().enumerate() {
                    assert_eq!(
                        player.sample(j, t).unwrap().get(pixel),
                        Some(value),
                        "event {i} retained {j}"
                    );
                }
                assert_eq!(before, CALLS.load(Ordering::Relaxed));
            }
        }
        assert_eq!(player.apply(input(history[0])), Err(InputError::OutOfOrder));
    }
}
