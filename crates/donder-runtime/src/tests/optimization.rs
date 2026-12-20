//! Rewrites of the compiler pipeline (folding, choices, hoisting, early exits,
//! prepared reciprocals), checked by what programs compute and sample.
use super::evaluation::{
    OperatorEvaluation, SampleEvaluation, bind, compile, context, effect, operator, runtime_effect,
};
use super::playback;
use super::std;
use donder_compiler::Residual;
use std::prelude::rust_2024::*;

use super::evaluation::SignalSampler;
use super::evaluation::{RuntimeError, StripWorkspace};
use donder_compiler::ProgramConstants;
use donder_language::SpatialContext;
use donder_language::{FloatUnary, SignalPixel, vm::Instruction, vm::instructions};
use donder_language::{values::Color, values::Value};

const SPATIAL: SpatialContext = SpatialContext {
    position: [0.0; 3],
    min: [0.0; 3],
    max: [0.0; 3],
};

#[test]
fn else_if_chains_choose_per_pixel() {
    let effect = effect(
        "effect Booleans { sample {
            let first = pixel.index == 0;
            let second = pixel.index == 1;
            if first { rgb(1.0, 0.0, 0.0) } else if second { rgb(0.0, 1.0, 0.0) } else { rgb(0.0, 0.0, 1.0) }
        } }",
    );
    let mut workspace = StripWorkspace::default();
    for (pixel, expected) in [
        (0, crate::sampling::rgb(1.0, 0.0, 0.0)),
        (1, crate::sampling::rgb(0.0, 1.0, 0.0)),
        (2, crate::sampling::rgb(0.0, 0.0, 1.0)),
        (0, crate::sampling::rgb(1.0, 0.0, 0.0)),
    ] {
        assert_eq!(
            effect.evaluate(&context(3, pixel, 0), &SPATIAL, &mut workspace),
            expected
        );
    }
}

/// Fails every sample, so a program's result shows whether it sampled.
struct FailOnSample {
    calls: Vec<SignalPixel<i32>>,
}

impl SignalSampler for FailOnSample {
    fn sample_signal(&mut self, _: usize, pixel: SignalPixel<i32>) -> Result<Color, RuntimeError> {
        self.calls.push(pixel);
        Err(RuntimeError {
            message: "observed sample".into(),
        })
    }
}

/// Answers black and records each sample's pixel index.
#[derive(Default)]
struct Times(Vec<i32>);

impl SignalSampler for Times {
    fn sample_signal(&mut self, _: usize, pixel: SignalPixel<i32>) -> Result<Color, RuntimeError> {
        self.0.push(pixel.index().copied().unwrap_or(-1));
        Ok(Color::BLACK)
    }
}

#[test]
fn conditions_sample_only_when_they_decide() {
    for (condition, should_sample) in [
        ("pixel.index == 0 || source == #ffffff", false),
        ("pixel.index != 0 && source == #ffffff", false),
        ("!(pixel.index == 0) || source == #ffffff", true),
        (
            "pixel.index == 0 && (target.count == 1 || source == #ffffff)",
            false,
        ),
        (
            "pixel.index == 0 && (target.count != 1 || source == #ffffff)",
            true,
        ),
    ] {
        let operator = operator(&format!(
            "operator Branch {{ input source; sample {{ if {condition} {{ #ffffff }} else {{ #000000 }} }} }}"
        ));
        let mut sampler = FailOnSample { calls: Vec::new() };
        let result = operator.evaluate_signals(
            &context(1, 0, 0),
            &SPATIAL,
            &mut sampler,
            &mut StripWorkspace::default(),
        );
        assert_eq!(result.is_err(), should_sample, "{condition}");
        assert_eq!(
            sampler.calls.len(),
            usize::from(should_sample),
            "{condition}"
        );
    }
}

