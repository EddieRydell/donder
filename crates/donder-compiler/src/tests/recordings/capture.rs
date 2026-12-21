//! Decode the portable samples and the optional, complete local captures.
//! The dimensions and offsets in the recordings are independent of the VM.
use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct Suite {
    cases: Vec<Case>,
}
#[derive(Deserialize)]
pub(super) struct Case {
    pub(super) project: String,
    pub(super) name: String,
    pub(super) shape: [usize; 4],
    pub(super) observations: Vec<Observation>,
}
type Sample = (usize, Option<f32>, Option<f32>, Option<f32>);

#[derive(Deserialize)]
pub(super) struct Observation {
    pub(super) tick: u32,
    pub(super) samples: Vec<Sample>,
    pub(super) bytes: (usize, String),
}

impl Case {
    pub(super) fn load(name: &str) -> Self {
        let suite: Suite =
            serde_json::from_str(include_str!("../../../../../docs/spec/observations.json"))
                .unwrap();
        suite
            .cases
            .into_iter()
            .find(|case| case.name == name)
            .unwrap()
    }

    pub(super) fn compare(&self, dims: &Dimensions, run: &mut Replay<'_>, report: &mut Report) {
        let ticks: Vec<_> = self.observations.iter().map(|row| row.tick).collect();
        let frames = run.series(&ticks, 1);
        for (row, frame) in self.observations.iter().zip(frames) {
            for &(at, r, g, b) in &row.samples {
                report.logical(row.tick, at, [r, g, b], frame.colors[at]);
            }
            let (start, hex) = &row.bytes;
            let (pairs, tail) = hex.as_bytes().as_chunks::<2>();
            assert!(tail.is_empty());
            for (i, pair) in pairs.iter().enumerate() {
                let byte = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
                report.packed(row.tick, start + i, byte, frame.packed[start + i]);
            }
        }
        report.finish("portable");

        let path = root()
            .join("target/rewrite-oracle")
            .join(format!("{}.bin", self.name));
        if !path.try_exists().unwrap() {
            eprintln!("{} portable only; local recording absent", self.name);
            return;
        }
        let data = fs_err::read(path).unwrap();
        let size =
            4 * (3 + dims.fixtures.len() + dims.ports.len()) + 12 * self.shape[1] + self.shape[3];
        let records = data.chunks_exact(size);
        assert!(records.remainder().is_empty());
        assert_eq!(records.len(), if self.name == "jam" { 16 } else { 38 });
        let ticks: Vec<_> = records.clone().map(|mut row| word(&mut row)).collect();
        let frames = run.series(&ticks, 6);
        let mut at_second = None;
        for (mut input, frame) in records.zip(frames) {
            let tick = word(&mut input);
            let fixture_count = word(&mut input) as usize;
            let outputs = word(&mut input) as usize;
            assert_eq!(fixture_count, dims.fixtures.len());
            assert_eq!(outputs, dims.ports.len());
            for &n in dims.fixtures.iter().chain(&dims.ports) {
                assert_eq!(
                    word(&mut input) as usize,
                    n,
                    "{} tick {tick} shape",
                    self.name
                );
            }
            for (at, &color) in frame.colors.iter().enumerate() {
                let rgb = std::array::from_fn(|_| {
                    let v = f32::from_bits(word(&mut input));
                    v.is_finite().then_some(v)
                });
                report.logical(tick, at, rgb, color);
            }
            let (expected, tail) = input.split_at(frame.packed.len());
            for (at, (&a, &b)) in expected.iter().zip(&frame.packed).enumerate() {
                report.packed(tick, at, a, b);
            }
            // Prior captures held a cached frame across this exact pair.
            // Both queries above still have to match fresh evaluation.
            if tick == 1_000_000 {
                at_second = Some(frame);
            } else if tick == 1_000_001 {
                let prev = at_second.take().unwrap();
                let changed = prev
                    .colors
                    .iter()
                    .zip(frame.colors)
                    .filter(|(a, b)| **a != *b)
                    .count();
                let bytes = prev
                    .packed
                    .iter()
                    .zip(frame.packed)
                    .filter(|(a, b)| **a != *b)
                    .count();
                eprintln!(
                    "{} adjacent microseconds changed {changed} pixels and {bytes} output bytes",
                    self.name
                );
            }
            assert!(tail.is_empty());
        }
        report.finish("local");
    }
}

fn word(input: &mut &[u8]) -> u32 {
    let (head, tail) = input.split_at(4);
    *input = tail;
    u32::from_le_bytes(head.try_into().unwrap())
}
