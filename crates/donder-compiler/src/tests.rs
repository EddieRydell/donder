mod authored;
mod composition;
mod composition_presence;
mod driven;
mod hero;
mod mark_times;
mod projection;
mod recordings;
mod resources;
mod roots;
mod timed_passes;
mod wipes;
use crate::{CompileError, Compiler, Rule, Target, support::constant};
use donder_machine::{Instruction, Width};
#[test]
fn coverage_and_emission() {
    let (p, lit) = constant(17);
    let mut compiler = Compiler::default();
    let winner = compiler.compile(&p, &Target::DESKTOP).unwrap();
    let trace = compiler.evidence();
    assert_eq!(trace.layout, Some(winner.layout()));
    assert!(matches!(
        trace.target.unwrap().profile,
        crate::Profile::Desktop
    ));
    assert_eq!(trace.steps[0].scope.width, None);
    assert_eq!(trace.steps[0].stack_words, 3);
    assert!(
        trace
            .steps
            .windows(2)
            .all(|p| p[0].code_end <= p[1].code_end)
    );
    assert!(
        trace
            .steps
            .iter()
            .all(|s| trace.equalities.contains(&(s.class, s.rule)))
    );
    assert!(
        trace
            .steps
            .iter()
            .filter_map(|s| s.instruction)
            .eq(winner.instructions())
    );
    assert_eq!(trace.steps[0].source, lit);
    assert_eq!(
        trace.steps.last().unwrap().instruction,
        Some(Instruction::Paint(Width::Sixteen))
    );
    assert_eq!((trace.examined, trace.emissions), (2, 1));
    let scalar = compiler
        .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
        .unwrap();
    assert_eq!(
        scalar.instructions().last(),
        Some(Instruction::Paint(Width::One))
    );
    assert_eq!(compiler.evidence().examined, 1);
    assert_eq!(
        compiler
            .run(&p, Target::DESKTOP, &Rule::DIRECT[1..], false)
            .unwrap_err(),
        CompileError::Coverage(lit)
    );
    assert_eq!(compiler.evidence().emissions, 0);
    let tiny = Target {
        region: 1,
        ..Target::ESP32
    };
    assert!(matches!(
        compiler.compile(&p, &tiny),
        Err(CompileError::Capacity { .. })
    ));
    assert_eq!(compiler.evidence().emissions, 0);
}

use crate::support::finish;
use donder_ir::{Builder, Literal, Observation, Op, Pixel, Program};
use donder_runtime::Player;
use donder_values::{Color, Kind, Number, Primitive, Scalar, Tick};

fn builder() -> Builder {
    Builder::new(vec![Pixel {
        fixture: 0,
        local: 0,
        position: [Number::ZERO; 3],
        strand: 0,
        along: 0,
    }])
    .unwrap()
}

fn compare(p: &Program) {
    let mut compiler = Compiler::default();
    let mut direct = Player::new(
        compiler
            .run(p, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap(),
    )
    .unwrap();
    let mut optimized = Player::new(compiler.compile(p, &Target::DESKTOP).unwrap()).unwrap();
    for t in [0, 1, 200_000, 200_001, 200_000, 999_999] {
        let tick = Tick(t);
        let expected = donder_reference::observe(p, &[], tick, 0).unwrap();
        assert_eq!(direct.render(tick).output.iter().next(), Some(expected));
        assert_eq!(optimized.render(tick).output.iter().next(), Some(expected));
    }
}

#[test]
fn each_scalar_overload_has_direct_coverage() {
    for &(p, args) in Primitive::SIGNATURES {
        let mut b = builder();
        let input: Vec<_> = args
            .iter()
            .enumerate()
            .map(|(i, k)| {
                let n = Number::new([-0., 0.25, -1.][i]);
                let value = match k {
                    Kind::Int => Scalar::Int([i32::MIN, -1, 0][i]),
                    Kind::Bool => Scalar::Bool(i == 0),
                    Kind::Float => Scalar::Float(n),
                    Kind::Color => Scalar::Color(Color([n, Number::MISSING, Number::new(2.)])),
                };
                b.add(Op::Literal(Literal::Scalar(value)), []).unwrap()
            })
            .collect();
        let v = b.add(Op::Prim(p), input).unwrap();
        let color = match p.result(args).unwrap() {
            Kind::Color => v,
            kind => {
                let f = if kind == Kind::Float {
                    v
                } else {
                    b.add(Op::Prim(Primitive::Float), [v]).unwrap()
                };
                b.add(Op::Prim(Primitive::Rgb), [f, f, f]).unwrap()
            }
        };
        compare(&finish(b, color));
    }
}

#[test]
fn microseconds_and_signed_keys() {
    let mut b = builder();
    let t = b.add(Op::Observe(Observation::Time), []).unwrap();
    let zero = b
        .add(
            Op::Literal(Literal::Scalar(Scalar::Float(Number::new(-0.)))),
            [],
        )
        .unwrap();
    let r = b.add(Op::Prim(Primitive::Rand), [zero, t]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [t, r, zero]).unwrap();
    compare(&finish(b, rgb));
}

#[test]
fn integer_identity_can_create_a_cycle_but_the_plan_cannot() {
    let mut b = builder();
    let x = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(9))), [])
        .unwrap();
    let zero = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])
        .unwrap();
    let redundant = b.add(Op::Prim(Primitive::Add), [x, zero]).unwrap();
    let f = b.add(Op::Prim(Primitive::Float), [redundant]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [f, f, f]).unwrap();
    let p = finish(b, rgb);
    compare(&p);
    let mut compiler = Compiler::default();
    let direct = compiler
        .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
        .unwrap();
    let optimized = compiler.compile(&p, &Target::DESKTOP).unwrap();
    assert!(optimized.bytes().len() < direct.bytes().len());
    assert_eq!(compiler.evidence().emissions, 1);
}

#[test]
fn higher_order_calls_do_not_share_captured_arguments() {
    use donder_ir::Type;
    let mut b = builder();
    let ty = Type::Scalar(Kind::Float);
    let x = b.binder(ty.clone()).unwrap();
    let y = b.binder(ty.clone()).unwrap();
    let a = b.add(Op::Var(x), []).unwrap();
    let v = b.add(Op::Var(y), []).unwrap();
    let sum = b.add(Op::Prim(Primitive::Sub), [a, v]).unwrap();
    let inner = b.add(Op::Lambda(y), [sum]).unwrap();
    let helper = b.add(Op::Lambda(x), [inner]).unwrap();
    let time = b.add(Op::Observe(Observation::Time), []).unwrap();
    let one = b
        .add(
            Op::Literal(Literal::Scalar(Scalar::Float(Number::new(1.)))),
            [],
        )
        .unwrap();
    let first = b.add(Op::Apply, [helper, time]).unwrap();
    let second = b.add(Op::Apply, [helper, one]).unwrap();
    let r = b.add(Op::Apply, [first, one]).unwrap();
    let g = b.add(Op::Apply, [second, time]).unwrap();
    let pair = b.add(Op::Tuple, [r, g]).unwrap();
    let keep = b.add(Op::Keep, [pair]).unwrap();
    let item = b.binder(b.ty(pair).unwrap().clone()).unwrap();
    let payload = b.add(Op::Var(item), []).unwrap();
    let right = b.add(Op::Project(1), [payload]).unwrap();
    let channel = b.add(Op::CaseOpt(item), [keep, time, right]).unwrap();
    let z = b.binder(ty).unwrap();
    let zv = b.add(Op::Var(z), []).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [r, g, zv]).unwrap();
    let body = b.add(Op::Let(z), [channel, rgb]).unwrap();
    compare(&finish(b, body));
}

#[test]
fn nested_signed_ranges_lazy_branches_and_short_circuit_empty_bounds() {
    use donder_ir::Type;
    for (low, high) in [
        (-2, 3),
        (5, -2),
        (i32::MIN, i32::MIN + 2),
        (i32::MAX - 2, i32::MAX),
    ] {
        let mut b = builder();
        let int = |b: &mut Builder, i| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(i))), [])
                .unwrap()
        };
        let lo = int(&mut b, low);
        let hi = int(&mut b, high);
        let zero = int(&mut b, 0);
        let two = int(&mut b, 2);
        let vars: Vec<_> = (0..4)
            .map(|_| b.binder(Type::Scalar(Kind::Int)).unwrap())
            .collect();
        let [a, i, c, j] = vars[..] else {
            unreachable!()
        };
        let previous = b.add(Op::Var(a), []).unwrap();
        let index = b.add(Op::Var(i), []).unwrap();
        let inner = b.add(Op::Var(c), []).unwrap();
        let offset = b.add(Op::Var(j), []).unwrap();
        let sum = b.add(Op::Prim(Primitive::Add), [inner, index]).unwrap();
        let step = b.add(Op::Prim(Primitive::Sub), [sum, offset]).unwrap();
        let nested = b
            .add(
                Op::Fold(donder_ir::Domain::Range, c, j),
                [zero, two, previous, step],
            )
            .unwrap();
        let negative = b.add(Op::Prim(Primitive::Less), [index, zero]).unwrap();
        let body = b.add(Op::If, [negative, previous, nested]).unwrap();
        let value = b
            .add(
                Op::Fold(donder_ir::Domain::Range, a, i),
                [lo, hi, two, body],
            )
            .unwrap();
        let f = b.add(Op::Prim(Primitive::Float), [value]).unwrap();
        let color = b.add(Op::Prim(Primitive::Rgb), [f, f, f]).unwrap();
        compare(&finish(b, color));
    }
}

#[test]
fn shared_and_fused_witnesses_are_optional_and_accounted_once() {
    let mut b = builder();
    let time = b.add(Op::Observe(Observation::Time), []).unwrap();
    let sine = b.add(Op::Prim(Primitive::Sin), [time]).unwrap();
    let color = b.add(Op::Prim(Primitive::Rgb), [sine, sine, sine]).unwrap();
    let p = finish(b, color);
    let mut c = Compiler::default();
    let mut rules = Rule::DIRECT.to_vec();
    let direct = c.run(&p, Target::DESKTOP, &rules, false).unwrap();
    let direct_cost = c.evidence().work;
    rules.push(Rule::Reuse);
    let shared = c.run(&p, Target::DESKTOP, &rules, true).unwrap();
    let shared_cost = c.evidence().work;
    assert!(shared_cost < direct_cost);
    assert_eq!(
        shared
            .instructions()
            .filter(|i| matches!(i, Instruction::Local(..)))
            .count(),
        2
    );
    assert!(
        !shared
            .instructions()
            .any(|i| matches!(i, Instruction::Repeat(_)))
    );
    rules.push(Rule::Fused);
    let fused = c.run(&p, Target::DESKTOP, &rules, true).unwrap();
    assert!(c.evidence().work < shared_cost);
    assert!(
        fused
            .instructions()
            .any(|i| matches!(i, Instruction::Repeat(_)))
    );
    assert!(fused.layout().image_bytes() < shared.layout().image_bytes());
    assert_eq!(c.evidence().examined, 3);
    let time = Tick(250_000);
    let expected = donder_reference::observe(&p, &[], time, 0).unwrap();
    for executable in [direct, shared, fused] {
        assert_eq!(
            Player::new(executable)
                .unwrap()
                .render(time)
                .output
                .iter()
                .next(),
            Some(expected)
        );
    }
}

