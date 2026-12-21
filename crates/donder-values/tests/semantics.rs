use donder_values::{
    Color, Number, Primitive as P,
    Scalar::{self, Bool, Float, Int},
};

fn f(x: f32) -> Scalar {
    Float(Number::new(x))
}
fn run(p: P, args: &[Scalar]) -> Scalar {
    let v = p.apply(args).unwrap();
    assert_eq!(
        p.result(&args.iter().map(|a| a.kind()).collect::<Vec<_>>()),
        Some(v.kind())
    );
    v
}

#[test]
fn integer_edges() {
    for (a, b, q, r) in [
        (-7, 2, -4, 1),
        (7, -2, -4, -1),
        (-7, -2, 3, -1),
        (7, 0, 0, 0),
        (i32::MIN, -1, i32::MIN, 0),
        (1, i32::MIN, -1, i32::MIN + 1),
    ] {
        let pair = [Int(a), Int(b)];
        assert_eq!(run(P::FloorDiv, &pair), Int(q));
        assert_eq!(run(P::Rem, &pair), Int(r));
    }
    assert_eq!(run(P::Add, &[Int(i32::MAX), Int(1)]), Int(i32::MIN));
    assert_eq!(run(P::Abs, &[Int(i32::MIN)]), Int(i32::MIN));
    assert_eq!(run(P::Int, &[f(-1.9)]), Int(-1));
    assert_eq!(run(P::Int, &[f(f32::MAX)]), Int(i32::MAX));
    assert!(P::Div.apply(&[Bool(false), Int(1)]).is_none());
}

#[test]
fn script_trigonometry_preserves_rotations_and_sine_seeds() {
    // The five rotations in ShaderRoots. A small numerical change here
    // can switch which side of an edge a pixel samples.
    for (i, (sin, cos)) in [
        (0.36096734, 0.9327254),
        (0.67492944, 0.7392132),
        (0.89624834, 0.44439876),
        (0.99590963, 0.08984059),
        (0.9615221, -0.27462682),
    ]
    .into_iter()
    .enumerate()
    {
        let arg = f(0.37 * (i + 1) as f32);
        assert_eq!(run(P::Sin, &[arg]), f(sin));
        assert_eq!(run(P::Cos, &[arg]), f(cos));
    }
    let hash = run(P::Mul, &[run(P::Sin, &[f(127.1)]), f(43758.547)]);
    assert_eq!(run(P::Fract, &[hash]), f(0.0));
    assert_eq!(run(P::Tan, &[f(0.45)]), f(0.48242638));
    assert_eq!(
        run(P::Tan, &[f(core::f32::consts::FRAC_PI_2)]),
        Float(Number::MISSING)
    );
    for op in [P::Sin, P::Cos, P::Tan] {
        assert_eq!(run(op, &[Float(Number::MISSING)]), Float(Number::MISSING));
    }
    for op in [P::Sin, P::Cos] {
        for x in [f32::MAX, -f32::MAX, 1e10, -1e10, 65536.0] {
            let Float(value) = run(op, &[f(x)]) else {
                unreachable!()
            };
            assert!(value.get().unwrap().abs() <= 1.);
        }
    }
}

#[test]
fn missing_is_not_a_number() {
    let m = Float(Number::MISSING);
    for (p, args) in [
        (P::Div, vec![f(1.), f(-0.)]),
        (P::Rem, vec![f(1.), f(0.)]),
        (P::Sqrt, vec![f(-1.)]),
        (P::Log, vec![f(0.)]),
        (P::Pow, vec![f(-1.), f(0.5)]),
        (P::Pow, vec![m, f(0.)]),
        (P::Min, vec![m, f(3.)]),
        (P::Smoothstep, vec![f(1.); 3]),
        (P::Rand, vec![m]),
        (P::Mul, vec![m, f(0.)]),
    ] {
        assert_eq!(run(p, &args), m, "{p:?}");
    }
    assert_eq!(run(P::Equal, &[m, m]), Bool(false));
    assert_eq!(run(P::LessEqual, &[m, f(1.)]), Bool(false));
    assert_eq!(run(P::Int, &[m]), Int(0));
    assert_eq!(run(P::Clamp, &[f(1.), f(2.), f(-1.)]), f(-1.));
}

#[test]
fn random_keys_use_bits_not_numeric_equality() {
    assert_ne!(f(0.), f(-0.));
    assert_eq!(run(P::Sign, &[f(-0.)]), f(-0.));
    assert_eq!(run(P::Equal, &[f(0.), f(-0.)]), Bool(true));
    assert_eq!(run(P::Rand, &[f(0.)]), f(0.));
    assert_eq!(run(P::Rand, &[f(-0.)]), f(7158885.0 / 16777216.0));
    assert_eq!(run(P::Rand, &[f(0.), f(1.)]), f(11643569.0 / 16777216.0));
}

#[test]
fn independent_components() {
    let m = Float(Number::MISSING);
    let gray = run(P::Hsv, &[m, f(0.), f(0.5)]);
    assert_eq!(gray, Scalar::Color(Color([Number::new(0.5); 3])));
    let c = run(P::Rgb, &[m, f(0.), f(2.)]);
    assert_eq!(
        run(P::ValueOr, &[c, gray]),
        run(P::Rgb, &[f(0.5), f(0.), f(2.)])
    );
    let c = run(P::Hsv, &[f(-0.5), f(1.), f(1.)]);
    assert_eq!(c, run(P::Rgb, &[f(0.), f(1.), f(1.)]));
    assert_eq!(run(P::Hue, &[c]), f(0.5));
    let dark = run(P::Rgb, &[f(-1.), f(0.), f(0.)]);
    assert_eq!(run(P::Saturation, &[dark]), f(0.));
}

#[test]
fn arithmetic_extrema_are_strict_in_either_order_and_per_channel() {
    let missing = Float(Number::MISSING);
    let a = run(P::Rgb, &[missing, f(2.), f(0.25)]);
    let b = run(P::Rgb, &[f(0.5), missing, f(-1.)]);
    for (op, blue) in [(P::Max, 0.25), (P::Min, -1.)] {
        let expected = run(P::Rgb, &[missing, missing, f(blue)]);
        assert_eq!(run(op, &[missing, f(7.)]), missing);
        assert_eq!(run(op, &[f(7.), missing]), missing);
        assert_eq!(run(op, &[a, b]), expected);
        assert_eq!(run(op, &[b, a]), expected);
    }
    assert_eq!(
        run(P::Mul, &[a, f(0.)]),
        run(P::Rgb, &[missing, f(0.), f(0.)])
    );
}
