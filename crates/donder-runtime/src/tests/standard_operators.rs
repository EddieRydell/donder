use super::evaluation::{OperatorEvaluation, PixelContext, bind};
use super::playback;
use super::std;
use std::prelude::rust_2024::*;
const SPATIAL: donder_language::SpatialContext = donder_language::SpatialContext {
    position: [0.0; 3],
    min: [0.0; 3],
    max: [0.0; 3],
};

use super::evaluation::RuntimeError;
use super::evaluation::SignalSampler;
use super::evaluation::StripWorkspace;
use crate::dsl::RunContext;
use donder_frontend::check_script;
use donder_language::SignalPixel;
use donder_language::surface::CheckedDefinition;
use donder_language::time::SampleDuration;
use donder_language::values::Color;
use donder_language::values::Value;

fn rgb(red: u8, green: u8, blue: u8) -> Color {
    Color::from_bytes([red, green, blue])
}

/// Each input's color.
struct Inputs<F>(F);

impl<F: Fn(usize) -> Color> SignalSampler for Inputs<F> {
    fn sample_signal(&mut self, input: usize, _: SignalPixel<i32>) -> Result<Color, RuntimeError> {
        Ok((self.0)(input))
    }
}

fn library() -> Vec<CheckedDefinition> {
    check_script(include_str!(
        "../../../../examples/starter/operators/standard.donder"
    ))
    .unwrap()
    .script
    .into_definitions()
}

fn sample(
    operators: &[CheckedDefinition],
    name: &str,
    overrides: &[(&str, Value)],
    source: impl Fn(usize) -> Color,
) -> Color {
    let operator = operators
        .iter()
        .find(|operator| operator.name().as_str() == name)
        .unwrap();
    let invocation = playback::lower(&bind(operator, overrides));
    observe(&invocation, source)
}

fn observe(
    invocation: &donder_language::vm::BoundProgram,
    source: impl Fn(usize) -> Color,
) -> Color {
    invocation
        .evaluate_signals(
            &PixelContext {
                run: RunContext {
                    origin: donder_language::time::SampleTime::from_ticks(0),
                    time: SampleDuration::from_ticks(0),
                    duration: SampleDuration::from_ticks(10_000_000),
                    frame_rate: 40.0,
                    pixel_count: 1,
                },
                index: 0,
                fraction: 0.0,
            },
            &SPATIAL,
            &mut Inputs(source),
            &mut StripWorkspace::default(),
        )
        .unwrap()
}

#[test]
fn standard_color_operators_match_expected_channels() {
    let operators = library();
    let inputs = |index: usize| [rgb(200, 100, 50), rgb(128, 255, 0)][index];
    for (name, params, expected) in [
        ("Max", vec![], rgb(200, 255, 50)),
        ("Add", vec![], rgb(255, 255, 50)),
        ("Multiply", vec![], rgb(100, 100, 0)),
        ("IntensityModulate", vec![], rgb(200, 100, 50)),
        ("Dim", vec![("amount", Value::Float(0.5))], rgb(100, 50, 25)),
        ("Invert", vec![], rgb(55, 155, 205)),
        (
            "Colorize",
            vec![("tint", Value::Color(rgb(255, 128, 0)))],
            rgb(200, 100, 0),
        ),
    ] {
        assert_eq!(
            sample(&operators, name, &params, inputs).to_bytes(),
            expected.to_bytes(),
            "{name}"
        );
    }
}

#[test]
fn field_observations_agree_with_core_before_and_after_optimization() {
    use donder_compiler::Observation;
    use donder_language::scalar::Context;

    struct Input(Color);
    impl Observation for Input {
        fn context(&self, name: Context) -> Option<Value> {
            match name {
                Context::Time => Some(Value::Float(0.0)),
                Context::PixelIndex => Some(Value::Int(0)),
                Context::TargetCount => Some(Value::Int(1)),
                _ => None,
            }
        }
        fn signal(&self, input: u32, index: usize) -> Option<Color> {
            assert_eq!((input, index), (0, 0));
            Some(self.0)
        }
    }
    let input = Input(Color {
        red: f32::NAN,
        green: 1.0,
        blue: 0.5,
    });
    for (expression, expected) in [
        (
            "{ let a = table for i in 2147483647..-2 { i }; rgb(len(a), a[0], 0.0) }",
            Color::BLACK,
        ),
        (
            "{ let a = table sum for i in 5..7 { i }; let b = if time > 0.0 { [1] } else { a }; rgb(len(b), b[-1], b[9]) }",
            Color {
                red: 3.0,
                green: 0.0,
                blue: 11.0,
            },
        ),
        (
            "scan forward source decay 0.5 as light { if time > 5.0 { light } else { #000000 } }",
            Color::BLACK,
        ),
        (
            "scan backward source decay 0.5 as light { light * time }",
            rgb(255, 0, 0),
        ),
        (
            "sum for i in -1..=1 around source as light { guard time > 5.0; light }",
            Color::BLACK,
        ),
        (
            "sum for i in -1..=1 around source as light { light * time }",
            rgb(255, 0, 0),
        ),
        (
            "sum for i in -1..=1 around source as light { if i == 0 { #000000 } else { light } }",
            Color::BLACK,
        ),
    ] {
        let script = format!(
            "operator Test {{ input source; sample {{ let x = {expression}; value_or(x, #ff0000) }} }}"
        );
        let defs = check_script(&script).unwrap().script.into_definitions();
        let d = &defs[0];
        let reference = donder_compiler::reference(d, vec![]).unwrap();
        assert_eq!(reference.sample(&input), Some(expected), "{expression}");
        let baseline = donder_compiler::compile_baseline(d)
            .unwrap()
            .bind(vec![])
            .unwrap();
        let optimized = playback::lower(&bind(d, &[]));
        for program in [baseline, optimized] {
            assert_eq!(observe(&program, |_| input.0), expected, "{expression}");
        }
    }
}