#[test]
fn unused_samples_are_never_taken() {
    let operator =
        compile("operator Dead { input source; sample { let unused = source; #000000 } }");
    let instance =
        Residual::apply(&bind(&operator, &[]), ProgramConstants::default(), &[]).unwrap();
    assert_eq!(instance.constant_color(), Some(Color::BLACK));
    let mut sampler = FailOnSample { calls: Vec::new() };
    assert_eq!(
        playback::bind(&instance).evaluate_signals(
            &context(1, 0, 0),
            &SPATIAL,
            &mut sampler,
            &mut StripWorkspace::default()
        ),
        Ok(Color::BLACK)
    );
    assert!(sampler.calls.is_empty());
}

#[test]
fn reductions_sample_only_contributing_iterations_and_exit_early() {
    for (body, calls) in [
        (
            "max for i in 0..10 { guard i < 3; source[i] }",
            vec![0, 1, 2],
        ),
        ("first for i in 0..10 { guard i >= 2; source[i] }", vec![2]),
        ("last for i in 0..10 { guard i < 7; source[i] }", vec![6]),
        (
            "if any for i in 0..10 { source[i] == #000000 } { #ffffff } else { #000000 }",
            vec![0],
        ),
        (
            "if all for i in 0..10 { source[i] != #000000 } { #ffffff } else { #000000 }",
            vec![0],
        ),
        (
            "if all for i in 0..10 { guard i > 4; source[i] != #000000 } { #ffffff } else { #000000 }",
            vec![5],
        ),
    ] {
        let operator = operator(&format!(
            "operator Reduce {{ input source; sample {{ {body} }} }}"
        ));
        let mut sampler = Times::default();
        operator
            .evaluate_signals(
                &context(10, 0, 0),
                &SPATIAL,
                &mut sampler,
                &mut StripWorkspace::default(),
            )
            .unwrap();
        assert_eq!(sampler.0, calls, "{body}");
    }
}

#[test]
fn reductions_of_index_free_bodies_fold() {
    let effect = compile(
        "effect Folded { param n: int in 0..8 = 3; sample {
            let channels = rgb(max for i in 0..n { progress }, first for i in 0..n { 0.375 } else { 0.0 }, min for i in 0..n { pixel.fraction });
            value_or(channels, #ffffff) + sum for i in 0..n { #000000 }
        } }",
    );
    for n in [0, 3] {
        for invocation in [
            playback::lower(&bind(&effect, &[("n", Value::Int(n))])),
            runtime_effect(&effect, &[], &[("n", Value::Int(n))]),
        ] {
            assert!(
                !invocation
                    .program()
                    .bytecode()
                    .instructions()
                    .any(|op| matches!(op, Instruction::Reduce { .. })),
                "n={n}"
            );
            let context = context(3, 1, 0);
            let expected = if n == 0 {
                crate::sampling::rgb(1.0, 0.0, 1.0)
            } else {
                crate::sampling::rgb(context.progress(), 0.375, context.fraction)
            };
            assert_eq!(
                invocation.evaluate(&context, &SPATIAL, &mut StripWorkspace::default()),
                expected,
                "n={n}"
            );
        }
    }
}

#[test]
fn fixed_definitions_fold_to_constant_colors() {
    for (source, expected) in [
        (
            "effect Constant { sample { rgb(0.0, 0.2, 1.0) } }",
            Some(Color::from_bytes([0, 51, 255])),
        ),
        (
            "effect Empty { param n: int in 0..4 = 0; sample { sum for i in 0..n { #ffffff } } }",
            Some(Color::BLACK),
        ),
        (
            "effect Choice { param on: bool = true; sample { if on { #ff0000 } else { rgb(pixel.fraction, 0.0, 0.0) } } }",
            Some(Color::from_bytes([255, 0, 0])),
        ),
        (
            "effect Varying { sample { rgb(progress, 0.0, 0.0) } }",
            None,
        ),
        ("effect Wave { sample { rgb(sin(1.0), 0.0, 0.0) } }", None),
    ] {
        let instance = Residual::apply(
            &bind(&compile(source), &[]),
            ProgramConstants::default(),
            &[],
        )
        .unwrap();
        assert_eq!(instance.constant_color(), expected, "{source}");
        let lowered = playback::bind(&instance);
        let color = lowered.evaluate(&context(4, 1, 0), &SPATIAL, &mut StripWorkspace::default());
        if let Some(expected) = expected {
            assert_eq!(color, expected, "{source}");
            assert!(
                !lowered.program().bytecode().uses_pixel_context(),
                "{source}"
            );
        }
    }
}