#[test]
fn clamped_dependent_tables_and_enum_payloads() {
    use donder_ir::{Domain, Type};
    for (lo, hi) in [(-2, 4), (3, i32::MIN), (i32::MIN, i32::MIN + 1)] {
        let mut b = builder();
        let int = |b: &mut Builder, i| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(i))), [])
                .unwrap()
        };
        let lower = int(&mut b, lo);
        let upper = int(&mut b, hi);
        let beyond = int(&mut b, i32::MAX);
        let default = int(&mut b, 73);
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let item = b.add(Op::Var(i), []).unwrap();
        let table = b
            .add(Op::Tabulate(Domain::Range, i), [lower, upper, item])
            .unwrap();
        let value = b.add(Op::At, [table, beyond, default]).unwrap();
        let tag = b
            .enumeration(vec![vec![], vec![Type::Scalar(Kind::Int)]])
            .unwrap();
        let variant = b.add(Op::Variant(tag, 1), [value]).unwrap();
        let payload = b.add(Op::Payload(1), [variant]).unwrap();
        let x = b
            .binder(Type::Product(vec![Type::Scalar(Kind::Int)]))
            .unwrap();
        let fields = b.add(Op::Var(x), []).unwrap();
        let field = b.add(Op::Project(0), [fields]).unwrap();
        let selected = b.add(Op::CaseOpt(x), [payload, default, field]).unwrap();
        let f = b.add(Op::Prim(Primitive::Float), [selected]).unwrap();
        let color = b.add(Op::Prim(Primitive::Rgb), [f, f, f]).unwrap();
        compare(&finish(b, color));
    }
}

#[test]
fn timed_layers_share_signal_syntax_but_keep_independent_clocks() {
    use donder_ir::{Clock, Domain, Scope, Show};
    let mut b = builder();
    let target = b.target(vec![vec![0]]).unwrap();
    let signal = Domain::signal();
    let i = b.binder(signal.index_type()).unwrap();
    let t = b.add(Op::Observe(Observation::Time), []).unwrap();
    let p = b.add(Op::Observe(Observation::Progress), []).unwrap();
    let d = b.add(Op::Observe(Observation::Duration), []).unwrap();
    let frame = b.add(Op::Observe(Observation::Frame), []).unwrap();
    let f = b.add(Op::Prim(Primitive::Float), [frame]).unwrap();
    let v = b.add(Op::Prim(Primitive::Add), [f, d]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [t, p, v]).unwrap();
    let mut int = |n| {
        b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
            .unwrap()
    };
    let zero = int(0);
    let two = int(2);
    let a = b.binder(donder_ir::Type::Scalar(Kind::Color)).unwrap();
    let x = b.binder(donder_ir::Type::Scalar(Kind::Int)).unwrap();
    let old = b.add(Op::Var(a), []).unwrap();
    let step = b.add(Op::Prim(Primitive::Add), [old, rgb]).unwrap();
    let table = b
        .add(Op::Scan(Domain::Range, a, x), [zero, two, rgb, step])
        .unwrap();
    let sampled = b.add(Op::At, [table, two, rgb]).unwrap();
    let field = b.add(Op::Tabulate(signal, i), [sampled]).unwrap();
    let enabled = b
        .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
        .unwrap();
    let mut layers = vec![];
    let mut retained = vec![];
    for (start, length) in [(10, 200_000), (50_000, 400_000)] {
        let id = b.clip_id();
        let clock = Clock::Timed {
            start: Tick(start),
            duration: Tick(length),
        };
        let clip = b
            .add(Op::Clip(id, target, Scope::WholeTarget, clock), [field])
            .unwrap();
        retained.push(clip);
        layers.push(b.add(Op::Layer, [enabled, clip]).unwrap());
    }
    let mix = b.add(Op::Mix, layers).unwrap();
    let show = Show {
        duration: Tick(1_000_000),
        rate: 100.try_into().unwrap(),
        outputs: vec![],
        routes: vec![],
        always: vec![],
        transitions: vec![],
    };
    let root = b
        .add(Op::Show(show), [mix, retained[1], retained[0], field])
        .unwrap();
    let p = b.finish(root).unwrap();
    compare(&p);
    let mut compiler = Compiler::default();
    let mut player = Player::new(compiler.compile(&p, &Target::DESKTOP).unwrap()).unwrap();
    for t in [9, 10, 11, 49999, 50000, 200009, 200010, 449999, 450000, 10] {
        for index in 0..3 {
            let value = donder_reference::retained(&p, &[], Tick(t), 0, index).unwrap();
            assert_eq!(player.sample(index, Tick(t)).unwrap().get(0), Some(value));
        }
        assert!(player.sample(3, Tick(t)).is_none());
        let expected = donder_reference::observe(&p, &[], Tick(t), 0).unwrap();
        assert_eq!(player.render(Tick(t)).output.iter().next(), Some(expected));
    }
}

#[test]
fn target_columns_preserve_reordered_sparse_and_interleaved_coordinates() {
    use Observation::{
        Along, Count, Fraction, Index, MaxX, MaxY, MaxZ, Member, Members, MinX, MinY, MinZ, Strand,
        StrandLength, Strands, X, Y, Z,
    };
    use donder_ir::{Clock, Domain, Scope, Show};
    for scope in [Scope::PerFixture, Scope::WholeTarget] {
        for observations in [
            [X, Y, Z],
            [Member, Index, Count],
            [Along, Strand, Fraction],
            [MinX, MinY, MinZ],
            [MaxX, MaxY, MaxZ],
            [Members, Strands, StrandLength],
        ] {
            for full in [false, true] {
                let mut b = Builder::new(
                    (0..17u32)
                        .map(|i| Pixel {
                            fixture: i % 2,
                            local: i / 2,
                            position: [
                                Number::new(i as f32),
                                Number::new((17 - i) as f32),
                                Number::new(0.3),
                            ],
                            strand: i / 3,
                            along: i % 3,
                        })
                        .collect(),
                )
                .unwrap();
                let mut members = vec![
                    (0..17).step_by(2).rev().collect::<Vec<_>>(),
                    vec![],
                    (1..17).step_by(2).collect(),
                ];
                if !full {
                    members[0].remove(1);
                    members[2].remove(0);
                }
                let target = b.target(members).unwrap();
                let rgb = observations.map(|o| {
                    let item = b.add(Op::Observe(o), []).unwrap();
                    if matches!(
                        o,
                        X | Y | Z | Fraction | MinX | MinY | MinZ | MaxX | MaxY | MaxZ
                    ) {
                        item
                    } else {
                        b.add(Op::Prim(Primitive::Float), [item]).unwrap()
                    }
                });
                let value = b.add(Op::Prim(Primitive::Rgb), rgb).unwrap();
                let d = Domain::signal();
                let i = b.binder(d.index_type()).unwrap();
                let field = b.add(Op::Tabulate(d, i), [value]).unwrap();
                let clip = b.clip_id();
                let clip = b
                    .add(
                        Op::Clip(
                            clip,
                            target,
                            scope,
                            Clock::Timed {
                                start: Tick(1),
                                duration: Tick(10),
                            },
                        ),
                        [field],
                    )
                    .unwrap();
                let on = b
                    .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
                    .unwrap();
                let layer = b.add(Op::Layer, [on, clip]).unwrap();
                let root = b
                    .add(
                        Op::Show(Show {
                            duration: Tick(100),
                            rate: 100.try_into().unwrap(),
                            outputs: vec![],
                            routes: vec![],
                            always: vec![],
                            transitions: vec![],
                        }),
                        [layer],
                    )
                    .unwrap();
                let p = b.finish(root).unwrap();
                let mut c = Compiler::default();
                let direct = c.run(&p, Target::DESKTOP, &Rule::DIRECT, false).unwrap();
                assert!(
                    direct
                        .instructions()
                        .any(|inst| matches!(inst, Instruction::Column(..)))
                );
                let optimized = c.compile(&p, &Target::DESKTOP).unwrap();
                if scope == Scope::WholeTarget && matches!(observations[0], MinX | MaxX | Members) {
                    assert!(optimized.bytes().len() < direct.bytes().len());
                    assert!(
                        c.evidence()
                            .steps
                            .iter()
                            .any(|s| s.rule == Rule::ConstantCoordinate.name())
                    );
                    if full {
                        assert!(
                            !optimized
                                .instructions()
                                .any(|i| matches!(i, Instruction::Column(..)))
                        );
                    }
                }
                for image in [direct, optimized] {
                    assert_eq!(image.bytes().len(), image.layout().image_bytes() as usize);
                    let mut player = Player::new(image).unwrap();
                    for tick in [0, 1, 10, 11, 1].map(Tick) {
                        let expected = (0..17)
                            .map(|pixel| donder_reference::observe(&p, &[], tick, pixel).unwrap());
                        assert!(
                            player.render(tick).output.iter().eq(expected),
                            "{scope:?} {observations:?} {full} {tick:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn nested_signal_reads_respect_fixture_boundaries_and_restore_lanes() {
    use donder_ir::Domain;
    for n in [1, 15, 16, 17, 33] {
        let mut b = Builder::new(
            (0..n)
                .map(|i| Pixel {
                    fixture: i % 2,
                    local: i / 2,
                    strand: 0,
                    along: 0,
                    position: [Number::new(i as f32); 3],
                })
                .collect(),
        )
        .unwrap();
        let index = b.add(Op::Observe(Observation::Index), []).unwrap();
        let x = b.add(Op::Observe(Observation::X), []).unwrap();
        let frac = b.add(Op::Observe(Observation::Fraction), []).unwrap();
        let one = b
            .add(Op::Literal(Literal::Scalar(Scalar::Int(1))), [])
            .unwrap();
        let left = b.add(Op::Prim(Primitive::Sub), [index, one]).unwrap();
        let right = b.add(Op::Prim(Primitive::Add), [index, one]).unwrap();
        let d = Domain::signal();
        let color = b.add(Op::Prim(Primitive::Rgb), [x, frac, x]).unwrap();
        let i = b.binder(d.index_type()).unwrap();
        let source = b.add(Op::Tabulate(d.clone(), i), [color]).unwrap();
        let a = b.add(Op::At, [source, left]).unwrap();
        let j = b.binder(d.index_type()).unwrap();
        let previous = b.add(Op::Tabulate(d, j), [a]).unwrap();
        let nested = b.add(Op::At, [previous, right]).unwrap();
        let output = b.add(Op::Prim(Primitive::Add), [nested, a]).unwrap();
        let p = finish(b, output);
        let mut compiler = Compiler::default();
        for image in [
            compiler
                .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
                .unwrap(),
            compiler.compile(&p, &Target::DESKTOP).unwrap(),
        ] {
            let mut player = Player::new(image).unwrap();
            let t = Tick(999999);
            for (pixel, value) in player.render(t).output.iter().enumerate() {
                assert_eq!(
                    value,
                    donder_reference::observe(&p, &[], t, pixel).unwrap(),
                    "{n} pixels, lane {pixel}"
                );
            }
        }
    }
}

#[test]
fn tuple_fold_preserves_first_tie_and_nested_color_state() {
    use donder_ir::{Domain, Type};
    for (lo, hi) in [(0, 4), (4, 0), (-3, 1)] {
        let mut b = builder();
        let int = |b: &mut Builder, i| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(i))), [])
                .unwrap()
        };
        let l = int(&mut b, lo);
        let h = int(&mut b, hi);
        let score = int(&mut b, 7);
        let index = int(&mut b, 42);
        let base = int(&mut b, 0);
        let black = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Color(Color::BLACK))),
                [],
            )
            .unwrap();
        let pair = b.add(Op::Tuple, [index, black]).unwrap();
        let seed = b.add(Op::Tuple, [base, pair]).unwrap();
        let state = b.binder(b.ty(seed).unwrap().clone()).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let a = b.add(Op::Var(state), []).unwrap();
        let iv = b.add(Op::Var(i), []).unwrap();
        let previous = b.add(Op::Project(0), [a]).unwrap();
        let wins = b.add(Op::Prim(Primitive::Less), [previous, score]).unwrap();
        let v = b.add(Op::Prim(Primitive::Float), [iv]).unwrap();
        let rgb = b.add(Op::Prim(Primitive::Rgb), [v, v, v]).unwrap();
        let payload = b.add(Op::Tuple, [iv, rgb]).unwrap();
        let change = b.add(Op::Tuple, [score, payload]).unwrap();
        let step = b.add(Op::If, [wins, change, a]).unwrap();
        let fold = b
            .add(Op::Fold(Domain::Range, state, i), [l, h, seed, step])
            .unwrap();
        let payload = b.add(Op::Project(1), [fold]).unwrap();
        let color = b.add(Op::Project(1), [payload]).unwrap();
        let index = b.add(Op::Project(0), [payload]).unwrap();
        let red = b.add(Op::Prim(Primitive::Float), [index]).unwrap();
        let green = b.add(Op::Prim(Primitive::Green), [color]).unwrap();
        let rgb = b
            .add(Op::Prim(Primitive::Rgb), [red, green, green])
            .unwrap();
        let p = finish(b, rgb);
        compare(&p);
        let expected = if lo < hi {
            [lo as f32; 3]
        } else {
            [42., 0., 0.]
        };
        assert_eq!(
            donder_reference::observe(&p, &[], Tick(0), 0).unwrap(),
            Color(expected.map(Number::new))
        );
    }
}

