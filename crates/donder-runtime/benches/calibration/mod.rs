//! Measure the marginal cost of a VM operation. Paired chains cancel
//! frame, branch, output and setup costs, including the cost of the mask.
use criterion::{Criterion, SamplingMode};
use donder_runtime_types::{
    SampleTime,
    bytecode::{FloatBinary, FloatUnary, Instruction},
};
use donder_test_support::playback;
use std::{hint::black_box, time::Duration};

pub(super) fn measure(c: &mut Criterion) {
    super::pin_benchmark_thread();
    let mut group = c.benchmark_group("vm_cost");
    group
        .sample_size(14)
        .warm_up_time(Duration::from_millis(60))
        .measurement_time(Duration::from_millis(160))
        .sampling_mode(SamplingMode::Flat);
    for (name, formula) in [
        ("basic", "V * pixel.fraction"),
        ("trig", "sin(V)"),
        ("sqrt", "sqrt(V)"),
        ("power", "pow(V, 1.01)"),
    ] {
        for (lanes, runs) in [(8, 1), (64, 1), (128, 1), (64, 32), (64, 8), (32, 16)] {
            for steps in [4, 28] {
                let key = format!("{name}-{lanes}-{runs}-{steps}");
                group.bench_function(key, |b| {
                    let mut value = String::from("pixel.fraction + progress");
                    for _ in 0..steps {
                        value = formula.replace('V', &format!("({value})"));
                    }
                    let guard = if runs == 1 {
                        format!("pixel.index < {lanes}")
                    } else {
                        format!("pixel.index % {} < {}", 128 / runs, lanes / runs)
                    };
                    let source = format!(
                        "effect Cost {{ sample {{ guard {guard}; let v = {value}; rgb(v,v,v) }} }}"
                    );
                    let prog = playback::program(&playback::compile(&source));
                    let measured = prog
                        .program()
                        .bytecode
                        .instructions()
                        .filter(|op| match (name, op) {
                            (
                                "basic",
                                Instruction::FloatBinary {
                                    op: FloatBinary::Multiply,
                                    dst,
                                    ..
                                },
                            )
                            | (
                                "power",
                                Instruction::FloatBinary {
                                    op: FloatBinary::Power,
                                    dst,
                                    ..
                                },
                            )
                            | (
                                "trig",
                                Instruction::FloatUnary {
                                    op: FloatUnary::Sin,
                                    dst,
                                    ..
                                },
                            )
                            | (
                                "sqrt",
                                Instruction::FloatUnary {
                                    op: FloatUnary::Sqrt,
                                    dst,
                                    ..
                                },
                            ) => !dst.is_scalar(),
                            _ => false,
                        })
                        .count();
                    // pixel.fraction also emits a row multiplication.
                    assert_eq!(measured, steps + usize::from(name == "basic"));
                    let mut play = playback::show(128, &prog, 1, &[]).into_playback();
                    let mut t = 0;
                    b.iter(|| {
                        t ^= 1;
                        black_box(play.evaluate(SampleTime::from_ticks(3_000_000 + t * 40_000)));
                    });
                });
            }
        }
    }
    group.finish();
}
