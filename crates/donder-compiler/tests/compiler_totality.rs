use donder_compiler::{ProgramConstants, Residual};
use donder_frontend::check_script;
use donder_language::{
    AutomationBinding, BindingError, Shared, surface::Invocation, surface::ParamDecl,
    time::SampleDuration, time::SampleTime, values::Color, values::Curve, values::CurvePoint,
    values::Gradient, values::GradientStop, values::Marks, values::Type, values::Value,
};

/// Guards, reductions with parameter and array bounds, array literals,
/// shadowing lets and integer powers.
const EFFECT_TEMPLATE: &str = "effect Probe {
  param amount: float in 0.0..1.0 = 0.5;
  param count: int in 1..8 = 3;
  param mode: enum { A, B } = A;
  param colors: array<gradient>;
  sample {
    let x = if mode == B { 1.0 - pixel.fraction } else { pixel.fraction };
    let x = x * amount;
    guard x > 0.1;
    let level = [0.25, 0.5, 1.0][pixel.index % 3];
    guard level < 0.9 else #ff0000;
    max for i in 0..count { colors[i][x] * pow(amount, i) * level }
  }
}";

/// Current, local and global signal samples, inside and outside
/// reductions.
const OPERATOR_TEMPLATE: &str = "operator Probe {
  input source;
  input other;
  param gain: float in 0.0..1.0 = 0.5;
  param taps: int in 1..4 = 2;
  sample {
    let mirrored = source[target.count - 1 - pixel.index];
    let neighbor = other[pixel.index + 1];
    let echo = sum for tap in 1..=taps { source[pixel.index - tap] * pow(gain, tap) };
    guard intensity(source) < 0.99 else source;
    max(max(source, mirrored), neighbor + echo)
  }
}";

/// Event queries, `first`/`last`/`any`/`all` reductions bounded by `len()`,
/// curves and randomness.
const MARKS_TEMPLATE: &str = "effect Probe {
  param beats: marks;
  param shape: curve in 0.0..1.0;
  param tint: color = #20ff40;
  param decay: float in 0.01..10.0 = 0.5;
  param seed: float in 0.0..1000.0 = 0.0;
  sample {
    let hit = mark_at(beats, mark_last_index(beats, time));
    guard !is_nan(hit);
    let age = time - hit;
    guard age >= 0.0 && age < decay;
    let next = first for i in 0..len(beats) { guard mark_at(beats, i) > hit; mark_at(beats, i) } else { duration };
    let prior = last for i in 0..len(beats) { guard mark_at(beats, i) < hit; i } else { -1 };
    let lit = (any for i in 0..len(beats) { mark_at(beats, i) <= time }) && (all for j in 0..=2 { j < 3 });
    guard lit;
    let section = pixel.index / 3;
    let sparkle = rand((seed + hit * 1000.0) * 31.0 + section);
    hsv(hue(tint) + sparkle, 1.0, shape[age / decay]) * value_or(next - hit, 1.0) * (prior + 2)
  }
}";

#[test]
fn templates_compile_and_lower() {
    for template in templates() {
        // Empty, populated and automated values, each with and without
        // instance constants.
        assert_eq!(compile_and_lower(template), Some(6), "{template}");
    }
}

fn templates() -> [&'static str; 3] {
    [EFFECT_TEMPLATE, OPERATOR_TEMPLATE, MARKS_TEMPLATE]
}

/// Compile `source` and lower every instance of the definitions it declares,
/// as preparation would, including (for operators) after black-input folding
/// and fusion. Returns the number of instances lowered, or `None` when the
/// source does not compile.
fn compile_and_lower(source: &str) -> Option<usize> {
    let mut lowered = 0;
    for definition in check_script(source).ok()?.script.into_definitions() {
        let invoke = |values, automation| definition.invoke(values, automation);
        for invocation in invocations(definition.params(), invoke) {
            for constants in constants() {
                let instance = Residual::apply(&invocation, constants, &[]).unwrap();
                let _ = instance.lower();
                for input in 0..instance.inputs() {
                    let _ = instance.with_black_input(input).lower();
                    if let Some(fused) = instance.fuse_input(input, &instance) {
                        let _ = fused.lower();
                    }
                }
                lowered += 1;
            }
        }
    }
    Some(lowered)
}