#[test]
fn staged_scans_cross_strips_reset_per_fixture_and_share_two_reads() {
    use donder_ir::{Domain, Type};
    for backwards in [false, true] {
        let mut b = Builder::new(
            (0..35u32)
                .map(|i| Pixel {
                    fixture: i % 2,
                    local: i / 2,
                    strand: 0,
                    along: 0,
                    position: [Number::new(i as f32 + 1.); 3],
                })
                .collect(),
        )
        .unwrap();
        let int = |b: &mut Builder, n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let zero = int(&mut b, 0);
        let one = int(&mut b, 1);
        let count = b.add(Op::Observe(Observation::Count), []).unwrap();
        let index = b.add(Op::Observe(Observation::Index), []).unwrap();
        let x = b.add(Op::Observe(Observation::X), []).unwrap();
        let time = b.add(Op::Observe(Observation::Time), []).unwrap();
        let color = b.add(Op::Prim(Primitive::Rgb), [x, time, x]).unwrap();
        let d = Domain::signal();
        let j = b.binder(d.index_type()).unwrap();
        let source = b.add(Op::Tabulate(d, j), [color]).unwrap();
        let a = b.binder(Type::Scalar(Kind::Color)).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let av = b.add(Op::Var(a), []).unwrap();
        let iv = b.add(Op::Var(i), []).unwrap();
        let (input, ordinal) = if backwards {
            let end = b.add(Op::Prim(Primitive::Sub), [count, one]).unwrap();
            (
                b.add(Op::Prim(Primitive::Sub), [end, iv]).unwrap(),
                b.add(Op::Prim(Primitive::Sub), [count, index]).unwrap(),
            )
        } else {
            (iv, b.add(Op::Prim(Primitive::Add), [index, one]).unwrap())
        };
        let contribution = b.add(Op::At, [source, input]).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [av, contribution]).unwrap();
        let seed = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Color(Color::BLACK))),
                [],
            )
            .unwrap();
        let table = b
            .add(Op::Scan(Domain::Range, a, i), [zero, count, seed, step])
            .unwrap();
        let read = b.add(Op::At, [table, ordinal, seed]).unwrap();
        let end = b.add(Op::At, [table, count, seed]).unwrap();
        let color = b.add(Op::Prim(Primitive::Add), [read, end]).unwrap();
        let p = finish(b, color);
        let mut c = Compiler::default();
        for image in [
            c.run(&p, Target::DESKTOP, &Rule::DIRECT, false).unwrap(),
            c.compile(&p, &Target::DESKTOP).unwrap(),
        ] {
            assert_eq!(
                image
                    .instructions()
                    .filter(|i| matches!(i, Instruction::Stage(_)))
                    .count(),
                1
            );
            assert_eq!(
                image
                    .instructions()
                    .filter(|i| matches!(i, Instruction::Fetch(_)))
                    .count(),
                2
            );
            let mut player = Player::new(image).unwrap();
            for tick in [0, 100, 100_000, 0].map(Tick) {
                for (i, actual) in player.render(tick).output.iter().enumerate() {
                    assert_eq!(
                        actual,
                        donder_reference::observe(&p, &[], tick, i).unwrap(),
                        "{i} {backwards}"
                    );
                }
            }
        }
    }
}

#[test]
fn parameter_captured_before_a_neighbor_read_uses_the_callers_pixel() {
    use donder_ir::{Domain, Type};
    let mut b = Builder::new(
        (0..3)
            .map(|local| Pixel {
                fixture: 1,
                local,
                strand: 0,
                along: local,
                position: [Number::ZERO; 3],
            })
            .collect(),
    )
    .unwrap();
    let d = Domain::signal();
    let i = b.binder(d.index_type()).unwrap();
    let parameter = b.binder(Type::Scalar(Kind::Float)).unwrap();
    let captured = b.add(Op::Var(parameter), []).unwrap();
    let here = b.add(Op::Observe(Observation::Fraction), []).unwrap();
    let color = b
        .add(Op::Prim(Primitive::Rgb), [captured, here, captured])
        .unwrap();
    let inner = b.add(Op::Tabulate(d, i), [color]).unwrap();
    let zero = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])
        .unwrap();
    let neighbor = b.add(Op::At, [inner, zero]).unwrap();
    let function = b.add(Op::Lambda(parameter), [neighbor]).unwrap();
    let result = b.add(Op::Apply, [function, here]).unwrap();
    let program = finish(b, result);
    let expected = Color([1., 0., 1.].map(Number::new));
    assert_eq!(
        donder_reference::observe(&program, &[], Tick(0), 2).unwrap(),
        expected
    );
    let mut compiler = Compiler::default();
    for image in [
        compiler
            .run(&program, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap(),
        compiler.compile(&program, &Target::DESKTOP).unwrap(),
    ] {
        assert_eq!(
            Player::new(image).unwrap().render(Tick(0)).output.get(2),
            Some(expected)
        );
    }
}

#[test]
fn product_ranges_are_row_major_and_empty_reads_are_lazy() {
    use donder_ir::{Domain, Type};
    for (end, scan) in [-1, 0, 2].into_iter().flat_map(|n| [(n, false), (n, true)]) {
        let mut b = builder();
        let int = |b: &mut Builder, n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let zero = int(&mut b, 0);
        let hi = int(&mut b, end);
        let two = int(&mut b, 2);
        let four = int(&mut b, 4);
        let ten = int(&mut b, 10);
        let d = Domain::Product(Box::new(Domain::Range), Box::new(Domain::Range));
        let a = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let i = b.binder(d.index_type()).unwrap();
        let av = b.add(Op::Var(a), []).unwrap();
        let pair = b.add(Op::Var(i), []).unwrap();
        let j = b.add(Op::Project(1), [pair]).unwrap();
        let shift = b.add(Op::Prim(Primitive::Mul), [av, ten]).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [shift, j]).unwrap();
        let folded = if scan {
            let states = b
                .add(Op::Scan(d.clone(), a, i), [zero, hi, two, four, zero, step])
                .unwrap();
            let three = int(&mut b, 3);
            b.add(Op::At, [states, three, ten]).unwrap()
        } else {
            b.add(Op::Fold(d.clone(), a, i), [zero, hi, two, four, zero, step])
                .unwrap()
        };
        let i = b.binder(d.index_type()).unwrap();
        let pair = b.add(Op::Var(i), []).unwrap();
        let j = b.add(Op::Project(1), [pair]).unwrap();
        let table = b.add(Op::Tabulate(d, i), [zero, hi, two, four, j]).unwrap();
        let outside = b.add(Op::Tuple, [four, four]).unwrap();
        let sample = b.add(Op::At, [table, outside, ten]).unwrap();
        let q = b.binder(Type::Query).unwrap();
        let field = b.add(Op::Tabulate(Domain::Queries, q), [sample]).unwrap();
        let query = b.add(Op::Observe(Observation::Query), []).unwrap();
        let sample = b.add(Op::At, [field, query]).unwrap();
        let text = b.add(Op::Literal(Literal::Text("ab".into())), []).unwrap();
        let length = b.add(Op::Observe(Observation::TextLength), [text]).unwrap();
        let channels =
            [folded, sample, length].map(|item| b.add(Op::Prim(Primitive::Float), [item]).unwrap());
        let rgb = b.add(Op::Prim(Primitive::Rgb), channels).unwrap();
        let p = finish(b, rgb);
        compare(&p);
        let expected = if end > 0 {
            [if scan { 232. } else { 2323. }, 3., 2.]
        } else {
            [0., 10., 2.]
        };
        assert_eq!(
            donder_reference::observe(&p, &[], Tick(0), 0).unwrap(),
            Color(expected.map(Number::new))
        );
    }
}

