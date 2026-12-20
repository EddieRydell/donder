use super::evaluation::{PixelContext, SampleEvaluation, bind};
use super::playback;
use super::std;
use std::prelude::rust_2024::*;
const SPATIAL: donder_language::SpatialContext = donder_language::SpatialContext {
    position: [0.0; 3],
    min: [0.0; 3],
    max: [0.0; 3],
};

use super::evaluation::StripWorkspace;
use crate::dsl::RunContext;
use donder_frontend::check_script;
use donder_language::values::Value;
use donder_language::{
    time::SampleDuration, values::Color, values::Curve, values::CurvePoint, values::Gradient,
    values::GradientStop,
};

#[test]
fn standard_pulse_obeys_linear_falloff_without_an_extra_envelope() {
    let pulse = check_script(include_str!(
        "../../../../examples/starter/effects/standard.donder"
    ))
    .unwrap()
    .script
    .into_definitions()
    .into_iter()
    .find(|effect| effect.name().as_str() == "Pulse")
    .unwrap();
    let invocation = playback::lower(&bind(
        &pulse,
        &[
            (
                "gradient",
                Value::Gradient(
                    Gradient {
                        space: donder_language::values::GradientSpace::LinearRgb,
                        stops: vec![GradientStop {
                            position: 0.0,
                            color: Color::from_bytes([255, 255, 255]),
                        }],
                    }
                    .into(),
                ),
            ),
            (
                "pulse_shape",
                Value::Curve(
                    Curve {
                        points: vec![
                            CurvePoint {
                                position: 0.0,
                                value: 1.0,
                            },
                            CurvePoint {
                                position: 1.0,
                                value: 0.0,
                            },
                        ],
                    }
                    .into(),
                ),
            ),
        ],
    ));
    for (progress, brightness) in [(0.0, 255), (0.25, 191), (0.5, 128), (0.75, 64), (1.0, 0)] {
        let color = invocation.evaluate(
            &PixelContext {
                run: RunContext {
                    origin: donder_language::time::SampleTime::from_ticks(0),
                    time: SampleDuration::from_ticks((progress * 1_000_000.0) as u32),
                    duration: SampleDuration::from_ticks(1_000_000),
                    frame_rate: 40.0,
                    pixel_count: 1,
                },
                index: 0,
                fraction: 0.0,
            },
            &SPATIAL,
            &mut StripWorkspace::default(),
        );
        assert_eq!(color.to_bytes(), [brightness; 3], "progress={progress}");
    }
}
