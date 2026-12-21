use donder_ir::{
    Action, Builder, Clock, Control, Domain, Edge, Error, Event, ExprId, Length, Literal,
    Observation, Op, Pixel, ResourceKind, Route, Scope, Show, Transition, Type,
};
use donder_reference::{observe, scalar};
use donder_values::{Color, Kind, Number, Primitive, Scalar, Tick};

const INT: Type = Type::Scalar(Kind::Int);
fn builder() -> Builder {
    Builder::new(
        (0..3)
            .map(|local| Pixel {
                fixture: 12,
                local,
                position: [Number::ZERO; 3],
                strand: 0,
                along: local,
            })
            .collect(),
    )
    .unwrap()
}
fn literal(b: &mut Builder, v: Scalar) -> ExprId {
    b.add(Op::Literal(Literal::Scalar(v)), []).unwrap()
}
fn int(b: &mut Builder, i: i32) -> ExprId {
    literal(b, Scalar::Int(i))
}
fn results(b: Builder, roots: &[ExprId]) -> Vec<Scalar> {
    let defs = b.definitions(roots.to_vec()).unwrap();
    roots
        .iter()
        .map(|&i| scalar(&defs, i, Tick(0), Tick(10), 100.try_into().unwrap(), 0).unwrap())
        .collect()
}

#[test]
fn lexical_scope_and_capture_avoiding_substitution() -> Result<(), Error> {
    let mut b = builder();
    let x = b.binder(INT)?;
    let y = b.binder(INT)?;
    let xv = b.add(Op::Var(x), [])?;
    let yv = b.add(Op::Var(y), [])?;
    let body = b.add(Op::Prim(Primitive::Sub), [xv, yv])?;
    let f = b.add(Op::Lambda(y), [body])?;
    let free_y = b.substitute(f, &[(x, yv)])?;
    let seven = int(&mut b, 7);
    let two = int(&mut b, 2);
    let closed = b.substitute(free_y, &[(y, seven)])?;
    let call = b.add(Op::Apply, [closed, two])?;
    let original = b.add(Op::Apply, [f, two])?;
    let sibling = b.add(Op::Let(x), [two, original])?;
    assert_eq!(
        results(b, &[call, sibling]),
        [Scalar::Int(5), Scalar::Int(0)]
    );
    Ok(())
}

#[test]
fn table_and_seed_inclusive_ordered_scan() -> Result<(), Error> {
    let mut b = builder();
    let lo = int(&mut b, -2);
    let hi = int(&mut b, 3);
    let seed = int(&mut b, 10);
    let zero = int(&mut b, 0);
    let probe = int(&mut b, 1);
    let i = b.binder(INT)?;
    let v = b.add(Op::Var(i), [])?;
    let table = b.add(Op::Tabulate(Domain::Range, i), [lo, hi, v])?;
    let last = b.add(Op::At, [table, seed, zero])?;
    let i = b.binder(INT)?;
    let empty = b.add(Op::Tabulate(Domain::Range, i), [hi, lo, zero])?;
    let empty_read = b.add(Op::At, [empty, probe, seed])?;
    let a = b.binder(INT)?;
    let i = b.binder(INT)?;
    let av = b.add(Op::Var(a), [])?;
    let iv = b.add(Op::Var(i), [])?;
    let step = b.add(Op::Prim(Primitive::Sub), [av, iv])?;
    let scan = b.add(Op::Scan(Domain::Range, a, i), [lo, hi, seed, step])?;
    let before = b.add(Op::At, [scan, zero, zero])?;
    let first = b.add(Op::At, [scan, probe, zero])?;
    let after = b.add(Op::At, [scan, seed, zero])?;
    assert_eq!(
        results(b, &[last, empty_read, before, first, after]),
        [2, 10, 10, 12, 10].map(Scalar::Int)
    );
    Ok(())
}

#[test]
fn ordered_fold_keeps_first_tuple_on_ties_and_seed_on_empty() -> Result<(), Error> {
    let mut b = builder();
    let lo = int(&mut b, 0);
    let hi = int(&mut b, 3);
    let score = int(&mut b, 9);
    let seed = b.add(Op::Tuple, [lo, hi])?;
    let mut roots = vec![];
    for (start, end) in [(lo, hi), (hi, lo)] {
        let a = b.binder(b.ty(seed)?.clone())?;
        let i = b.binder(INT)?;
        let av = b.add(Op::Var(a), [])?;
        let iv = b.add(Op::Var(i), [])?;
        let previous = b.add(Op::Project(0), [av])?;
        let wins = b.add(Op::Prim(Primitive::Less), [previous, score])?;
        let candidate = b.add(Op::Tuple, [score, iv])?;
        let step = b.add(Op::If, [wins, candidate, av])?;
        let fold = b.add(Op::Fold(Domain::Range, a, i), [start, end, seed, step])?;
        roots.push(b.add(Op::Project(1), [fold])?);
    }
    assert_eq!(results(b, &roots), [Scalar::Int(0), Scalar::Int(3)]);
    Ok(())
}

