//! Public syntax -> checked definitions -> independent evaluator.
use donder_frontend::check;
use donder_ir::{Builder, Domain, ExprId, Literal, Observation, Op, Pixel, Program, Show};
use donder_values::{Number, Primitive, Scalar, Tick};
use fs_err as fs;
use std::{fmt::Write, path::Path};

#[test]
fn retained_scripts() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut errors = String::new();
    for project in ["starter", "stanford_room", "rydell_house"] {
        for group in ["effects", "operators"] {
            let root = examples.join(project).join(group);
            let mut files = fs::read_dir(&root)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| {
                    p.extension().is_some_and(|x| x == "donder")
                        && !p.to_string_lossy().ends_with(".data.donder")
                })
                .collect::<Vec<_>>();
            files.sort();
            assert!(files.contains(&root.join("standard.donder")));
            for file in files {
                let source = fs::read_to_string(&file).unwrap();
                let path = file.strip_prefix(&examples).unwrap().display();
                match check(&source) {
                    Ok(script) => assert!(!script.definitions.is_empty(), "{path}"),
                    Err(diagnostics) => {
                        for d in diagnostics {
                            let line = 1 + source[..d.span.start].matches('\n').count();
                            writeln!(
                                errors,
                                "{path}:{line} {:?} {}",
                                source[d.span.start..d.span.end]
                                    .chars()
                                    .take(64)
                                    .collect::<String>(),
                                d.message
                            )
                            .unwrap();
                        }
                    }
                }
            }
        }
    }
    assert!(errors.is_empty(), "\n{errors}");
}

fn layout() -> Builder {
    Builder::new(
        (0..17)
            .map(|local| Pixel {
                fixture: 0,
                local,
                position: [Number::ZERO; 3],
                strand: 0,
                along: local,
            })
            .collect(),
    )
    .unwrap()
}

fn finish(mut b: Builder, result: ExprId) -> Program {
    let show = Show {
        duration: Tick(1_000_000),
        rate: 100.try_into().unwrap(),
        outputs: vec![],
        routes: vec![],
        always: vec![],
        transitions: vec![],
    };
    let root = b.add(Op::Show(show), [result]).unwrap();
    b.finish(root).unwrap()
}

fn authored(source: &str) -> Program {
    let script = check(source).unwrap();
    let mut b = layout();
    let roots = b.import(&script.ir).unwrap();
    let arguments = b.add(Op::Tuple, []).unwrap();
    let result = b
        .add(Op::Apply, [roots[script.definitions[0].root], arguments])
        .unwrap();
    finish(b, result)
}

#[test]
fn script_and_independently_constructed_program_agree() {
    let checked = authored(
        "
        fn advance(x: float) -> float { x + time }
        effect Pulse {
            sample {
                let x = advance(pixel.fraction);
                rgb(x, advance(1), x * x)
            }
        }
    ",
    );
    let mut b = layout();
    let x = b.add(Op::Observe(Observation::Fraction), []).unwrap();
    let t = b.add(Op::Observe(Observation::Time), []).unwrap();
    let one = b
        .add(
            Op::Literal(Literal::Scalar(Scalar::Float(Number::new(1.)))),
            [],
        )
        .unwrap();
    let a = b.add(Op::Prim(Primitive::Add), [x, t]).unwrap();
    let b1 = b.add(Op::Prim(Primitive::Add), [one, t]).unwrap();
    let c = b.add(Op::Prim(Primitive::Mul), [a, a]).unwrap();
    let color = b.add(Op::Prim(Primitive::Rgb), [a, b1, c]).unwrap();
    let d = Domain::signal();
    let i = b.binder(d.index_type()).unwrap();
    let field = b.add(Op::Tabulate(d, i), [color]).unwrap();
    let expected = finish(b, field);
    for tick in [0, 1, 123_456, 999_999, 0] {
        for pixel in 0..17 {
            let observe = |p| donder_reference::observe(p, &[], Tick(tick), pixel).unwrap();
            assert_eq!(observe(&checked), observe(&expected));
        }
    }
}