#[test]
fn preparation_computes_fixed_values_into_parameter_slots() {
    let effect = compile(
        "effect Tint { param tint: color = #204060; param level: float in 0.0..1.0 = 0.5;
          sample { tint * level } }",
    );
    let expected = crate::sampling::scale_color(Color::from_bytes([0x20, 0x40, 0x60]), 0.5);
    let lowered = playback::lower(&bind(&effect, &[]));
    assert_eq!(lowered.params().values(), [Value::Color(expected)]);
    // The program only reads the computed parameter.
    let bytecode = lowered.program().bytecode();
    assert_eq!(
        bytecode.instructions().collect::<Vec<_>>(),
        [Instruction::Param {
            bank: donder_language::vm::Bank::Color,
            dst: bytecode.result,
            index: 0
        }]
    );
    assert_eq!(
        lowered.evaluate(&context(4, 1, 0), &SPATIAL, &mut StripWorkspace::default()),
        expected
    );
}

#[test]
fn invariant_divisors_divide_correctly_with_either_sign() {
    for denominator in ["max(scale, 0.01)", "-max(scale, 0.01)"] {
        let effect = compile(&format!(
            "effect Divide {{ param scale: float in 0.0..10.0 = 2.0;
            sample {{
                let d = {denominator};
                rgb(sum for i in 0..4 {{ abs(i / d) }} / 10.0, 0.0, 0.0)
            }}
        }}"
        ));
        for invocation in [
            playback::lower(&bind(&effect, &[])),
            runtime_effect(&effect, &[], &[("scale", Value::Float(2.0))]),
        ] {
            assert_eq!(
                invocation
                    .evaluate(&context(1, 0, 0), &SPATIAL, &mut StripWorkspace::default())
                    .to_bytes()[0],
                77,
                "{denominator}"
            );
        }
    }
}

#[test]
fn smoothstep_with_bounded_edges_preserves_boundaries() {
    for (edge0, edge1) in [("0.0", "max(width, 0.01)"), ("max(width, 0.01)", "0.0")] {
        let effect = compile(&format!(
            "effect Smooth {{ param width: float in 0.0..1.0 = 0.75;
            sample {{ rgb(smoothstep({edge0}, {edge1}, pixel.fraction), 0.0, 0.0) }} }}"
        ));
        let fixed = playback::lower(&bind(&effect, &[]));
        let runtime = runtime_effect(&effect, &[], &[("width", Value::Float(0.75))]);
        let mut workspace = StripWorkspace::default();
        for pixel in 0..65 {
            let context = context(65, pixel, 0);
            let (left, right) = if edge0 == "0.0" {
                (0.0, 0.75)
            } else {
                (0.75, 0.0)
            };
            let t = ((context.fraction - left) / (right - left)).clamp(0.0, 1.0);
            let expected = crate::sampling::rgb(t * t * (3.0 - 2.0 * t), 0.0, 0.0);
            for invocation in [&fixed, &runtime] {
                let actual = invocation.evaluate(&context, &SPATIAL, &mut workspace);
                assert!(
                    (actual.red - expected.red).abs() <= 1e-5,
                    "pixel {pixel}: {actual:?} vs {expected:?}"
                );
            }
        }
    }
}

