//! Uniform parameter resources evaluated beside per-pixel work. Playback of
//! prepared uniform effects is covered by the `prepared_uniform` integration
//! tests.
use super::evaluation::{SampleEvaluation, bind, compile, context};
use super::playback;
use super::std;
use std::prelude::rust_2024::*;

use super::evaluation::StripWorkspace;
use donder_language::SpatialContext;
use donder_language::values::Value;
use donder_language::{values::Color, values::Gradient};

const SPATIAL: SpatialContext = SpatialContext {
    position: [0.0; 3],
    min: [0.0; 3],
    max: [0.0; 3],
};

#[test]
fn uniform_resource_samples_preserve_branches_and_empty_gradient_defaults() {
    for (source, returns_black) in [
        (
            "effect Guarded { param colors: gradient; param values: array<float>; sample {
                if pixel.index < 0 { colors[progress] } else { rgb(pixel.fraction, progress, values[0]) }
            } }",
            false,
        ),
        (
            "effect Guarded { param colors: gradient; param values: array<float>; sample {
                colors[progress] * values[pixel.index]
            } }",
            true,
        ),
    ] {
        let effect = compile(source);
        let result = playback::lower(&bind(
            &effect,
            &[
                ("colors", Value::Gradient(Gradient { space: donder_language::values::GradientSpace::LinearRgb, stops: vec![] }.into())),
                ("values", Value::Array(vec![].into())),
            ],
        ))
        .evaluate(&context(200, 0, 0), &SPATIAL, &mut StripWorkspace::default());
        if returns_black {
            assert_eq!(result, Color::BLACK);
        } else {
            assert_eq!(
                result,
                crate::sampling::rgb(0.0, context(200, 0, 0).progress(), 0.0)
            );
        }
    }
}
