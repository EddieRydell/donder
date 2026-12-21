//! Check composite programs with essential rewrites alone and with all rules.
use crate::{Compiler, Rule, Target, support::finish};
use donder_ir::{Builder, Domain, Error, ExprId, Literal, Observation, Op, Pixel, Program, Type};
use donder_runtime::Player;
use donder_values::{Kind, Number, Primitive, Scalar, Tick};

const INT: Type = Type::Scalar(Kind::Int);

fn layout() -> Result<Builder, Error> {
    Builder::new(
        (0..21)
            .map(|id| Pixel {
                fixture: id % 2,
                local: id / 2,
                strand: 0,
                along: id / 2,
                position: [Number::new(id as f32); 3],
            })
            .collect(),
    )
}

fn int(b: &mut Builder, n: i32) -> Result<ExprId, Error> {
    b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
}

#[track_caller]
fn check(mut b: Builder, values: [ExprId; 3]) -> Result<(), Error> {
    let [x, y, z] = values.map(|v| b.add(Op::Prim(Primitive::Float), [v]));
    let rgb = b.add(Op::Prim(Primitive::Rgb), [x?, y?, z?])?;
    check_pixels(finish(b, rgb));
    Ok(())
}

#[track_caller]
fn check_pixels(program: Program) {
    let mut compiler = Compiler::default();
    let direct = compiler
        .run(&program, Target::DESKTOP, &Rule::DIRECT, false)
        .unwrap();
    let optimized = compiler.compile(&program, &Target::DESKTOP).unwrap();
    for image in [direct, optimized] {
        let mut player = Player::new(image).unwrap();
        for tick in [Tick(0), Tick(49_999), Tick(50_000), Tick(20_000)] {
            let frame = player.render(tick);
            assert_eq!(frame.output.iter().count(), 21);
            for (pixel, color) in frame.output.iter().enumerate() {
                let expected = donder_reference::observe(&program, &[], tick, pixel).unwrap();
                assert_eq!(color, expected, "pixel {pixel}, tick {tick:?}");
            }
        }
    }
}

#[test]
fn helper_formals_bound_before_prefix_evaluation() -> Result<(), Error> {
    // Two applications share syntax. Each invocation has a distinct seed.
    let mut b = layout()?;
    let zero = int(&mut b, 0)?;
    let high = int(&mut b, 6)?;
    let index = b.add(Op::Observe(Observation::Index), [])?;
    let frame = b.add(Op::Observe(Observation::Frame), [])?;
    let x = b.binder(INT)?;
    let seed = b.add(Op::Var(x), [])?;
    let a = b.binder(INT)?;
    let i = b.binder(INT)?;
    let previous = b.add(Op::Var(a), [])?;
    let ordinal = b.add(Op::Var(i), [])?;
    let step = b.add(Op::Prim(Primitive::Add), [previous, ordinal])?;
    let table = b.add(Op::Scan(Domain::Range, a, i), [zero, high, seed, step])?;
    let read = b.add(Op::At, [table, index, zero])?;
    let helper = b.add(Op::Lambda(x), [read])?;
    let left = b.add(Op::Apply, [helper, index])?;
    let right = b.add(Op::Apply, [helper, frame])?;
    check(b, [left, right, index])
}

#[test]
fn optional_callback_inside_selected_enum_payload() -> Result<(), Error> {
    // The selected callback is applied only to the matching payload.
    let mut b = layout()?;
    let zero = int(&mut b, 0)?;
    let limit = int(&mut b, 5)?;
    let index = b.add(Op::Observe(Observation::Index), [])?;
    let frame = b.add(Op::Observe(Observation::Frame), [])?;
    let arg = b.binder(INT)?;
    let value = b.add(Op::Var(arg), [])?;
    let sum = b.add(Op::Prim(Primitive::Add), [value, frame])?;
    let helper = b.add(Op::Lambda(arg), [sum])?;
    let fields = vec![b.ty(helper)?.clone(), INT];
    let tag = b.enumeration(vec![fields.clone(), vec![]])?;
    let some = b.add(Op::Variant(tag, 0), [helper, index])?;
    let none = b.add(Op::Variant(tag, 1), [])?;
    let early = b.add(Op::Prim(Primitive::Less), [index, limit])?;
    let choice = b.add(Op::If, [early, some, none])?;
    let payload = b.add(Op::Payload(0), [choice])?;
    let x = b.binder(Type::Product(fields))?;
    let pair = b.add(Op::Var(x), [])?;
    let callback = b.add(Op::Project(0), [pair])?;
    let argument = b.add(Op::Project(1), [pair])?;
    let result = b.add(Op::Apply, [callback, argument])?;
    let decoded = b.add(Op::CaseOpt(x), [payload, zero, result])?;
    check(b, [decoded, frame, index])
}

