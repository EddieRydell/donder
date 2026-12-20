//! Mixed playback workload: four independently evaluated layers, followed by
//! hue adjustment, partial desaturation, and output dimming.
use crate::playback::{build, definition, invoke, timing};
use donder_compiler::{ProgramConstants, Residual};
use donder_language::{time::SampleTime, values::Value};
use donder_runtime::PreparedShow;

pub fn layered_600() -> PreparedShow {
    let constants = ProgramConstants {
        pixel_count: Some(600),
        duration_seconds: Some(8.0),
    };
    let effects = crate::fixtures::cases().map(|(name, source, params)| {
        crate::playback::bind(
            &Residual::apply(
                &crate::fixtures::prepared_effect(name, source, params),
                constants,
                &[],
            )
            .unwrap(),
        )
    });
    let source = include_str!("../../../../examples/starter/operators/standard.donder");
    let operators = [
        ("HueShift", vec![("shift", Value::Float(0.13))]),
        ("Grayscale", vec![("amount", Value::Float(0.5))]),
        ("Dim", vec![("amount", Value::Float(0.8))]),
    ]
    .map(|(name, values)| {
        Residual::apply(
            &invoke(&definition(source, name), &values),
            ProgramConstants {
                pixel_count: None,
                ..constants
            },
            &[],
        )
        .unwrap()
    });
    // Each operator consumes only the previous one, so preparation fuses the chain.
    let mut fused: Vec<Residual> = Vec::new();
    for operator in operators {
        if let Some(source) = fused.last()
            && let Some(operator) = operator.fuse_input(0, source)
        {
            *fused.last_mut().unwrap() = operator;
        } else {
            fused.push(operator);
        }
    }
    let fused: Vec<_> = fused.iter().map(crate::playback::bind).collect();
    let session = timing(8_000_000);
    let duration = session.duration();
    build(600, session, |builder, target| {
        let layers = effects
            .iter()
            .map(|program| {
                let clip = builder.clip(None, program, SampleTime::from_ticks(0), duration, target);
                builder.layer(true, [clip])
            })
            .collect::<Vec<_>>();
        let mut signal = builder.mix(layers);
        for operator in &fused {
            signal = builder.operator(operator, None, |_| signal);
        }
        Some(signal)
    })
}