#[test]
fn payloads_and_absent_contributions() -> Result<(), Error> {
    let mut b = builder();
    let tag = b.enumeration(vec![vec![], vec![INT]])?;
    let seven = int(&mut b, 7);
    let v = b.add(Op::Variant(tag, 1), [seven])?;
    let fields = b.add(Op::Payload(1), [v])?;
    let x = b.binder(Type::Product(vec![INT]))?;
    let payload = b.add(Op::Var(x), [])?;
    let first = b.add(Op::Project(0), [payload])?;
    let zero = int(&mut b, 0);
    let read = b.add(Op::CaseOpt(x), [fields, zero, first])?;
    let ty = Type::Scalar(Kind::Float);
    let missing = literal(&mut b, Scalar::Float(Number::MISSING));
    let skip = b.add(Op::Skip(ty.clone()), [])?;
    let keep = b.add(Op::Keep, [missing])?;
    let mut roots = vec![read];
    for contribution in [skip, keep] {
        let x = b.binder(ty.clone())?;
        roots.push(b.add(Op::CaseOpt(x), [contribution, zero, seven])?);
    }
    let text = b.add(Op::Literal(Literal::Text("ab".into())), [])?;
    roots.push(b.add(Op::Observe(Observation::TextLength), [text])?);
    assert_eq!(results(b, &roots), [7, 0, 7, 2].map(Scalar::Int));
    Ok(())
}

fn show() -> Show {
    Show {
        duration: Tick(2_000_000),
        rate: 100.try_into().unwrap(),
        outputs: vec![9],
        routes: vec![Route {
            encoding: donder_ir::Encoding::Rgb([0, 1, 2]),
            gamma: Number::new(1.),
            brightness: Number::new(1.),
            dither: false,
            output: 0,
            offset: 0,
            pixels: vec![2, 1, 0],
        }],
        always: vec![],
        transitions: vec![],
    }
}
fn signal(b: &mut Builder, body: ExprId) -> Result<ExprId, Error> {
    let domain = Domain::signal();
    let i = b.binder(domain.index_type())?;
    b.add(Op::Tabulate(domain, i), [body])
}

#[test]
fn local_clock_projection_and_exact_ticks() -> Result<(), Error> {
    let mut b = builder();
    let target = b.target(vec![vec![1, 2]])?;
    let progress = b.add(Op::Observe(Observation::Progress), [])?;
    let fraction = b.add(Op::Observe(Observation::Fraction), [])?;
    let rgb = b.add(Op::Prim(Primitive::Rgb), [progress, fraction, progress])?;
    let field = signal(&mut b, rgb)?;
    let id = b.clip_id();
    let clip = b.add(
        Op::Clip(
            id,
            target,
            Scope::PerFixture,
            Clock::Timed {
                start: Tick(1_000_000),
                duration: Tick(2),
            },
        ),
        [field],
    )?;
    let yes = literal(&mut b, Scalar::Bool(true));
    let layer = b.add(Op::Layer, [yes, clip])?;
    let mix = b.add(Op::Mix, [layer])?;
    let root = b.add(Op::Show(show()), [mix, clip])?;
    let p = b.finish(root)?;
    for (time, pixel, rgb) in [
        (999999, 2, [0.; 3]),
        (1000000, 2, [0., 1., 0.]),
        (1000001, 2, [0.5, 1., 0.5]),
        (1000001, 0, [0.; 3]),
        (1000002, 2, [0.; 3]),
        (1000000, 2, [0., 1., 0.]),
    ] {
        assert_eq!(
            observe(&p, &[], Tick(time), pixel),
            Ok(Color(rgb.map(Number::new)))
        );
    }
    Ok(())
}

#[test]
fn replay_uses_ordered_edges_held_notes_and_marks() -> Result<(), Error> {
    let mut b = builder();
    let marks = b.resource(ResourceKind::Marks);
    let resource = b.add(Op::Literal(Literal::Resource(marks)), [])?;
    let n = b.add(Op::Observe(Observation::MarkCount), [resource])?;
    let count = b.add(Op::Prim(Primitive::Float), [n])?;
    let velocity = b.add(Op::Observe(Observation::Velocity), [])?;
    let progress = b.add(Op::Observe(Observation::Progress), [])?;
    let rgb = b.add(Op::Prim(Primitive::Rgb), [count, velocity, progress])?;
    let field = signal(&mut b, rgb)?;
    let id = b.clip_id();
    let target = b.target(vec![vec![0]])?;
    let clip = b.add(
        Op::Clip(id, target, Scope::WholeTarget, Clock::Played),
        [field],
    )?;
    let yes = literal(&mut b, Scalar::Bool(true));
    let layer = b.add(Op::Layer, [yes, clip])?;
    let mut s = show();
    let control = Control(1);
    s.transitions.push(Transition {
        edge: Edge::Press,
        control,
        actions: vec![
            Action::Mark(marks),
            Action::Play(id, 1, Length::Fixed(Tick(10))),
        ],
    });
    let root = b.add(Op::Show(s), [layer])?;
    let p = b.finish(root)?;
    let press = |t, v, n| Event {
        tick: Tick(t),
        edge: Edge::Press,
        value: Number::new(v),
        control,
        note: Some(n),
    };
    let events = [
        press(5, 0.4, 1),
        press(6, 0.9, 1),
        press(12, 0.7, 2),
        press(12, 0.3, 3),
    ];
    for (time, rgb) in [
        (4, [0.; 3]),
        (10, [1., 0.4, 0.5]),
        (12, [3., 0.3, 0.]),
        (22, [0.; 3]),
        (10, [1., 0.4, 0.5]),
    ] {
        assert_eq!(
            observe(&p, &events, Tick(time), 0),
            Ok(Color(rgb.map(Number::new)))
        );
    }
    Ok(())
}