#[test]
fn declaration_and_invocation_diagnostics_preserve_source_sites() {
    for (source, bad) in [
        ("fn unused() -> float { unknown_value }", "unknown_value"),
        ("fn sin(x: float) -> float {x}", "sin"),
        (
            "fn left() -> float { right() } fn right() -> float { left() }",
            "left",
        ),
        (
            "effect Invalid { param level: float in 0..1 = 2; sample { #000000 } }",
            "2",
        ),
        (
            "effect Invalid { sample { let x = integral(1.0); #000000 } }",
            "integral",
        ),
        (
            "effect Invalid { sample { let x = audio_band(0,129,time,0,0); #000000 } }",
            "audio_band",
        ),
        (
            "fn bands(n: int) -> float {audio_band(0,n,time,0,0)} fn level(n: int) -> float {bands(n)} effect Invalid {sample {rgb(level(129),0,0)}}",
            "129",
        ),
        (
            "effect Invalid { param words: marks; sample { let word = mark_text(words,pixel.index); #000000 } }",
            "mark_text",
        ),
    ] {
        let errors = check(source).err().expect("rejected source");
        assert!(
            errors
                .iter()
                .any(|e| &source[e.span.start..e.span.end] == bad),
            "{source} {errors:?}"
        );
    }
    let errors = check("effect bad_name { sample { #000000 } }")
        .err()
        .unwrap();
    assert_eq!(errors[0].fix.as_deref(), Some("BadName"));
}

fn sample(body: &str) -> [f32; 3] {
    let source = format!("effect Example {{ sample {{ {body} }} }}");
    let program = authored(&source);
    donder_reference::observe(&program, &[], Tick(0), 0)
        .unwrap()
        .0
        .map(|n| n.get().unwrap())
}

#[test]
fn tuple_coordinates_and_overloads() {
    assert_eq!(
        sample(
            "
            let (x, (y, z)) = max((-1, (2, 3)), 0);
            rgb(x, y, z)
        "
        ),
        [0., 2., 3.]
    );
    assert_eq!(
        sample(
            "
            let (x, y) = rotate((3, 4), 0);
            rgb(length((x,y)), dot((1, 2), (3, 4)), distance((0,0,1),(3,4,1)))
        "
        ),
        [5., 11., 5.]
    );
    assert_eq!(
        sample(
            "
            let unit = normalize((0,1,0));
            rgb(clamp(2), unit.1, float(is_nan(normalize((0,0)).0)))
        "
        ),
        [1., 1., 1.]
    );
    // A float overload would round 16777217 to 16777216.
    assert_eq!(
        sample(
            "
            let n = max(2, 16777217, 5);
            rgb(n - 16777216, min(1, 2, 0.5), value_or(missing, missing, pow(3, 2)))
        "
        ),
        [1., 0.5, 9.]
    );
}

#[test]
fn invalid_point_and_variadic_arguments_report_the_call_site() {
    for bad in [
        "rotate((1,2,3),0)",
        "distance((0,0),(1,2,3))",
        "min(2)",
        "sin([1,2])",
        "max((1,2),(1,2,3))",
    ] {
        let source = format!("effect Bad {{ sample {{ let invalid = {bad}; #000000 }} }}");
        let errors = check(&source).err().expect("diagnostic");
        let name = bad.split_once('(').unwrap().0;
        assert!(
            errors
                .iter()
                .any(|e| &source[e.span.start..e.span.end] == name),
            "{bad} {errors:?}"
        );
    }
}