/// Bind declared defaults with empty and with populated required values, and
/// once more with every automatable parameter automated. A mutated range may
/// reject a value; that is a binding error, not a panic.
fn invocations(
    params: &[ParamDecl],
    invoke: impl Fn(Vec<Value>, Box<[AutomationBinding]>) -> Result<Invocation, BindingError>,
) -> Vec<Invocation> {
    let values = |populated: bool| {
        params
            .iter()
            .map(|param| match &param.default {
                Some(value) => value.clone(),
                None if populated => populated_value(&param.ty),
                None => param.ty.default_value(),
            })
            .collect::<Vec<_>>()
    };
    let automation = params
        .iter()
        .enumerate()
        .filter_map(|(index, param)| {
            Some(AutomationBinding {
                source: donder_language::AutomationSource::Curve {
                    start: SampleTime::from_ticks(0),
                    duration: SampleDuration::from_ticks(2_000_000),
                    curve: Shared::new(ramp()),
                },
                mapping: param.automation_mapping()?,
                param_index: index as u16,
            })
        })
        .collect();
    [
        (values(false), Box::default()),
        (values(true), Box::default()),
        (values(true), automation),
    ]
    .into_iter()
    .filter_map(|(values, automation)| invoke(values, automation).ok())
    .collect()
}

fn ramp() -> Curve {
    Curve {
        points: vec![
            CurvePoint {
                position: 0.0,
                value: 0.0,
            },
            CurvePoint {
                position: 1.0,
                value: 1.0,
            },
        ],
    }
}

fn populated_value(ty: &Type) -> Value {
    match ty {
        Type::Marks => Value::Marks(Shared::new(Marks::new(
            [250_000, 500_000, 1_250_000].map(SampleDuration::from_ticks),
        ))),
        Type::Curve => Value::Curve(Shared::new(ramp())),
        Type::Gradient => Value::Gradient(Shared::new(Gradient {
            space: donder_language::values::GradientSpace::LinearRgb,
            stops: vec![
                GradientStop {
                    position: 0.0,
                    color: Color::BLACK,
                },
                GradientStop {
                    position: 1.0,
                    color: Color::from_bytes([255, 128, 0]),
                },
            ],
        })),
        Type::Array(item) => {
            Value::Array(Shared::from([populated_value(item), populated_value(item)]))
        }
        ty => ty.default_value(),
    }
}

fn constants() -> [ProgramConstants; 2] {
    [
        ProgramConstants::default(),
        ProgramConstants {
            pixel_count: Some(7),
            duration_seconds: Some(2.0),
        },
    ]
}

#[test]
fn deeply_nested_source_reports_a_diagnostic() {
    let nested_type = format!(
        "effect Probe {{ param values: {}int{}; sample {{ #000000 }} }}",
        "array<".repeat(512),
        ">".repeat(512)
    );
    let nested_unary = format!(
        "effect Probe {{ sample {{ rgb({}1, 0.0, 0.0) }} }}",
        // Spaced, because `--` starts a comment.
        "- ".repeat(512)
    );
    let nested_parentheses = format!(
        "effect Probe {{ sample {{ rgb({}1{}, 0.0, 0.0) }} }}",
        "(".repeat(512),
        ")".repeat(512)
    );
    let nested_blocks = format!(
        "effect Probe {{ sample {{ {}#000000{} }} }}",
        "if pixel.fraction > 0.5 { ".repeat(512),
        " } else { #000000 }".repeat(512)
    );
    let nested_reductions = format!(
        "effect Probe {{ sample {{ {}#000000{} }} }}",
        "max for i in 0..2 { ".repeat(512),
        " }".repeat(512)
    );
    // A chain parses in a loop but nests its syntax tree.
    let long_chain = format!(
        "effect Probe {{ sample {{ rgb(pixel.fraction{}, 0.0, 0.0) }} }}",
        " + pixel.fraction".repeat(100_000)
    );

    // Rejection must fit the smallest host stack, a 1 MiB main thread.
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            for source in [
                nested_type,
                nested_unary,
                nested_parentheses,
                nested_blocks,
                nested_reductions,
                long_chain,
            ] {
                let Err(diagnostics) = check_script(&source) else {
                    panic!("nesting must be rejected: {}", &source[..64]);
                };
                assert!(
                    diagnostics
                        .iter()
                        .any(|diagnostic| diagnostic.message.contains("nesting")),
                    "missing nesting diagnostic: {diagnostics:?}"
                );
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
