//! Criterion workloads for end-to-end preparation and individual playback stages.
use criterion::{Criterion, criterion_group, criterion_main};

mod workloads;

fn benchmark(c: &mut Criterion) {
    workloads::run(c);
}

criterion_group!(benches, benchmark);
criterion_main!(benches);