#[test]
fn rejects_malformed_terms_before_observation() -> Result<(), Error> {
    let mut b = builder();
    let foreign = int(&mut builder(), 1);
    assert_eq!(b.add(Op::Keep, [foreign]), Err(Error::ForeignId));
    let one = int(&mut b, 1);
    assert_eq!(b.add(Op::If, [one, one, one]), Err(Error::BadArguments));
    let a = b.binder(INT)?;
    let q = b.binder(Type::Query)?;
    assert_eq!(
        b.add(Op::Fold(Domain::Queries, a, q), [one, one]),
        Err(Error::InfiniteIteration)
    );
    let x = b.add(Op::Var(a), [])?;
    assert!(matches!(b.definitions(vec![x]), Err(Error::OpenTerm)));
    Ok(())
}

#[test]
fn nested_product_and_query_domains() -> Result<(), Error> {
    let mut b = builder();
    let one = int(&mut b, 1);
    let two = int(&mut b, 2);
    let three = int(&mut b, 3);
    let domain = Domain::Product(Box::new(Domain::Range), Box::new(Domain::Range));
    let i = b.binder(domain.index_type())?;
    let pair = b.add(Op::Var(i), [])?;
    let right = b.add(Op::Project(1), [pair])?;
    let table = b.add(Op::Tabulate(domain, i), [one, two, one, three, right])?;
    let indices = b.add(Op::Tuple, [three, three])?;
    let item = b.add(Op::At, [table, indices, one])?;
    let query = b.add(Op::Observe(Observation::Query), [])?;
    let q = b.binder(Type::Query)?;
    let field = b.add(Op::Tabulate(Domain::Queries, q), [item])?;
    let read = b.add(Op::At, [field, query])?;
    assert_eq!(results(b, &[read]), [Scalar::Int(2)]);
    Ok(())
}

#[test]
fn signal_boundary_is_black_and_single_wire_preserves_negative_light() -> Result<(), Error> {
    let mut b = builder();
    let red = literal(&mut b, Scalar::Color(Color([-1., 0., 0.].map(Number::new))));
    let source = signal(&mut b, red)?;
    let wire = b.add(Op::Mix, [source])?;
    let outside = int(&mut b, -1);
    let inside = int(&mut b, 2);
    let absent = b.add(Op::At, [wire, outside])?;
    let present = b.add(Op::At, [wire, inside])?;
    assert_eq!(
        results(b, &[absent, present]),
        [
            Scalar::Color(Color::BLACK),
            Scalar::Color(Color([-1., 0., 0.].map(Number::new)))
        ]
    );
    Ok(())
}

#[test]
fn recurrence_state_is_first_order_even_inside_data() -> Result<(), Error> {
    let mut b = builder();
    let zero = int(&mut b, 0);
    let one = int(&mut b, 1);
    let x = b.binder(INT)?;
    let xv = b.add(Op::Var(x), [])?;
    let identity = b.add(Op::Lambda(x), [xv])?;
    let function = b.ty(identity)?.clone();
    let pair = b.add(Op::Tuple, [identity, zero])?;
    let optional = b.add(Op::Keep, [pair])?;
    let i = b.binder(INT)?;
    let table = b.add(Op::Tabulate(Domain::Range, i), [zero, one, optional])?;
    let tag = b.enumeration(vec![vec![function.clone()], vec![]])?;
    let empty_arm = b.add(Op::Variant(tag, 1), [])?;
    for seed in [identity, pair, optional, table, empty_arm] {
        let a = b.binder(b.ty(seed)?.clone())?;
        let i = b.binder(INT)?;
        let step = b.add(Op::Var(a), [])?;
        for op in [Op::Fold(Domain::Range, a, i), Op::Scan(Domain::Range, a, i)] {
            assert_eq!(
                b.add(op, [zero, one, seed, step]),
                Err(Error::HigherOrderState)
            );
        }
    }
    // Passing a function to a higher-order helper inside a recurrence remains legal.
    let f = b.binder(function)?;
    let fv = b.add(Op::Var(f), [])?;
    let call = b.add(Op::Apply, [fv, one])?;
    let helper = b.add(Op::Lambda(f), [call])?;
    let step = b.add(Op::Apply, [helper, identity])?;
    let a = b.binder(INT)?;
    let i = b.binder(INT)?;
    let fold = b.add(Op::Fold(Domain::Range, a, i), [zero, one, zero, step])?;
    assert_eq!(results(b, &[fold]), [Scalar::Int(1)]);
    Ok(())
}