#[test]
fn obligations_survive_helper_calls_without_crossing_call_sites() {
    for (source, bad, reason) in [
        (
            "fn index(x: float) -> int { x }
          fn relay(x: float) -> int { index(x) }
          effect Bad { sample { rgb(relay(1.5), relay(missing), 0) } }",
            "missing",
            "missing",
        ),
        (
            "fn level(edge: float) -> float { audio_level(time, edge, 100, 0, 0) }
          fn relay(edge: float) -> float { level(edge) }
          effect Bad { sample { rgb(relay(1), relay(pixel.x), 0) } }",
            "pixel.x",
            "audio",
        ),
        (
            "fn label(words: marks, index: int) -> text { mark_text(words, index) }
          effect Bad { param lyrics: marks; sample {
              let value = label(lyrics,pixel.index); #000000
          } }",
            "pixel.index",
            "pixel",
        ),
    ] {
        let errors = check(source).err().expect("invalid call");
        assert!(
            errors
                .iter()
                .any(|d| &source[d.span.start..d.span.end] == bad
                    && d.message.to_lowercase().contains(reason)),
            "{source} {errors:?}"
        );
    }
    let script = check(
        "
        fn level(edge: float) -> float { audio_level(time, edge, 100, 0, 0) }
        fn relay(edge: float) -> float { level(edge) }
        effect Audio { param low: float in 0..100 = 10;
            sample { rgb(relay(low), relay(20), relay(40)) }
        }
    ",
    )
    .unwrap();
    assert!(
        script.definitions[0]
            .obligations
            .iter()
            .any(|o| o.parameter == 0
                && o.requirement == donder_frontend::Requirement::FixedAudioSetting)
    );
    assert_eq!(script.ir.roots().len(), 3);
}

#[test]
fn enum_fields_exist_only_in_the_matching_parameter_arm() {
    let program = |body: &str| {
        format!(
            "
        effect ColorMode {{
           param mode: enum {{ Lit {{ level: float in 0..1 = 1 }}, Dark }} = Lit;
           sample {{ {body} }}
        }}
    "
        )
    };
    check(&program(
        "match mode {Lit {level} => rgb(level,0,0), Dark => #000000}",
    ))
    .unwrap();
    for (body, bad) in [
        (
            "match mode { Lit {wrong} => #ffffff, Dark => #000000 }",
            "wrong",
        ),
        (
            "match mode { Lit {level, level} => #ffffff, Dark => #000000 }",
            "level",
        ),
        (
            "match mode { Lit => #ffffff, Dark {level} => #000000 }",
            "level",
        ),
        (
            "let copy = mode; match copy { Lit {level} => #ffffff, Dark => #000000 }",
            "level",
        ),
        (
            "let color = match mode {Lit {level} => #ffffff, Dark => #000000}; color * level",
            "level",
        ),
    ] {
        let source = program(body);
        let errors = check(&source).err().expect("invalid field binding");
        assert!(
            errors
                .iter()
                .any(|d| &source[d.span.start..d.span.end] == bad),
            "{body} {errors:?}"
        );
    }
}

#[test]
fn guards_choose_the_enclosing_result_and_preserve_local_proofs() {
    assert_eq!(sample("guard false; #ffffff"), [0.; 3]);
    assert_eq!(sample("guard false else #00ff00; #ffffff"), [0., 1., 0.]);
    assert_eq!(
        sample("let n = sum for i in 0..5 { guard i % 2 == 0; i }; rgb(n,0,0)"),
        [6., 0., 0.]
    );
    assert_eq!(
        sample("let x = missing; guard is_present(x); let i: int = x; rgb(i,1,1)"),
        [0.; 3]
    );
    let source = "fn unguarded(x: float) -> int { guard is_present(x); x }";
    let errors = check(source)
        .err()
        .expect("a helper guard needs an explicit alternative");
    assert!(
        errors
            .iter()
            .any(|d| &source[d.span.start..d.span.end] == "is_present(x)")
    );
    let source = "effect Bad {sample {
        let x = missing;
        let ok = if is_present(x) { let y: int = x; y } else { 0 };
        let bad: int = x;
        rgb(ok,bad,0)
    }}";
    let errors = check(source).err().expect("proof cannot escape its arm");
    assert!(
        errors
            .iter()
            .any(|d| d.span.start == source.rfind("x;").unwrap()),
        "{errors:?}"
    );
}