#[test]
fn one_static_body_two_argument_packs() {
    use donder_ir::Type;
    let mut b = builder();
    let x = b.binder(Type::Scalar(Kind::Float)).unwrap();
    let v = b.add(Op::Var(x), []).unwrap();
    let square = b.add(Op::Prim(Primitive::Mul), [v, v]).unwrap();
    let body = b.add(Op::Prim(Primitive::Add), [v, square]).unwrap();
    let helper = b.add(Op::Lambda(x), [body]).unwrap();
    let t = b.add(Op::Observe(Observation::Time), []).unwrap();
    let sine = b.add(Op::Prim(Primitive::Sin), [t]).unwrap();
    let cosine = b.add(Op::Prim(Primitive::Cos), [t]).unwrap();
    let a = b.add(Op::Apply, [helper, sine]).unwrap();
    let b1 = b.add(Op::Apply, [helper, cosine]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [a, b1, t]).unwrap();
    let p = finish(b, rgb);
    compare(&p);
    let mut c = Compiler::default();
    // Isolate the static-call rule. Sharing the strict arguments with lets
    // can make inlining cheaper in the full search tested by compare().
    let mut rules = Rule::DIRECT.to_vec();
    rules.extend([Rule::Procedure, Rule::Invoke]);
    let image = c.run(&p, Target::DESKTOP, &rules, false).unwrap();
    let ops: Vec<_> = image.instructions().collect();
    let mut player = Player::new(image).unwrap();
    for tick in [Tick(0), Tick(200_001)] {
        assert_eq!(
            player.render(tick).output.get(0),
            Some(donder_reference::observe(&p, &[], tick, 0).unwrap())
        );
    }
    assert_eq!(
        ops.iter()
            .filter(|i| matches!(i, Instruction::Function(_)))
            .count(),
        1,
        "{ops:?}"
    );
    assert_eq!(
        ops.iter()
            .filter(|i| matches!(i, Instruction::Call(..)))
            .count(),
        2
    );
    let direct = c.run(&p, Target::DESKTOP, &Rule::DIRECT, false).unwrap();
    assert!(
        !direct
            .instructions()
            .any(|i| matches!(i, Instruction::Call(..)))
    );
}

#[test]
fn changing_optional_and_enum_payloads_survive_loop_backedges() {
    use donder_ir::{Domain, Type};
    let ty = Type::Scalar(Kind::Int);
    for n in [0, 1, 2, 5] {
        let mut b = builder();
        let int = |b: &mut Builder, n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let zero = int(&mut b, 0);
        let fallback = int(&mut b, -1);
        let hi = int(&mut b, n);
        let tag = b.enumeration(vec![vec![], vec![ty.clone()]]).unwrap();
        let empty = b.add(Op::Variant(tag, 0), []).unwrap();
        let seed = b.add(Op::Skip(Type::Enum(tag)), []).unwrap();
        let state = b.binder(b.ty(seed).unwrap().clone()).unwrap();
        let i = b.binder(ty.clone()).unwrap();
        let iv = b.add(Op::Var(i), []).unwrap();
        let a = b.add(Op::Var(state), []).unwrap();
        let x = b.binder(Type::Enum(tag)).unwrap();
        let some = b.add(Op::Variant(tag, 1), [iv]).unwrap();
        let chosen = b.add(Op::CaseOpt(x), [a, some, empty]).unwrap();
        let step = b.add(Op::Keep, [chosen]).unwrap();
        let folded = b
            .add(Op::Fold(Domain::Range, state, i), [zero, hi, seed, step])
            .unwrap();
        let x = b.binder(Type::Enum(tag)).unwrap();
        let item = b.add(Op::Var(x), []).unwrap();
        let opt = b.add(Op::Payload(1), [item]).unwrap();
        let p = b.binder(Type::Product(vec![ty.clone()])).unwrap();
        let tuple = b.add(Op::Var(p), []).unwrap();
        let v = b.add(Op::Project(0), [tuple]).unwrap();
        let payload = b.add(Op::CaseOpt(p), [opt, hi, v]).unwrap();
        let answer = b.add(Op::CaseOpt(x), [folded, fallback, payload]).unwrap();
        let f = b.add(Op::Prim(Primitive::Float), [answer]).unwrap();
        let rgb = b.add(Op::Prim(Primitive::Rgb), [f, f, f]).unwrap();
        let p = finish(b, rgb);
        compare(&p);
        let expected = match n {
            0 => -1,
            1 => 0,
            _ => n,
        };
        assert_eq!(
            donder_reference::observe(&p, &[], Tick(0), 0).unwrap(),
            Color([Number::new(expected as f32); 3])
        );
    }
}

#[test]
fn pixel_domains_and_explicit_query_pairs_use_layout_identities() {
    use donder_ir::{Domain, Type};
    for (group, scan) in (0..4).flat_map(|g| [(g, false), (g, true)]) {
        let mut b = Builder::new(
            (0..17)
                .map(|i| Pixel {
                    fixture: i % 2,
                    local: i / 2,
                    strand: 0,
                    along: 0,
                    position: [Number::new(i as f32 + 1.); 3],
                })
                .collect(),
        )
        .unwrap();
        let domain = match group {
            0 => Domain::Layout,
            1 => Domain::Fixture,
            2 => Domain::Target(b.target(vec![vec![16, 12], vec![9]]).unwrap()),
            _ => Domain::Target(b.target(vec![]).unwrap()),
        };
        let d = Domain::signal();
        let x = b.add(Op::Observe(Observation::X), []).unwrap();
        let color = b.add(Op::Prim(Primitive::Rgb), [x, x, x]).unwrap();
        let j = b.binder(d.index_type()).unwrap();
        let field = b.add(Op::Tabulate(d.clone(), j), [color]).unwrap();
        let j = b.binder(d.index_type()).unwrap();
        let current = b.add(Op::Var(j), []).unwrap();
        let sample = b.add(Op::At, [field, current]).unwrap();
        let signal = b.add(Op::Tabulate(d, j), [sample]).unwrap();
        let q = b.add(Op::Observe(Observation::Query), []).unwrap();
        let i = b.binder(Type::Pixel).unwrap();
        let a = b.binder(Type::Scalar(Kind::Color)).unwrap();
        let pixel = b.add(Op::Var(i), []).unwrap();
        let pair = b.add(Op::Tuple, [q, pixel]).unwrap();
        let read = b.add(Op::At, [signal, pair]).unwrap();
        let previous = b.add(Op::Var(a), []).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [previous, read]).unwrap();
        let here = b.add(Op::Observe(Observation::Pixel), []).unwrap();
        let pair = b.add(Op::Tuple, [q, here]).unwrap();
        let seed = b.add(Op::At, [signal, pair]).unwrap();
        let sum = if scan {
            let black = b
                .add(
                    Op::Literal(Literal::Scalar(Scalar::Color(Color::BLACK))),
                    [],
                )
                .unwrap();
            let table = b.add(Op::Scan(domain, a, i), [black, step]).unwrap();
            let index = b.add(Op::Observe(Observation::Index), []).unwrap();
            b.add(Op::At, [table, index, seed]).unwrap()
        } else {
            b.add(Op::Fold(domain, a, i), [seed, step]).unwrap()
        };
        let p = finish(b, sum);
        let mut c = Compiler::default();
        for image in [
            c.run(&p, Target::DESKTOP, &Rule::DIRECT, false).unwrap(),
            c.compile(&p, &Target::DESKTOP).unwrap(),
        ] {
            let mut player = Player::new(image).unwrap();
            for (pixel, value) in player.render(Tick(0)).output.iter().enumerate() {
                assert_eq!(
                    value,
                    donder_reference::observe(&p, &[], Tick(0), pixel).unwrap()
                );
            }
        }
    }
}

#[test]
fn disabled_layer_keeps_the_retained_clock_and_missing_channels() {
    use donder_ir::{Clock, Domain, Scope, Show};
    let mut b = builder();
    let color = Color([Number::MISSING, Number::new(-0.0), Number::new(2.)]);
    let literal = b
        .add(Op::Literal(Literal::Scalar(Scalar::Color(color))), [])
        .unwrap();
    let d = Domain::signal();
    let i = b.binder(d.index_type()).unwrap();
    let field = b.add(Op::Tabulate(d, i), [literal]).unwrap();
    let id = b.clip_id();
    let target = b.target(vec![vec![0]]).unwrap();
    let clip = b
        .add(
            Op::Clip(
                id,
                target,
                Scope::WholeTarget,
                Clock::Timed {
                    start: Tick(5),
                    duration: Tick(5),
                },
            ),
            [field],
        )
        .unwrap();
    let off = b
        .add(Op::Literal(Literal::Scalar(Scalar::Bool(false))), [])
        .unwrap();
    let layer = b.add(Op::Layer, [off, clip]).unwrap();
    let root = b
        .add(
            Op::Show(Show {
                duration: Tick(20),
                rate: 100.try_into().unwrap(),
                outputs: vec![],
                routes: vec![],
                always: vec![],
                transitions: vec![],
            }),
            [layer, clip],
        )
        .unwrap();
    let p = b.finish(root).unwrap();
    let mut c = Compiler::default();
    let direct = c.run(&p, Target::DESKTOP, &Rule::DIRECT, false).unwrap();
    let optimized = c.compile(&p, &Target::DESKTOP).unwrap();
    let clocks = |image: &donder_machine::Executable<Vec<u8>>| {
        image
            .instructions()
            .filter(|i| matches!(i, Instruction::Active(..)))
            .count()
    };
    assert_eq!((clocks(&direct), clocks(&optimized)), (2, 1));
    for image in [direct, optimized] {
        let mut player = Player::new(image).unwrap();
        for t in [4, 5, 9, 10, 5].map(Tick) {
            assert_eq!(player.render(t).output.get(0), Some(Color::BLACK));
            assert_eq!(
                player.sample(0, t).unwrap().get(0),
                Some(if (5..10).contains(&t.0) {
                    color
                } else {
                    Color::BLACK
                })
            );
        }
    }
}

