mod calibration;
use criterion::{Criterion, criterion_group, criterion_main};
use donder_language::time::SampleTime;
use donder_test_support::fixtures;
use donder_test_support::fixtures::layered;
use donder_test_support::playback;

use std::hint::black_box;
use std::time::Duration;

fn bench_prepared_playback(c: &mut Criterion) {
    pin_benchmark_thread();
    let mut playbacks = fixtures::cases().map(|(name, source, params)| {
        let invocation = playback::lower(&fixtures::prepared_effect(name, source, params));
        playback::show(512, &invocation, 1, &[]).into_playback()
    });
    // Two adjacent frames in turn, so every evaluation renders a frame rather
    // than returning the one it holds.
    let times = [3_250_000, 3_266_667].map(SampleTime::from_ticks);
    let mut turn = 0;

    c.bench_function("prepared_effect_suite_4x512_pixels", |b| {
        b.iter(|| {
            turn ^= 1;
            for playback in &mut playbacks {
                black_box(playback.evaluate(black_box(times[turn])));
            }
        });
    });

    let mut layered = layered::layered_600().into_playback();
    c.bench_function("prepared_600_pixels_4_layers_3_operators", |b| {
        b.iter(|| {
            turn ^= 1;
            black_box(layered.evaluate(black_box(times[turn])));
        });
    });
}

#[cfg(windows)]
fn pin_benchmark_thread() {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadAffinityMask(thread: *mut c_void, affinity_mask: usize) -> usize;
        fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
    }

    // Logical CPU 0 commonly handles extra OS work. A fixed nonzero CPU also prevents
    // migrations between unlike cores; smaller systems fall back to their final CPU.
    let cpu = std::thread::available_parallelism()
        .map(|count| 2.min(count.get().saturating_sub(1)))
        .unwrap_or(0);
    let thread = unsafe { GetCurrentThread() };
    let previous = unsafe { SetThreadAffinityMask(thread, 1usize << cpu) };
    assert_ne!(previous, 0, "benchmark thread affinity should be set");
    assert_ne!(
        unsafe { SetThreadPriority(thread, 2) },
        0,
        "benchmark thread priority should be raised"
    );
}

#[cfg(target_os = "macos")]
fn pin_benchmark_thread() {
    // macOS has no thread affinity. The user-interactive QoS class keeps the thread on
    // performance cores, so samples are not split between unlike cores.
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }
    assert_eq!(
        unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) },
        0,
        "benchmark thread QoS should be raised"
    );
}

#[cfg(not(any(windows, target_os = "macos")))]
fn pin_benchmark_thread() {}

fn criterion_config() -> Criterion {
    Criterion::default()
        .warm_up_time(Duration::from_secs(3))
        .measurement_time(Duration::from_secs(5))
        .noise_threshold(0.05)
}

criterion_group! {
    name = benches;
    config = criterion_config();
    targets = bench_prepared_playback, calibration::measure
}
criterion_main!(benches);