#[test]
fn implicit_integer_conversions_must_exclude_missing_values() {
    for expression in [
        "sqrt(time - 1.0)",
        "log(time)",
        "pow(time - 1.0, 0.5)",
        "smoothstep(time, 1.0, 0.5)",
        "red(source)",
        "sum for i in 0..2 { missing }",
        "first for i in 0..2 { missing } else { 1.0 }",
    ] {
        let source = format!(
            "operator Bad {{ input source; sample {{ let n: int = {expression}; rgb(n,0,0) }} }}"
        );
        let errors = check(&source).err().expect(expression);
        assert!(
            errors.iter().any(|d| d.message.contains("missing")),
            "{expression} {errors:?}"
        );
    }
    let source = "
        fn coalesce(x: float) -> int { value_or(x, 0.0) }
        fn positive(x: float) -> int {
            guard is_present(x) else 0;
            sqrt(x*x + 1.0)
        }
        effect Safe { sample {
            let n: int = pow(time - 1.0, 2.0);
            let t: int = smoothstep(0.0, 1.0, time);
            rgb(n, t + coalesce(missing), positive(missing))
        } }
    ";
    check(source).unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn reductions_keep_missing_contributions_and_skip_only_failed_guards() {
    assert_eq!(
        sample(
            "
            let low = min for i in 0..2 { if i == 0 { missing } else { 1.0 } };
            let high = max for i in 0..2 { if i == 0 { 1.0 } else { missing } };
            let total = sum for i in 0..2 { if i == 0 { 1.0 } else { missing } };
            rgb(value_or(low, 2), value_or(high, 3), value_or(total, 4))
        "
        ),
        [2., 3., 4.]
    );
    assert_eq!(
        sample(
            "
            let kept = first for i in 0..2 { missing } else { 2.0 };
            let skipped = first for i in 0..2 { guard false; missing } else { 2.0 };
            let high = max for i in 0..2 {
                let v = if i == 0 { missing } else { -3.0 };
                guard is_present(v);
                v
            };
            rgb(value_or(kept, 1), skipped, high)
        "
        ),
        [1., 2., -3.]
    );
    assert_eq!(
        sample(
            "
            let tint = max for i in 0..2 {
                if i == 0 { rgb(1, 0, -2) } else { rgb(missing, 0.5, -1) }
            };
            value_or(tint, rgb(3, 4, 5))
        "
        ),
        [3., 0.5, 0.]
    );
}

#[test]
fn lexical_lets_share_annotated_values_and_keep_shadowing_inside_guards() {
    let source = r#"
        fn point(x: float) -> (float, float) { let y = x + 1.0; (x, y) }
        effect Probe { sample {
            let (a, b) = point(pixel.fraction);
            guard b > 0.0;
            let a = a + b;
            rgb(a, a, b)
        } }
    "#;
    let script = check(source).unwrap();
    let term = |id| script.ir.term(id).unwrap();
    let function = term(script.ir.roots()[script.definitions[0].root]);
    let signal = term(function.children[0]);
    let outer = term(signal.children[0]);
    let Op::Let(pair) = outer.op else {
        panic!("missing destructuring let")
    };
    assert_eq!(term(outer.children[0]).op, Op::Apply);
    let guard = term(outer.children[1]);
    assert_eq!(guard.op, Op::If);
    let inner = term(guard.children[1]);
    let Op::Let(sum) = inner.op else {
        panic!("shadowing let must be guarded")
    };
    let add = term(inner.children[0]);
    assert_eq!(add.op, Op::Prim(Primitive::Add));
    for (index, &child) in add.children.iter().enumerate() {
        let part = term(child);
        assert_eq!(part.op, Op::Project(index));
        assert_eq!(term(part.children[0]).op, Op::Var(pair));
    }
    let rgb = term(inner.children[1]);
    assert_eq!(term(rgb.children[0]).op, Op::Var(sum));
    assert_eq!(rgb.children[0], rgb.children[1]);
    assert_eq!(rgb.children[2], add.children[1]);
    let uses = |name: &str| {
        script
            .references
            .iter()
            .filter(|(site, _)| &source[site.start..site.end] == name)
            .map(|(_, definition)| definition.start)
            .collect::<Vec<_>>()
    };
    let original = source.find("a, b) =").unwrap();
    let shadow = source.find("a = a").unwrap();
    assert_eq!(uses("a"), [original, shadow, shadow]);
}

#[test]
fn lexical_lets_preserve_arrays_contribution_exits_and_presence_proofs() {
    assert_eq!(
        sample(
            "
        let items = [1, 2, 3];
        let copy = items;
        let total = sum for i in 0..3 {
            let x = copy[i];
            guard x != 2;
            let next = x + 1;
            guard next != 4 else 8;
            next
        };
        rgb(total, len(copy), 0)
    "
        ),
        [10., 3., 0.]
    );
    assert_eq!(
        sample(
            "
        let x = missing;
        let y = x;
        guard is_present(y);
        let i: int = x;
        rgb(i, 1, 1)
    "
        ),
        [0.; 3]
    );
    check(
        "operator Echo {
        input source;
        sample { scan forward source decay 0.5 as light {
            let dimmed = light * 0.5;
            dimmed
        } }
    }",
    )
    .unwrap();
    let source = "fn identity(x: float) -> float { let y = x; y }
        effect Bad { sample {
            let a = identity(1.0);
            guard is_present(a);
            let b = identity(missing);
            let bad: int = b;
            rgb(bad,0,0)
        } }";
    let errors = check(source)
        .err()
        .expect("distinct calls must not share proofs");
    assert!(
        errors
            .iter()
            .any(|e| e.span.start == source.rfind("b;").unwrap() && e.message.contains("missing")),
        "{errors:?}"
    );
}