#[test]
fn smoothstep_keeps_varying_edge_semantics() {
    let effect = effect(
        "effect Smooth { sample {
            let edge = pixel.fraction;
            rgb(smoothstep(edge, 0.5, 0.25),
                0.25,
                smoothstep(0.0, 1.0, 0.5))
        } }",
    );
    let mut workspace = StripWorkspace::default();
    for pixel in 0..65 {
        let context = context(65, pixel, 0);
        let edge = context.fraction;
        let t = ((0.25 - edge) / (0.5 - edge)).clamp(0.0, 1.0);
        let expected = crate::sampling::rgb(t * t * (3.0 - 2.0 * t), 0.25, 0.5);
        let actual = effect.evaluate(&context, &SPATIAL, &mut workspace);
        if edge == 0.5 {
            assert!(actual.red.is_nan());
            assert_eq!((actual.green, actual.blue), (0.25, 0.5));
        } else {
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn uniform_smoothstep_runs_in_the_query_block() {
    let effect = compile(
        "effect Smooth { param width: float in 0.0..1.0 = 0.75;
        sample { rgb(smoothstep(0.0, width, time), 0.0, 0.0) } }",
    );
    for invocation in [
        playback::lower(&bind(&effect, &[])),
        runtime_effect(&effect, &[], &[("width", Value::Float(0.75))]),
    ] {
        let bytecode = invocation.program().bytecode();
        assert!(!bytecode.uses_pixel_context());
        let query: Vec<_> = instructions(bytecode.query()).collect();
        assert!(query.iter().any(|op| matches!(
            op,
            Instruction::FloatUnary {
                op: FloatUnary::Smoothstep,
                ..
            }
        )));
        let mut workspace = StripWorkspace::default();
        for frame in [0, 1, 15, 30, 60, 0] {
            let context = context(8, 0, frame);
            let t = (donder_language::time::sample_duration_seconds_f32(context.time) / 0.75)
                .clamp(0.0, 1.0);
            let expected = crate::sampling::rgb(t * t * (3.0 - 2.0 * t), 0.0, 0.0);
            let actual = invocation.evaluate(&context, &SPATIAL, &mut workspace);
            assert!(
                (actual.red - expected.red).abs() <= 1e-5,
                "frame {frame}: {actual:?} vs {expected:?}"
            );
        }
    }
}

#[test]
fn hoisted_reduction_work_keeps_empty_and_filtered_results() {
    let effect = compile(
        "effect Zero { param count: int in -1..4 = 0; sample {
            let d = max(target.count + 1.0, 1.0);
            let last = last for i in 0..count { guard pixel.index == 0; 1.0 / d } else { 0.25 };
            let result = sum for i in 0..count { i / d };
            rgb(last, result / 10.0, 0.0)
        } }",
    );
    for count in [-1, 0, 3, 4] {
        let values = [("count", Value::Int(count))];
        for invocation in [
            playback::lower(&bind(&effect, &values)),
            runtime_effect(&effect, &[], &values),
        ] {
            let mut workspace = StripWorkspace::default();
            for pixel in [0, 1, 0] {
                let color = invocation.evaluate(&context(2, pixel, 0), &SPATIAL, &mut workspace);
                assert_eq!(
                    color.to_bytes()[0],
                    if count > 0 && pixel == 0 { 85 } else { 64 },
                    "count={count} pixel={pixel}"
                );
                assert_eq!(
                    color.to_bytes()[1],
                    match count {
                        3 => 26,
                        4 => 51,
                        _ => 0,
                    },
                    "count={count} pixel={pixel}"
                );
            }
        }
    }
}

#[test]
fn nonfinite_divisors_are_missing() {
    let effect = compile(
        "effect Missing { param divisor: float in 0.0..10.0 = 1.0;
        sample {
            let d = max(divisor, 0.01);
            rgb(value_or(sum for i in 0..4 { i / d }, 0.25), 0.0, 0.0)
        }
    }",
    );
    for (value, expected) in [(2.0, 255), (f32::INFINITY, 64)] {
        let invocation = runtime_effect(&effect, &[], &[("divisor", Value::Float(value))]);
        assert_eq!(
            invocation
                .evaluate(&context(1, 0, 0), &SPATIAL, &mut StripWorkspace::default())
                .to_bytes()[0],
            expected,
            "{value}"
        );
    }
}
