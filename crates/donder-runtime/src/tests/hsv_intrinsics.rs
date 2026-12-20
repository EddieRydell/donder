use super::evaluation::{
    OperatorEvaluation, SampleEvaluation, SignalSampler, bind, compile, one_pixel,
};
use super::playback;
use super::std;
use std::prelude::rust_2024::*;
const SPATIAL: donder_language::SpatialContext = donder_language::SpatialContext {
    position: [0.0; 3],
    min: [0.0; 3],
    max: [0.0; 3],
};

use super::evaluation::RuntimeError;
use super::evaluation::StripWorkspace;
use donder_frontend::check_script;
use donder_language::SignalPixel;
use donder_language::values::Color;
use donder_language::values::Value;

fn color(bytes: [u8; 3]) -> Color {
    Color::from_bytes(bytes)
}

struct ConstantSignal(Color);
impl SignalSampler for ConstantSignal {
    fn sample_signal(
        &mut self,
        _input: usize,
        _pixel: SignalPixel<i32>,
    ) -> Result<Color, RuntimeError> {
        Ok(self.0)
    }
}

#[test]
fn hsv_intrinsics_require_exactly_one_color() {
    for name in ["hue", "saturation", "intensity"] {
        for args in ["", "0.5", "true", "#ffffff, #000000"] {
            let source = format!("effect Invalid {{ sample {{ rgb({name}({args}), 0.0, 0.0) }} }}");
            assert!(check_script(&source).is_err(), "{source}");
        }
    }
}

#[test]
fn hsv_components_of_colors_execute_and_fold_alike() {
    let fixed = compile(
        "effect Components { param c: color = #000000; sample { rgb(hue(c), saturation(c), intensity(c)) } }",
    );
    // A color selected per pixel is left to the VM.
    let selected = compile(
        "effect Components { param cs: array<color>; sample {
            let c = cs[pixel.index];
            rgb(hue(c), saturation(c), intensity(c))
        } }",
    );
    let mut workspace = StripWorkspace::default();
    for (input, output) in [
        ([255, 0, 0], [0, 255, 255]),
        ([255, 255, 0], [43, 255, 255]),
        ([0, 255, 0], [85, 255, 255]),
        ([0, 255, 255], [128, 255, 255]),
        ([0, 0, 255], [170, 255, 255]),
        ([255, 0, 255], [213, 255, 255]),
        ([128, 64, 96], [234, 128, 128]),
        ([128, 128, 128], [0, 0, 128]),
        ([0, 0, 0], [0, 0, 0]),
    ] {
        let value = Value::Color(color(input));
        let fixed = playback::lower(&bind(&fixed, &[("c", value.clone())]));
        let selected = playback::lower(&bind(
            &selected,
            &[("cs", Value::Array(vec![value].into()))],
        ));
        for invocation in [fixed, selected] {
            assert_eq!(
                invocation
                    .evaluate(&one_pixel(0.0), &SPATIAL, &mut workspace)
                    .to_bytes(),
                output,
                "{input:?}"
            );
        }
    }
}

#[test]
fn standard_hue_shift_preserves_value_and_saturation_and_wraps() {
    let operator = check_script(include_str!(
        "../../../../examples/starter/operators/standard.donder"
    ))
    .unwrap()
    .script
    .into_definitions()
    .into_iter()
    .find(|op| op.name().as_str() == "HueShift")
    .unwrap();
    let mut workspace = StripWorkspace::default();
    for (input, shift, output) in [
        ([255, 0, 0], 1.0 / 6.0, [255, 255, 0]),
        ([255, 0, 0], 5.0 / 6.0, [255, 0, 255]),
        ([0, 255, 0], 1.0 / 3.0, [0, 0, 255]),
        ([0, 0, 255], 1.0 / 3.0, [255, 0, 0]),
        ([128, 64, 64], 0.5, [64, 128, 128]),
        ([1, 2, 3], 0.5, [3, 2, 1]),
        ([128, 128, 128], 0.75, [128, 128, 128]),
        ([0, 0, 0], 0.25, [0, 0, 0]),
        ([255, 255, 255], 0.25, [255, 255, 255]),
        ([17, 93, 201], 0.0, [17, 93, 201]),
        ([17, 93, 201], 1.0, [17, 93, 201]),
    ] {
        let invocation = playback::lower(&bind(&operator, &[("shift", Value::Float(shift))]));
        let actual = invocation
            .evaluate_signals(
                &one_pixel(0.0),
                &SPATIAL,
                &mut ConstantSignal(color(input)),
                &mut workspace,
            )
            .unwrap();
        assert_eq!(actual.to_bytes(), output, "input={input:?}, shift={shift}");
    }
}