#[test]
fn classic_device_checks_match_reopened_desktop_images() {
    use donder_ir::{Domain, Show};
    use donder_machine::{DeviceLimit, Executable};
    for (outputs, rate, limit) in [
        (vec![600; 4], 158, None),
        (
            vec![600, 3],
            159,
            Some(DeviceLimit::Rate {
                requested: 159,
                maximum: 158,
            }),
        ),
        (vec![3; 5], 100, Some(DeviceLimit::Outputs { count: 5 })),
        (
            vec![3, 601],
            1,
            Some(DeviceLimit::Port {
                index: 1,
                bytes: 601,
            }),
        ),
        (
            vec![603],
            100,
            Some(DeviceLimit::Port {
                index: 0,
                bytes: 603,
            }),
        ),
        (vec![2], 100, Some(DeviceLimit::Port { index: 0, bytes: 2 })),
    ] {
        let mut b = builder();
        let d = Domain::signal();
        let i = b.binder(d.index_type()).unwrap();
        let lit = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Color(Color::BLACK))),
                [],
            )
            .unwrap();
        let field = b.add(Op::Tabulate(d, i), [lit]).unwrap();
        let root = b
            .add(
                Op::Show(Show {
                    duration: Tick(1000000),
                    rate: rate.try_into().unwrap(),
                    outputs,
                    routes: vec![],
                    always: vec![],
                    transitions: vec![],
                }),
                [field],
            )
            .unwrap();
        let p = b.finish(root).unwrap();
        let mut c = Compiler::default();
        let image = c.compile(&p, &Target::DESKTOP).unwrap();
        let opened = Executable::open(image.bytes()).unwrap();
        assert_eq!(opened.layout().check_classic().err(), limit);
        assert_eq!(
            c.compile(&p, &Target::ESP32).err(),
            limit.map(CompileError::Device)
        );
        assert_eq!(c.evidence().emissions, usize::from(limit.is_none()));
    }
    let (p, _) = constant(6000);
    let mut c = Compiler::default();
    let desktop = c.compile(&p, &Target::DESKTOP).unwrap();
    assert!(matches!(
        desktop.layout().check_classic(),
        Err(DeviceLimit::Memory { .. })
    ));
    assert!(matches!(
        c.compile(
            &p,
            &Target {
                region: u32::MAX,
                ..Target::ESP32
            }
        ),
        Err(CompileError::Capacity {
            available: 65536,
            ..
        })
    ));
    assert_eq!(c.evidence().emissions, 0);
}

#[test]
fn generated_choices_keep_the_selector_in_the_callers_scope() {
    use donder_ir::Domain;
    for n in [1, 2, 15, 16, 17] {
        for threshold in [0, 1, n / 2, n + 1] {
            for probe in [-1, 0, n / 2, n] {
                let mut b = Builder::new(
                    (0..n as u32)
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
                let index = b.add(Op::Observe(Observation::Index), []).unwrap();
                let pivot = b
                    .add(Op::Literal(Literal::Scalar(Scalar::Int(threshold))), [])
                    .unwrap();
                let at = b
                    .add(Op::Literal(Literal::Scalar(Scalar::Int(probe))), [])
                    .unwrap();
                let condition = b.add(Op::Prim(Primitive::Less), [index, pivot]).unwrap();
                let t = b.add(Op::Observe(Observation::Time), []).unwrap();
                let f = b.add(Op::Observe(Observation::Fraction), []).unwrap();
                let k = b
                    .add(
                        Op::Literal(Literal::Scalar(Scalar::Float(Number::MISSING))),
                        [],
                    )
                    .unwrap();
                let [a, z] = [[t, f, k], [k, t, f]].map(|rgb| {
                    let v = b.add(Op::Prim(Primitive::Rgb), rgb).unwrap();
                    let d = Domain::signal();
                    let x = b.binder(d.index_type()).unwrap();
                    b.add(Op::Tabulate(d, x), [v]).unwrap()
                });
                let choice = b.add(Op::If, [condition, a, z]).unwrap();
                let value = b.add(Op::At, [choice, at]).unwrap();
                let p = finish(b, value);
                let mut compiler = Compiler::default();
                let direct = compiler
                    .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
                    .unwrap();
                let optimized = compiler.compile(&p, &Target::DESKTOP).unwrap();
                let cold = Compiler::default().compile(&p, &Target::DESKTOP).unwrap();
                assert_eq!(optimized.bytes(), cold.bytes());
                for image in [direct, optimized] {
                    let mut player = Player::new(image).unwrap();
                    for tick in [0, 100001, 250000].map(Tick) {
                        for (pixel, value) in player.render(tick).output.iter().enumerate() {
                            assert_eq!(
                                value,
                                donder_reference::observe(&p, &[], tick, pixel).unwrap(),
                                "{n} {threshold} {probe} pixel {pixel}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn tuple_prefix_reads_clamp_including_the_seed() {
    use donder_ir::{Domain, Type};
    for (lo, hi) in [(-2, 4), (4, -2), (2, 2)] {
        let mut b = builder();
        let int = |b: &mut Builder, n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let lower = int(&mut b, lo);
        let upper = int(&mut b, hi);
        let initial = int(&mut b, 10);
        let zero = int(&mut b, 0);
        let seed = b.add(Op::Tuple, [initial, zero]).unwrap();
        let a = b.binder(b.ty(seed).unwrap().clone()).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let state = b.add(Op::Var(a), []).unwrap();
        let value = b.add(Op::Project(0), [state]).unwrap();
        let index = b.add(Op::Var(i), []).unwrap();
        let sum = b.add(Op::Prim(Primitive::Add), [value, index]).unwrap();
        let step = b.add(Op::Tuple, [sum, index]).unwrap();
        let table = b
            .add(Op::Scan(Domain::Range, a, i), [lower, upper, seed, step])
            .unwrap();
        let channels = [(-1, 0), (2, 1), (i32::MAX, 0)].map(|(n, j)| {
            let ordinal = int(&mut b, n);
            let sample = b.add(Op::At, [table, ordinal, seed]).unwrap();
            let projected = b.add(Op::Project(j), [sample]).unwrap();
            b.add(Op::Prim(Primitive::Float), [projected]).unwrap()
        });
        let rgb = b.add(Op::Prim(Primitive::Rgb), channels).unwrap();
        let p = finish(b, rgb);
        compare(&p);
        let mut c = Compiler::default();
        let image = c.compile(&p, &Target::DESKTOP).unwrap();
        assert_eq!(
            image
                .instructions()
                .filter(|i| matches!(i, Instruction::Stage(_)))
                .count(),
            1
        );
        let expected = if lo < hi {
            [10., -1., 13.]
        } else {
            [10., 0., 10.]
        };
        assert_eq!(
            Player::new(image).unwrap().render(Tick(0)).output.get(0),
            Some(Color(expected.map(Number::new)))
        );
    }
}

#[test]
fn dynamic_prefix_uses_the_union_of_pixel_demands_without_wrapping() {
    use donder_ir::{Domain, Type};
    for offset in [-5, i32::MAX - 2] {
        let mut b = Builder::new(
            (0..19)
                .map(|local| Pixel {
                    fixture: 0,
                    local,
                    position: [Number::ZERO; 3],
                    strand: 0,
                    along: 0,
                })
                .collect(),
        )
        .unwrap();
        let mut int = |n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let zero = int(0);
        let one = int(1);
        let start = int(offset);
        let top = int(if offset < 0 { 10 } else { i32::MAX });
        let t = b.add(Op::Observe(Observation::Frame), []).unwrap();
        let lo = b.add(Op::Prim(Primitive::Add), [start, t]).unwrap();
        let a = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let state = b.add(Op::Var(a), []).unwrap();
        let k = b.add(Op::Var(i), []).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [state, k]).unwrap();
        let table = b
            .add(Op::Scan(Domain::Range, a, i), [lo, top, zero, step])
            .unwrap();
        let x = b.add(Op::Observe(Observation::Index), []).unwrap();
        let next = b.add(Op::Prim(Primitive::Add), [x, one]).unwrap();
        let [r, g] = [x, next].map(|j| {
            let sum = b.add(Op::At, [table, j, zero]).unwrap();
            b.add(Op::Prim(Primitive::Float), [sum]).unwrap()
        });
        let rgb = b.add(Op::Prim(Primitive::Rgb), [r, g, r]).unwrap();
        let p = finish(b, rgb);
        let mut compiler = Compiler::default();
        for image in [
            compiler
                .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
                .unwrap(),
            compiler.compile(&p, &Target::DESKTOP).unwrap(),
        ] {
            assert_eq!(
                image
                    .instructions()
                    .filter(|i| matches!(i, Instruction::Stage(_)))
                    .count(),
                1
            );
            let mut player = Player::new(image).unwrap();
            for tick in [0, 100_000, 500_000, 0].map(Tick) {
                for (i, c) in player.render(tick).output.iter().enumerate() {
                    assert_eq!(
                        c,
                        donder_reference::observe(&p, &[], tick, i).unwrap(),
                        "{offset} {i}"
                    );
                }
            }
        }
    }
}

#[test]
fn coupled_field_state_at_signed_and_empty_coordinates() {
    use donder_ir::{Domain, Type};
    for (upper, coupled) in [-4, -3, 4]
        .into_iter()
        .flat_map(|n| [(n, true), (n, false)])
    {
        let mut b = builder();
        let mut int = |n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let lo = int(-3);
        let hi = int(upper);
        let zero = int(0);
        let n = int(4);
        let empty = int(99);
        let j = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let coordinate = b.add(Op::Var(j), []).unwrap();
        let seed = b
            .add(Op::Tabulate(Domain::Range, j), [lo, hi, coordinate])
            .unwrap();
        let a = b.binder(b.ty(seed).unwrap().clone()).unwrap();
        let prev = b.add(Op::Var(a), []).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let counter = b.add(Op::Var(i), []).unwrap();
        let x = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let index = b.add(Op::Var(x), []).unwrap();
        let old = b.add(Op::At, [prev, index, empty]).unwrap();
        let old = if coupled {
            let neighbor = b.add(Op::At, [prev, lo, empty]).unwrap();
            b.add(Op::Prim(Primitive::Add), [old, neighbor]).unwrap()
        } else {
            old
        };
        let sum = b.add(Op::Prim(Primitive::Add), [old, counter]).unwrap();
        let step = b
            .add(Op::Tabulate(Domain::Range, x), [lo, hi, sum])
            .unwrap();
        let result = b
            .add(Op::Fold(Domain::Range, a, i), [zero, n, seed, step])
            .unwrap();
        let rgb = [lo, zero, empty].map(|index| {
            let v = b.add(Op::At, [result, index, empty]).unwrap();
            b.add(Op::Prim(Primitive::Float), [v]).unwrap()
        });
        let color = b.add(Op::Prim(Primitive::Rgb), rgb).unwrap();
        let p = finish(b, color);
        compare(&p);
        // The low cell evolves as -3, -6, -11, -20, -37.
        // The other cells keep their initial difference from it.
        let expected = match (upper > -3, coupled) {
            (false, _) => [99.; 3],
            (true, true) => [-37., -34., -31.],
            (true, false) => [3., 6., 9.],
        };
        let image = Compiler::default().compile(&p, &Target::DESKTOP).unwrap();
        assert_eq!(
            Player::new(image).unwrap().render(Tick(0)).output.get(0),
            Some(Color(expected.map(Number::new)))
        );
    }
}

#[test]
fn spatial_tabulation_guards_membership_in_the_reader_query() {
    use donder_ir::{Domain, Type};
    let mut b = Builder::new(
        (0..17)
            .map(|i| Pixel {
                fixture: i % 2,
                local: i / 2,
                position: [Number::ZERO; 3],
                strand: 0,
                along: 0,
            })
            .collect(),
    )
    .unwrap();
    let target = b.target(vec![vec![5, 11], vec![4]]).unwrap();
    let zero = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])
        .unwrap();
    let one = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(1))), [])
        .unwrap();
    let [r, g] = [Domain::Fixture, Domain::Target(target)].map(|domain| {
        let x = b.binder(Type::Pixel).unwrap();
        let f = b.add(Op::Tabulate(domain, x), [one]).unwrap();
        let a = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let p = b.binder(Type::Pixel).unwrap();
        let index = b.add(Op::Var(p), []).unwrap();
        let old = b.add(Op::Var(a), []).unwrap();
        let v = b.add(Op::At, [f, index, zero]).unwrap();
        let sum = b.add(Op::Prim(Primitive::Add), [old, v]).unwrap();
        let count = b.add(Op::Fold(Domain::Layout, a, p), [zero, sum]).unwrap();
        b.add(Op::Prim(Primitive::Float), [count]).unwrap()
    });
    let rgb = b.add(Op::Prim(Primitive::Rgb), [r, g, r]).unwrap();
    let p = finish(b, rgb);
    let mut compiler = Compiler::default();
    for image in [
        compiler
            .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap(),
        compiler.compile(&p, &Target::DESKTOP).unwrap(),
    ] {
        let mut player = Player::new(image).unwrap();
        for (i, c) in player.render(Tick(0)).output.iter().enumerate() {
            let n = if i % 2 == 0 { 9. } else { 8. };
            assert_eq!(c, Color([n, 3., n].map(Number::new)));
            assert_eq!(c, donder_reference::observe(&p, &[], Tick(0), i).unwrap());
        }
    }
}

#[test]
fn a_shared_map_competes_with_inlining_even_at_the_signed_boundary() {
    use donder_ir::{Domain, Type};
    let mut b = Builder::new(
        (0..65)
            .map(|local| Pixel {
                fixture: 0,
                local,
                position: [Number::ZERO; 3],
                strand: 0,
                along: 0,
            })
            .collect(),
    )
    .unwrap();
    let mut int = |n| {
        b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
            .unwrap()
    };
    let lo = int(i32::MIN);
    let hi = int(i32::MIN + 4);
    let far = int(i32::MAX);
    let index = b.binder(Type::Scalar(Kind::Int)).unwrap();
    let i = b.add(Op::Var(index), []).unwrap();
    let i = b.add(Op::Prim(Primitive::Sub), [i, lo]).unwrap();
    let x = b.add(Op::Prim(Primitive::Float), [i]).unwrap();
    let v = b.add(Op::Prim(Primitive::Sin), [x]).unwrap();
    let field = b
        .add(Op::Tabulate(Domain::Range, index), [lo, hi, v])
        .unwrap();
    let pixel = b.add(Op::Observe(Observation::Index), []).unwrap();
    let j = b.add(Op::Prim(Primitive::Add), [pixel, lo]).unwrap();
    let empty = b.add(Op::Observe(Observation::Time), []).unwrap();
    let rgb = [lo, j, far].map(|k| b.add(Op::At, [field, k, empty]).unwrap());
    let rgb = b.add(Op::Prim(Primitive::Rgb), rgb).unwrap();
    let p = finish(b, rgb);
    let mut c = Compiler::default();
    let mut rules = Rule::DIRECT.to_vec();
    rules.push(Rule::Map(Width::Sixteen));
    let inline = c.run(&p, Target::DESKTOP, &rules, true).unwrap();
    assert!(
        !inline
            .instructions()
            .any(|i| matches!(i, Instruction::Stage(_)))
    );
    let unshared = c.evidence().work;
    let shared = c.compile(&p, &Target::DESKTOP).unwrap();
    assert!(c.evidence().work < unshared);
    assert_eq!(
        shared
            .instructions()
            .filter(|i| matches!(i, Instruction::Stage(_)))
            .count(),
        1
    );
    assert_eq!(
        shared
            .instructions()
            .filter(|i| matches!(i, Instruction::Fetch(_)))
            .count(),
        3
    );
    for image in [inline, shared] {
        let mut player = Player::new(image).unwrap();
        for (i, actual) in player.render(Tick(0)).output.iter().enumerate() {
            assert_eq!(
                actual,
                donder_reference::observe(&p, &[], Tick(0), i).unwrap()
            );
        }
    }
}

#[test]
fn scale_cancellation_respects_transitive_shared_keys_and_missing_divisors() {
    for (k, key) in [
        (3., false),
        (3., true),
        (0., false),
        (-0., false),
        (f32::NAN, false),
    ] {
        let mut b = builder();
        let t = b.add(Op::Observe(Observation::Time), []).unwrap();
        let factor = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Float(Number::new(k)))),
                [],
            )
            .unwrap();
        let scaled = b.add(Op::Prim(Primitive::Mul), [t, factor]).unwrap();
        let value = b.add(Op::Prim(Primitive::Div), [scaled, factor]).unwrap();
        let nested = b.add(Op::Prim(Primitive::Neg), [value]).unwrap();
        let last = if key {
            b.add(Op::Prim(Primitive::Rand), [nested]).unwrap()
        } else {
            nested
        };
        let color = b.add(Op::Prim(Primitive::Rgb), [value, t, last]).unwrap();
        let p = finish(b, color);
        let mut c = Compiler::default();
        let image = c.compile(&p, &Target::DESKTOP).unwrap();
        let legal = k.is_finite() && k != 0. && !key;
        assert_eq!(
            c.evidence()
                .equalities
                .iter()
                .any(|(_, name)| *name == "cancel-nonzero-scale"),
            legal
        );
        let mut player = Player::new(image).unwrap();
        for tick in [0, 11, 24691, 777777].map(Tick) {
            let observed = player.render(tick).output.get(0).unwrap();
            if legal {
                let seconds = tick.seconds();
                assert_eq!(
                    observed,
                    Color([seconds, seconds, -seconds].map(Number::new))
                );
            } else {
                assert_eq!(
                    observed,
                    donder_reference::observe(&p, &[], tick, 0).unwrap()
                );
            }
        }
    }
}