#[test]
fn strict_bindings_carry_reads_even_when_their_values_are_unused() {
    for (expr, reason) in [
        ("table for i in 0..2 { let unused = pixel.x; i }", "table"),
        ("table for i in 0..2 { let unused = source; i }", "table"),
        (
            "table for i in 0..2 { let unused = sum for j in 0..2 { j }; i }",
            "table",
        ),
        ("table for i in 0..2 { discard(pixel.x) }", "table"),
        (
            "scan forward source decay 0.5 as light { let unused = source; light }",
            "scan sample",
        ),
        (
            "scan forward source decay 0.5 as light { let unused = pixel.x; light }",
            "scan sample",
        ),
    ] {
        let source = format!(
            "fn discard(x: float) -> float {{ let unused = x; 0.0 }}
            operator Bad {{ input source; sample {{ let value = {expr}; #ffffff }} }}"
        );
        let errors = check(&source)
            .err()
            .expect("forbidden read in a strict binding");
        assert!(
            errors.iter().any(|d| d.message.contains(reason)),
            "{expr}: {errors:?}"
        );
    }

    // A tuple constructed before the table may carry both uniform and
    // pixel-dependent fields. Only its width enters the table.
    check(
        "effect Dimensions { sample {
        let (width, x) = { let p = pixel.x; (2, p) };
        let cells = table for i in 0..width { i };
        rgb(cells[0], x, 0)
    } }",
    )
    .unwrap();
}

#[test]
fn a_present_guard_discharges_a_called_helpers_requirement() {
    let source = "
        fn narrow(x: float) -> int { x }
        fn safe(x: float) -> int {
            let copy = x;
            guard is_present(copy) else 0;
            narrow(x)
        }
        fn keep(x: float) -> int {
            let unused = x;
            narrow(3.5)
        }
        effect Guarded { sample { rgb(safe(missing), safe(2.75), keep(missing)) } }
    ";
    let result = donder_reference::observe(&authored(source), &[], Tick(0), 0).unwrap();
    assert_eq!(result.0, [0., 2., 3.].map(Number::new));
    let unguarded = source.replace("guard is_present(copy) else 0;", "");
    let errors = check(&unguarded)
        .err()
        .expect("missing argument to an unguarded helper");
    assert!(
        errors
            .iter()
            .any(|d| d.message.contains("missing")
                && d.span.start == unguarded.find("missing").unwrap()),
        "{errors:?}"
    );
}