#[test]
fn optional_fold_result_selects_a_helper_before_application() -> Result<(), Error> {
    // The loop carries only integers and presence. Selection builds an
    // ordinary higher-order helper after the recurrence has completed.
    let mut b = layout()?;
    let zero = int(&mut b, 0)?;
    let index = b.add(Op::Observe(Observation::Index), [])?;
    let frame = b.add(Op::Observe(Observation::Frame), [])?;
    let empty = b.add(Op::Skip(INT), [])?;
    let a = b.binder(Type::Opt(Box::new(INT)))?;
    let i = b.binder(INT)?;
    let ordinal = b.add(Op::Var(i), [])?;
    let some = b.add(Op::Keep, [ordinal])?;
    let last = b.add(Op::Fold(Domain::Range, a, i), [frame, index, empty, some])?;
    let x = b.binder(INT)?;
    let v = b.add(Op::Var(x), [])?;
    let identity = b.add(Op::Lambda(x), [v])?;
    let y = b.binder(INT)?;
    let arg = b.add(Op::Var(y), [])?;
    let p = b.binder(INT)?;
    let captured = b.add(Op::Var(p), [])?;
    let sum = b.add(Op::Prim(Primitive::Add), [arg, captured])?;
    let add = b.add(Op::Lambda(y), [sum])?;
    let selected = b.add(Op::CaseOpt(p), [last, identity, add])?;
    let result = b.add(Op::Apply, [selected, frame])?;
    check(b, [result, index, zero])
}

#[test]
fn signed_tabulation_of_optional_prefix_values() -> Result<(), Error> {
    let mut b = layout()?;
    let zero = int(&mut b, 0)?;
    let lower = int(&mut b, -2)?;
    let offset = int(&mut b, 4)?;
    let index = b.add(Op::Observe(Observation::Index), [])?;
    let frame = b.add(Op::Observe(Observation::Frame), [])?;
    let upper = b.add(Op::Prim(Primitive::Sub), [index, offset])?;
    let empty = b.add(Op::Skip(INT), [])?;
    let a = b.binder(Type::Opt(Box::new(INT)))?;
    let i = b.binder(INT)?;
    let ordinal = b.add(Op::Var(i), [])?;
    let update = b.add(Op::Keep, [ordinal])?;
    let prefix = b.add(Op::Scan(Domain::Range, a, i), [lower, upper, empty, update])?;
    let j = b.binder(INT)?;
    let n = b.add(Op::Var(j), [])?;
    let k = b.add(Op::Prim(Primitive::Sub), [n, lower])?;
    let cell = b.add(Op::At, [prefix, k, empty])?;
    let values = b.add(Op::Tabulate(Domain::Range, j), [lower, upper, cell])?;
    let address = b.add(Op::Prim(Primitive::Sub), [frame, offset])?;
    let read = b.add(Op::At, [values, address, empty])?;
    let item = b.binder(INT)?;
    let value = b.add(Op::Var(item), [])?;
    let decoded = b.add(Op::CaseOpt(item), [read, offset, value])?;
    check(b, [decoded, zero, index])
}

#[test]
fn seed_argument_is_independent_of_coordinates_read_by_the_step() -> Result<(), Error> {
    // A signal read changes the contribution's coordinate. The strict
    // seed itself is evaluated at the caller's coordinate.
    let mut b = layout()?;
    let zero = int(&mut b, 0)?;
    let high = int(&mut b, 6)?;
    let index = b.add(Op::Observe(Observation::Index), [])?;
    let x = b.add(Op::Observe(Observation::X), [])?;
    let color = b.add(Op::Prim(Primitive::Rgb), [x, x, x])?;
    let d = Domain::signal();
    let point = b.binder(d.index_type())?;
    let signal = b.add(Op::Tabulate(d, point), [color])?;
    let ty = Type::Scalar(Kind::Color);
    let seed_arg = b.binder(ty.clone())?;
    let seed = b.add(Op::Var(seed_arg), [])?;
    let a = b.binder(ty)?;
    let i = b.binder(INT)?;
    let prev = b.add(Op::Var(a), [])?;
    let j = b.add(Op::Var(i), [])?;
    let sample = b.add(Op::At, [signal, j])?;
    let step = b.add(Op::Prim(Primitive::Add), [prev, sample])?;
    let table = b.add(Op::Scan(Domain::Range, a, i), [zero, high, seed, step])?;
    let value = b.add(Op::At, [table, index, seed])?;
    let helper = b.add(Op::Lambda(seed_arg), [value])?;
    let result = b.add(Op::Apply, [helper, color])?;
    check_pixels(finish(b, result));
    Ok(())
}

#[test]
fn dynamically_bounded_table_of_helpers_preserves_the_chosen_ordinal() -> Result<(), Error> {
    // The empty case returns identity. A nonempty table selects a
    // closure over the clamped ordinal and applies it to two arguments.
    let mut b = layout()?;
    let lo = int(&mut b, -2)?;
    let offset = int(&mut b, 4)?;
    let index = b.add(Op::Observe(Observation::Index), [])?;
    let frame = b.add(Op::Observe(Observation::Frame), [])?;
    let hi = b.add(Op::Prim(Primitive::Sub), [index, offset])?;
    let key = b.add(Op::Prim(Primitive::Sub), [frame, offset])?;
    let i = b.binder(INT)?;
    let ordinal = b.add(Op::Var(i), [])?;
    let x = b.binder(INT)?;
    let arg = b.add(Op::Var(x), [])?;
    let sum = b.add(Op::Prim(Primitive::Add), [arg, ordinal])?;
    let add = b.add(Op::Lambda(x), [sum])?;
    let table = b.add(Op::Tabulate(Domain::Range, i), [lo, hi, add])?;
    let y = b.binder(INT)?;
    let arg = b.add(Op::Var(y), [])?;
    let identity = b.add(Op::Lambda(y), [arg])?;
    let selected = b.add(Op::At, [table, key, identity])?;
    let first = b.add(Op::Apply, [selected, index])?;
    let second = b.add(Op::Apply, [selected, frame])?;
    check(b, [first, second, index])
}