#[test]
fn carried_resources_and_text_keep_their_identity() {
    use donder_ir::{Action, Control, Domain, Edge, Event, ResourceKind, Show, Transition, Type};
    let mut b = builder();
    let left = b.resource(ResourceKind::Marks);
    let right = b.resource(ResourceKind::Marks);
    let l = b.add(Op::Literal(Literal::Resource(left)), []).unwrap();
    let r = b.add(Op::Literal(Literal::Resource(right)), []).unwrap();
    let short = b.add(Op::Literal(Literal::Text("x".into())), []).unwrap();
    let long = b
        .add(Op::Literal(Literal::Text("a\u{1F384}b".into())), [])
        .unwrap();
    let start = b.add(Op::Tuple, [l, short]).unwrap();
    let alternate = b.add(Op::Tuple, [r, long]).unwrap();
    let a = b.binder(b.ty(start).unwrap().clone()).unwrap();
    let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
    let state = b.add(Op::Var(a), []).unwrap();
    let index = b.add(Op::Var(i), []).unwrap();
    let lo = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])
        .unwrap();
    let hi = b.add(Op::Observe(Observation::Frame), []).unwrap();
    let first = b.add(Op::Prim(Primitive::Equal), [index, lo]).unwrap();
    let step = b.add(Op::If, [first, alternate, state]).unwrap();
    let result = b
        .add(Op::Fold(Domain::Range, a, i), [lo, hi, start, step])
        .unwrap();
    let marks = b.add(Op::Project(0), [result]).unwrap();
    let text = b.add(Op::Project(1), [result]).unwrap();
    let count = b.add(Op::Observe(Observation::MarkCount), [marks]).unwrap();
    let at = b
        .add(Op::Observe(Observation::MarkAt), [marks, lo])
        .unwrap();
    let len = b.add(Op::Observe(Observation::TextLength), [text]).unwrap();
    let [n, k] = [count, len].map(|v| b.add(Op::Prim(Primitive::Float), [v]).unwrap());
    let color = b.add(Op::Prim(Primitive::Rgb), [n, k, at]).unwrap();
    let d = Domain::signal();
    let x = b.binder(d.index_type()).unwrap();
    let output = b.add(Op::Tabulate(d, x), [color]).unwrap();
    let show = Show {
        duration: Tick(1000000),
        rate: 100.try_into().unwrap(),
        outputs: vec![],
        routes: vec![],
        always: vec![],
        transitions: vec![Transition {
            edge: Edge::Press,
            control: Control(2),
            actions: vec![Action::Mark(right)],
        }],
    };
    let root = b.add(Op::Show(show), [output]).unwrap();
    let p = b.finish(root).unwrap();
    let mut c = Compiler::default();
    let history = [Event {
        tick: Tick(0),
        control: Control(2),
        edge: Edge::Press,
        note: None,
        value: Number::new(1.),
    }];
    for image in [
        c.run(&p, Target::DESKTOP, &Rule::DIRECT, false).unwrap(),
        c.compile(&p, &Target::DESKTOP).unwrap(),
    ] {
        let mut player = Player::new(image).unwrap();
        player
            .apply(donder_runtime::Event {
                tick: Tick(0),
                control: 2,
                edge: donder_runtime::Edge::Press,
                note: None,
                value: Number::new(1.),
            })
            .unwrap();
        for t in [0, 10000, 50000, 0].map(Tick) {
            let observed = player.render(t).output.get(0).unwrap();
            assert_eq!(
                observed,
                donder_reference::observe(&p, &history, t, 0).unwrap()
            );
            assert_eq!(
                observed,
                if t.0 == 0 {
                    Color([Number::ZERO, Number::new(1.), Number::MISSING])
                } else {
                    Color([1., 3., 0.].map(Number::new))
                }
            );
        }
    }
}

#[test]
fn a_runtime_prefix_without_a_small_upper_bound_shares_one_cell() {
    use donder_ir::{Domain, Type};
    for start in [0, 2, -3] {
        let mut b = builder();
        let mut int = |n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let lo = int(start);
        let seed = int(10);
        let last = int(i32::MAX);
        let upper = b.add(Op::Observe(Observation::Frame), []).unwrap();
        let a = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let old = b.add(Op::Var(a), []).unwrap();
        let j = b.add(Op::Var(i), []).unwrap();
        let sum = b.add(Op::Prim(Primitive::Add), [old, j]).unwrap();
        let states = b
            .add(Op::Scan(Domain::Range, a, i), [lo, upper, seed, sum])
            .unwrap();
        let read = b.add(Op::At, [states, last, seed]).unwrap();
        let n = b.add(Op::Prim(Primitive::Float), [read]).unwrap();
        let color = b.add(Op::Prim(Primitive::Rgb), [n, n, n]).unwrap();
        let p = finish(b, color);
        compare(&p);
        let mut c = Compiler::default();
        let image = c.compile(&p, &Target::DESKTOP).unwrap();
        assert!(
            c.evidence()
                .equalities
                .iter()
                .any(|(_, name)| *name == "single-demand-scan")
        );
        assert!(image.layout().workspace_bytes() < 1024);
    }
}

#[test]
fn arbitrary_previous_row_reads_and_capacity() -> Result<(), donder_ir::Error> {
    use donder_ir::{Domain, Show, Type};
    for (upper, tuple, scan) in [
        (Some(16), false, false),
        (Some(i32::MAX), false, false),
        (None, false, false),
        (Some(16), true, false),
        (Some(16), true, true),
        (Some(16), false, true),
    ] {
        let mut b = Builder::new(
            (0..4)
                .map(|local| Pixel {
                    local,
                    fixture: 0,
                    along: local,
                    strand: 0,
                    position: [Number::ZERO; 3],
                })
                .collect(),
        )?;
        let x = b.binder(Type::Scalar(Kind::Int))?;
        let xv = b.add(Op::Var(x), [])?;
        let zero = b.add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])?;
        let one = b.add(Op::Literal(Literal::Scalar(Scalar::Int(1))), [])?;
        let end = match upper {
            Some(n) => b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])?,
            None => b.add(Op::Observe(Observation::Index), [])?,
        };
        let seed = b.add(Op::Tabulate(Domain::Range, x), [zero, end, xv])?;
        let seed = if tuple {
            b.add(Op::Tuple, [seed, zero])?
        } else {
            seed
        };
        let a = b.binder(b.ty(seed)?.clone())?;
        let i = b.binder(Type::Scalar(Kind::Int))?;
        let value = b.binder(Type::Scalar(Kind::Int))?;
        let f = b.add(Op::Var(a), [])?;
        let (f, index) = if tuple {
            (b.add(Op::Project(0), [f])?, b.add(Op::Project(1), [f])?)
        } else {
            (f, b.add(Op::Var(i), [])?)
        };

        let v = b.add(Op::Var(value), [])?;
        let call = b.add(Op::At, [f, v, zero])?;
        let twice = b.add(Op::At, [f, call, zero])?;
        let plus = b.add(Op::Prim(Primitive::Add), [twice, index])?;
        let body = b.add(Op::Prim(Primitive::Add), [plus, one])?;
        let step = b.add(Op::Tabulate(Domain::Range, value), [zero, end, body])?;
        let n = b.add(Op::Observe(Observation::Index), [])?;
        let step = if tuple {
            let next = b.add(Op::Prim(Primitive::Add), [index, one])?;
            b.add(Op::Tuple, [step, next])?
        } else {
            step
        };
        let fold = if scan {
            let three = b.add(Op::Literal(Literal::Scalar(Scalar::Int(3))), [])?;
            let table = b.add(Op::Scan(Domain::Range, a, i), [zero, three, seed, step])?;
            b.add(Op::At, [table, n, seed])?
        } else {
            b.add(Op::Fold(Domain::Range, a, i), [zero, n, seed, step])?
        };
        let fold = if tuple {
            b.add(Op::Project(0), [fold])?
        } else {
            fold
        };
        let result = b.add(Op::At, [fold, zero, zero])?;
        let r = b.add(Op::Prim(Primitive::Float), [result])?;
        let rgb = b.add(Op::Prim(Primitive::Rgb), [r, r, r])?;
        let d = Domain::signal();
        let point = b.binder(d.index_type())?;
        let out = b.add(Op::Tabulate(d, point), [rgb])?;
        let root = b.add(
            Op::Show(Show {
                duration: Tick(1000000),
                rate: 100.try_into().unwrap(),
                outputs: vec![],
                routes: vec![],
                always: vec![],
                transitions: vec![],
            }),
            [out],
        )?;
        let program = b.finish(root)?;
        let values: Vec<_> = (0..4)
            .map(|pixel| {
                donder_reference::observe(&program, &[], Tick(0), pixel)
                    .unwrap()
                    .0[0]
                    .get()
                    .unwrap()
            })
            .collect();

        assert_eq!(values, [0., 1., 4., if upper.is_none() { 8. } else { 11. }]);
        let mut c = Compiler::default();
        for result in [
            c.run(&program, Target::DESKTOP, &Rule::DIRECT, false),
            c.compile(&program, &Target::DESKTOP),
        ] {
            if upper != Some(i32::MAX) {
                let image = result.unwrap();
                assert!(
                    image
                        .instructions()
                        .any(|i| matches!(i, Instruction::Element(..)))
                );
                let mut player = Player::new(image).unwrap();
                assert_eq!(
                    values,
                    player
                        .render(Tick(0))
                        .output
                        .iter()
                        .map(|color| color.0[0].get().unwrap())
                        .collect::<Vec<_>>()
                );
            } else {
                let e = result.err().unwrap();
                let cause = match e {
                    CompileError::SearchExhausted { rejection, .. } => *rejection,
                    other => other,
                };
                assert!(
                    matches!(
                        cause,
                        CompileError::RowCapacity {
                            row_bytes: 8_589_934_588,
                            ..
                        }
                    ),
                    "{cause:?}"
                );
            }
        }
        if upper == Some(i32::MAX) {
            assert_eq!(c.evidence().emissions, 0);
        }
    }
    Ok(())
}

#[test]
fn a_mixed_argument_selects_the_signal_before_a_query_switch() {
    use donder_ir::Domain;
    let mut b = Builder::new(
        (0..3)
            .map(|local| Pixel {
                fixture: 0,
                local,
                position: [Number::ZERO; 3],
                strand: 0,
                along: 0,
            })
            .collect(),
    )
    .unwrap();
    let zero = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])
        .unwrap();
    let here = b.add(Op::Observe(Observation::Fraction), []).unwrap();
    let index = b.add(Op::Observe(Observation::Index), []).unwrap();
    let first = b.add(Op::Prim(Primitive::Equal), [index, zero]).unwrap();
    let d = Domain::signal();
    let [left, right] = [0., 1.].map(|red| {
        let v = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Float(Number::new(red)))),
                [],
            )
            .unwrap();
        let color = b.add(Op::Prim(Primitive::Rgb), [v, here, here]).unwrap();
        let x = b.binder(d.index_type()).unwrap();
        b.add(Op::Tabulate(d.clone(), x), [color]).unwrap()
    });
    let selected = b.add(Op::If, [first, left, right]).unwrap();
    let args = b.add(Op::Tuple, [selected, here]).unwrap();
    let x = b.binder(b.ty(args).unwrap().clone()).unwrap();
    let v = b.add(Op::Var(x), []).unwrap();
    let field = b.add(Op::Project(0), [v]).unwrap();
    let captured = b.add(Op::Project(1), [v]).unwrap();
    let read = b.add(Op::At, [field, zero]).unwrap();
    let red = b.add(Op::Prim(Primitive::Red), [read]).unwrap();
    let color = b
        .add(Op::Prim(Primitive::Rgb), [red, captured, here])
        .unwrap();
    let j = b.binder(d.index_type()).unwrap();
    let next = b.add(Op::Tabulate(d, j), [color]).unwrap();
    let body = b.add(Op::At, [next, zero]).unwrap();
    let function = b.add(Op::Lambda(x), [body]).unwrap();
    let result = b.add(Op::Apply, [function, args]).unwrap();
    let p = finish(b, result);
    let mut c = Compiler::default();
    for image in [
        c.run(&p, Target::DESKTOP, &Rule::DIRECT, false).unwrap(),
        c.compile(&p, &Target::DESKTOP).unwrap(),
    ] {
        let mut player = Player::new(image).unwrap();
        for (i, output) in player.render(Tick(1)).output.iter().enumerate() {
            assert_eq!(
                output,
                donder_reference::observe(&p, &[], Tick(1), i).unwrap()
            );
            assert_eq!(
                output,
                Color([if i == 0 { 0. } else { 1. }, i as f32 / 2., 0.].map(Number::new))
            );
        }
    }
}

#[test]
fn explicit_pixel_reads_restore_caller_after_product_results() {
    use donder_ir::{Domain, Type};
    let mut b = Builder::new(
        (0..19)
            .map(|local| Pixel {
                fixture: 0,
                local,
                position: [Number::new(local as f32); 3],
                strand: 0,
                along: 0,
            })
            .collect(),
    )
    .unwrap();
    let d = Domain::signal();
    let j = b.binder(d.index_type()).unwrap();
    let x = b.add(Op::Observe(Observation::X), []).unwrap();
    let index = b.add(Op::Var(j), []).unwrap();
    let tup = b.add(Op::Tuple, [index, x, x]).unwrap();
    let field = b.add(Op::Tabulate(d, j), [tup]).unwrap();
    let i = b.binder(Type::Pixel).unwrap();
    let a = b.binder(Type::Scalar(Kind::Float)).unwrap();
    let pixel = b.add(Op::Var(i), []).unwrap();
    let query = b.add(Op::Observe(Observation::Query), []).unwrap();
    let pair = b.add(Op::Tuple, [query, pixel]).unwrap();
    let read = b.add(Op::At, [field, pair]).unwrap();
    let last = b.add(Op::Project(2), [read]).unwrap();
    let sum = b.add(Op::Fold(Domain::Layout, a, i), [x, last]).unwrap();
    let out = b.add(Op::Prim(Primitive::Rgb), [sum, x, sum]).unwrap();
    let p = finish(b, out);
    compare(&p);
    let mut compiler = Compiler::default();
    let image = compiler.compile(&p, &Target::DESKTOP).unwrap();
    assert!(image.instructions().any(|i| i == Instruction::Restore(3)));
    for (i, color) in Player::new(image)
        .unwrap()
        .render(Tick(1))
        .output
        .iter()
        .enumerate()
    {
        assert_eq!(
            color,
            donder_reference::observe(&p, &[], Tick(1), i as _).unwrap()
        );
    }
}

#[test]
fn absent_seed_can_acquire_a_row_inside_a_variant() {
    use donder_ir::{Domain, Type};
    for n in [0, 1, 4, 7] {
        let mut b = builder();
        let int = |b: &mut Builder, n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let zero = int(&mut b, 0);
        let hi = int(&mut b, n);
        let end = int(&mut b, 4);
        let ty = Type::Scalar(Kind::Int);
        let item = Type::Field(Domain::Range, Box::new(ty.clone()));
        let tag = b.enumeration(vec![vec![], vec![item.clone()]]).unwrap();
        let seed = b.add(Op::Skip(Type::Enum(tag)), []).unwrap();
        let a = b.binder(b.ty(seed).unwrap().clone()).unwrap();
        let i = b.binder(ty.clone()).unwrap();
        let j = b.binder(ty.clone()).unwrap();
        let iv = b.add(Op::Var(i), []).unwrap();
        let jv = b.add(Op::Var(j), []).unwrap();
        let sum = b.add(Op::Prim(Primitive::Add), [iv, jv]).unwrap();
        let row = b
            .add(Op::Tabulate(Domain::Range, j), [zero, end, sum])
            .unwrap();
        let some = b.add(Op::Variant(tag, 1), [row]).unwrap();
        let step = b.add(Op::Keep, [some]).unwrap();
        let folded = b
            .add(Op::Fold(Domain::Range, a, i), [zero, hi, seed, step])
            .unwrap();
        let x = b.binder(Type::Enum(tag)).unwrap();
        let v = b.add(Op::Var(x), []).unwrap();
        let opt = b.add(Op::Payload(1), [v]).unwrap();
        let p = b.binder(Type::Product(vec![item])).unwrap();
        let payload = b.add(Op::Var(p), []).unwrap();
        let field = b.add(Op::Project(0), [payload]).unwrap();
        let read = b.add(Op::At, [field, hi, zero]).unwrap();
        let value = b.add(Op::CaseOpt(p), [opt, zero, read]).unwrap();
        let result = b.add(Op::CaseOpt(x), [folded, zero, value]).unwrap();
        let f = b.add(Op::Prim(Primitive::Float), [result]).unwrap();
        let rgb = b.add(Op::Prim(Primitive::Rgb), [f, f, f]).unwrap();
        let p = finish(b, rgb);
        compare(&p);
        assert_eq!(
            donder_reference::observe(&p, &[], Tick(0), 0).unwrap(),
            Color([Number::new((if n == 0 { 0 } else { n - 1 + n.min(3) }) as f32); 3])
        );
    }
}

#[test]
fn nested_prefix_reads_preserve_stage_order_and_pixel_scope() {
    use donder_ir::{Domain, Type};
    use donder_machine::Span;
    for varying in [false, true] {
        let mut b = Builder::new(
            (0..19)
                .map(|local| Pixel {
                    fixture: 0,
                    local,
                    position: [Number::ZERO; 3],
                    strand: 0,
                    along: 0,
                })
                .collect(),
        )
        .unwrap();
        let int = |b: &mut Builder, n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let zero = int(&mut b, 0);
        let hi = int(&mut b, 6);
        let first = int(&mut b, 1);
        let ix = b.add(Op::Observe(Observation::Index), []).unwrap();
        let ty = Type::Scalar(Kind::Int);
        let a = b.binder(ty.clone()).unwrap();
        let i = b.binder(ty.clone()).unwrap();
        let old = b.add(Op::Var(a), []).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [old, first]).unwrap();
        let inner = b
            .add(Op::Scan(Domain::Range, a, i), [zero, hi, first, step])
            .unwrap();
        let a = b.binder(ty.clone()).unwrap();
        let i = b.binder(ty.clone()).unwrap();
        let old = b.add(Op::Var(a), []).unwrap();
        let j = b.add(Op::Var(i), []).unwrap();
        let delta = b.add(Op::At, [inner, j, zero]).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [old, delta]).unwrap();
        let seed = if varying { ix } else { zero };
        let outer = b
            .add(Op::Scan(Domain::Range, a, i), [zero, hi, seed, step])
            .unwrap();
        let here = b.add(Op::At, [outer, ix, zero]).unwrap();
        let last = b.add(Op::At, [outer, hi, zero]).unwrap();
        let x = b.add(Op::Prim(Primitive::Float), [here]).unwrap();
        let y = b.add(Op::Prim(Primitive::Float), [last]).unwrap();
        let rgb = b.add(Op::Prim(Primitive::Rgb), [x, y, y]).unwrap();
        let p = finish(b, rgb);
        compare(&p);
        let image = Compiler::default().compile(&p, &Target::DESKTOP).unwrap();
        let plans = image
            .instructions()
            .filter_map(|op| {
                if let Instruction::Stage(s) = op {
                    Some(s.span)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let fixed = Span::Fixed { lo: 0, hi: 6 };
        assert_eq!(
            plans,
            [
                fixed,
                if varying {
                    Span::Pixels { lo: 0, hi: 6 }
                } else {
                    fixed
                }
            ]
        );
        for (i, c) in Player::new(image)
            .unwrap()
            .render(Tick(0))
            .output
            .iter()
            .enumerate()
        {
            assert_eq!(
                c,
                donder_reference::observe(&p, &[], Tick(0), i as _).unwrap()
            );
        }
    }
}

#[test]
fn signal_recurrence_uses_complete_previous_frame_per_iteration() {
    use donder_ir::{Domain, Show, Type};
    for direct in [true, false] {
        let mut b = Builder::new(
            (0..19)
                .map(|local| Pixel {
                    fixture: 0,
                    local,
                    position: [Number::new(1.0 + local as f32); 3],
                    strand: 0,
                    along: 0,
                })
                .collect(),
        )
        .unwrap();
        let int = |b: &mut Builder, n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        };
        let zero = int(&mut b, 0);
        let hi = int(&mut b, 3);
        let one = int(&mut b, 1);
        let x = b.add(Op::Observe(Observation::X), []).unwrap();
        let color = b.add(Op::Prim(Primitive::Rgb), [x, x, x]).unwrap();
        let d = Domain::signal();
        let j = b.binder(d.index_type()).unwrap();
        let seed = b.add(Op::Tabulate(d.clone(), j), [color]).unwrap();
        let a = b.binder(Type::signal()).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let old = b.add(Op::Var(a), []).unwrap();
        let ix = b.add(Op::Observe(Observation::Index), []).unwrap();
        let left = b.add(Op::Prim(Primitive::Sub), [ix, one]).unwrap();
        let shift = b.add(Op::At, [old, left]).unwrap();
        let j = b.binder(d.index_type()).unwrap();
        let step = b.add(Op::Tabulate(d.clone(), j), [shift]).unwrap();
        let signal = b
            .add(Op::Fold(Domain::Range, a, i), [zero, hi, seed, step])
            .unwrap();
        let p = if direct {
            let show = Show {
                duration: Tick(1000),
                rate: 100.try_into().unwrap(),
                outputs: vec![],
                routes: vec![],
                always: vec![],
                transitions: vec![],
            };
            let root = b.add(Op::Show(show), [signal]).unwrap();
            b.finish(root).unwrap()
        } else {
            let result = b.add(Op::At, [signal, left]).unwrap();
            finish(b, result)
        };
        let image = Compiler::default()
            .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap();
        for (i, c) in Player::new(image)
            .unwrap()
            .render(Tick(0))
            .output
            .iter()
            .enumerate()
        {
            assert_eq!(
                c,
                donder_reference::observe(&p, &[], Tick(0), i as _).unwrap()
            );
            assert_eq!(
                c,
                Color([Number::new((i + 1).saturating_sub(if direct { 3 } else { 4 }) as f32); 3])
            );
        }
    }
}

#[test]
fn product_scan_uses_physical_order_for_each_axis() -> Result<(), donder_ir::Error> {
    use donder_ir::{Domain, Type};
    for mode in 0..4 {
        let mut b = Builder::new(
            (0..7)
                .map(|i| Pixel {
                    fixture: i % 2,
                    local: i / 2,
                    position: [Number::new((i + 1) as f32); 3],
                    strand: 0,
                    along: i / 2,
                })
                .collect(),
        )?;
        let int = |b: &mut Builder, n| b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), []);
        let zero = int(&mut b, 0)?;
        let two = int(&mut b, 2)?;
        let axis = match mode {
            0 => Domain::Layout,
            1 => Domain::Fixture,
            2 => Domain::Target(b.target(vec![vec![6, 2], vec![3]])?),
            _ => Domain::Target(b.target(vec![])?),
        };
        let domain = Domain::Product(Box::new(Domain::Range), Box::new(axis));
        let i = b.binder(domain.index_type())?;
        let a = b.binder(Type::Scalar(Kind::Float))?;
        let point = b.add(Op::Var(i), [])?;
        let pixel = b.add(Op::Project(1), [point])?;
        let q = b.add(Op::Observe(Observation::Query), [])?;
        let pair = b.add(Op::Tuple, [q, pixel])?;
        let d = Domain::signal();
        let j = b.binder(d.index_type())?;
        let x = b.add(Op::Observe(Observation::X), [])?;
        let signal = b.add(Op::Tabulate(d, j), [x])?;
        let value = b.add(Op::At, [signal, pair])?;
        let prev = b.add(Op::Var(a), [])?;
        let step = b.add(Op::Prim(Primitive::Add), [prev, value])?;
        let table = b.add(Op::Scan(domain, a, i), [zero, two, x, step])?;
        let local = b.add(Op::Observe(Observation::Index), [])?;
        let index = b.add(Op::Prim(Primitive::Add), [local, two])?;
        let sum = b.add(Op::At, [table, index, x])?;
        let rgb = b.add(Op::Prim(Primitive::Rgb), [x, sum, sum])?;
        let program = finish(b, rgb);
        compare(&program);
        let image = Compiler::default()
            .compile(&program, &Target::DESKTOP)
            .unwrap();
        for (i, c) in Player::new(image)
            .unwrap()
            .render(Tick(0))
            .output
            .iter()
            .enumerate()
        {
            assert_eq!(
                c,
                donder_reference::observe(&program, &[], Tick(0), i).unwrap()
            );
        }
    }
    Ok(())
}
