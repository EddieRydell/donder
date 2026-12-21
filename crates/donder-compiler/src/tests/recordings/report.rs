//! Component presence is separate from numerical error. Group review
//! witnesses by tick, fixture and logical or physical channel.
use super::*;
use std::{collections::BTreeMap, io::Write};

#[derive(Clone, Copy, Default)]
struct Counts {
    checked: usize,
    changed: usize,
    missing: usize,
    maximum: f32,
    witness: usize,
    expected: Option<f32>,
    actual: Option<f32>,
}
#[test]
fn flags_separate_presence_and_strict_thresholds() {
    let mut sample = Counts::default();
    assert!(!sample.check(0, None, None, 0.));
    assert!(sample.check(1, Some(0.), None, 1.));
    assert!(sample.check(2, None, Some(0.), 1.));
    assert!(!sample.check(3, Some(0.), Some(1.), 1.));
    assert!(sample.check(4, Some(0.), Some(2.), 1.));
    assert_eq!(
        (
            sample.checked,
            sample.missing,
            sample.changed,
            sample.maximum
        ),
        (5, 2, 3, 2.)
    );
}

impl Counts {
    fn check(&mut self, at: usize, a: Option<f32>, b: Option<f32>, tolerance: f32) -> bool {
        self.checked += 1;
        if self.checked == 1 {
            self.witness = at;
            self.expected = a;
            self.actual = b;
        }
        let (missing, delta) = match (a, b) {
            (Some(x), Some(y)) => (false, (x - y).abs()),
            (None, None) => return false,
            _ => (true, 0.),
        };
        let flag = missing || delta > tolerance;
        if (missing && self.missing == 0) || delta > self.maximum || (flag && self.changed == 0) {
            self.witness = at;
            self.expected = a;
            self.actual = b;
        }
        self.maximum = self.maximum.max(delta);
        self.changed += usize::from(flag);
        self.missing += usize::from(missing);
        flag
    }
}

pub(super) struct Report<'a> {
    case: &'a str,
    names: &'a [String],
    pixels: &'a [donder_ir::Pixel],
    addresses: Vec<Option<(usize, usize)>>,
    logical: Counts,
    packed: Counts,
    groups: BTreeMap<(u32, usize, &'static str), Counts>,
    reviewed: usize,
    failures: usize,
}

impl<'a> Report<'a> {
    pub(super) fn new(
        case: &'a str,
        names: &'a [String],
        built: &'a Built,
        show: &donder_ir::Show,
    ) -> Self {
        let mut addresses = vec![None; show.outputs.iter().sum()];
        for route in &show.routes {
            let mut at = show.outputs[..route.output].iter().sum::<usize>() + route.offset;
            for &pixel in &route.pixels {
                for channel in 0..route.encoding.width() {
                    addresses[at] = Some((pixel, channel));
                    at += 1;
                }
            }
        }
        Self {
            case,
            names,
            pixels: built.program.definitions().pixels(),
            addresses,
            logical: Counts::default(),
            packed: Counts::default(),
            groups: BTreeMap::new(),
            reviewed: 0,
            failures: 0,
        }
    }

    // Reviewed in docs/spec/acceptance.md. Keep the raw flags and maxima.
    // Verify both sides of this single observation exactly, including
    // fixture identity, channel presence, the blue overlay and routing.
    fn level_stairs(&self, tick: u32, pixel: usize) -> bool {
        if self.case != "fireflies_2026" || tick != 64_222_312 || !(18608..18614).contains(&pixel) {
            return false;
        }
        let p = self.pixels[pixel];
        assert_eq!(self.names[p.fixture as usize], "stairs_01");
        assert_eq!(p.local as usize, pixel - 18608);
        true
    }
    pub(super) fn logical(&mut self, tick: u32, at: usize, rgb: [Option<f32>; 3], actual: Color) {
        if self.level_stairs(tick, at) {
            assert_eq!(rgb, [0.304065, 0.15262873, 1.].map(Some));
            assert_eq!(actual.0, [0., 0., 1.].map(Number::new));
            self.reviewed += 2;
        }
        for (channel, (a, v)) in rgb.into_iter().zip(actual.0).enumerate() {
            let b = v.get();
            let tolerance = 1. / 255. + 1e-5 * a.unwrap_or_default().abs();
            self.logical.check(at, a, b, tolerance);
            let fixture = self.pixels[at].fixture as usize;
            let label = ["red", "green", "blue"][channel];
            self.groups
                .entry((tick, fixture, label))
                .or_default()
                .check(at, a, b, tolerance);
        }
    }
    pub(super) fn packed(&mut self, tick: u32, at: usize, expected: u8, actual: u8) {
        if let Some((pixel, channel)) = self.addresses[at]
            && self.level_stairs(tick, pixel)
        {
            assert_eq!(at, 64257 + 3 * (pixel - 18608) + channel);
            assert_eq!(expected, [78, 39, 255][channel]);
            assert_eq!(actual, [0, 0, 255][channel]);
            self.reviewed += usize::from(channel < 2);
        }
        let a = Some(f32::from(expected));
        let b = Some(f32::from(actual));
        self.packed.check(at, a, b, 1.);
        let (fixture, label) = self.addresses[at].map_or((usize::MAX, "unpatched"), |(p, c)| {
            (
                self.pixels[p].fixture as usize,
                ["byte0", "byte1", "byte2", "byte3"][c],
            )
        });
        self.groups
            .entry((tick, fixture, label))
            .or_default()
            .check(at, a, b, 1.);
    }
    pub(super) fn finish(&mut self, kind: &str) {
        let l = std::mem::take(&mut self.logical);
        let b = std::mem::take(&mut self.packed);
        let reviewed = std::mem::take(&mut self.reviewed);
        let stairs = self.case == "fireflies_2026" && kind == "local";
        assert_eq!(reviewed, if stairs { 24 } else { 0 });
        self.failures += l.changed + b.changed - reviewed;
        eprintln!(
            "{} {kind} logical={}/{} changed-presence={} max={} packed={}/{} max={} reviewed={reviewed}",
            self.case, l.changed, l.checked, l.missing, l.maximum, b.changed, b.checked, b.maximum
        );
        if !self.groups.is_empty() {
            let dir = root().join("target/rebuild");
            fs_err::create_dir_all(&dir).unwrap();
            let dest = dir.join(format!("{}-{kind}.tsv", self.case));
            let mut file = std::io::BufWriter::new(fs_err::File::create(&dest).unwrap());
            writeln!(
                file,
                "case\ttick\tfixture\tchannel\tchecked\tflags\tpresence\tmax\tflat_index\texpected\tactual"
            )
            .unwrap();
            let mut shown = 0;
            for ((tick, id, ch), stats) in std::mem::take(&mut self.groups) {
                let name = self.names.get(id).map_or("unpatched", String::as_str);
                let line = format!(
                    "{}\t{tick}\t{name}\t{ch}\t{}\t{}\t{}\t{}\t{}\t{:?}\t{:?}",
                    self.case,
                    stats.checked,
                    stats.changed,
                    stats.missing,
                    stats.maximum,
                    stats.witness,
                    stats.expected,
                    stats.actual
                );
                writeln!(file, "{line}").unwrap();
                if stats.changed > 0 && shown < 8 {
                    shown += 1;
                    eprintln!("{line}")
                }
            }
            file.flush().unwrap();
            eprintln!(
                "{} component counts and witnesses in {}",
                self.case,
                dest.display()
            );
        }
    }
    pub(super) fn verify(&self) {
        assert_eq!(self.failures, 0, "{} components need review", self.case);
    }
}

/// Record the first selected implementation for each rule and its total
/// emitted footprint. The entire schedule must still match the actual image.
pub(super) fn witnesses(name: &str, e: &crate::Evidence, image: &Executable<Vec<u8>>) {
    assert_eq!(e.layout, Some(image.layout()));
    assert!(
        e.steps
            .iter()
            .filter_map(|s| s.instruction)
            .eq(image.instructions())
    );
    let mut rules = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut last = 0;
    for step in &e.steps {
        let (count, size, _) = rules.entry(step.rule).or_insert((0usize, 0u32, step));
        *count += 1;
        let span = step.code_end.checked_sub(last).unwrap();
        *size += span;
        let (total, hits, _) = sources
            .entry((step.source, step.rule))
            .or_insert((0u32, 0usize, step));
        *total += span;
        *hits += 1;
        last = step.code_end;
    }
    let dir = root().join("target/rebuild");
    fs_err::create_dir_all(&dir).unwrap();
    let mut out = std::io::BufWriter::new(
        fs_err::File::create(dir.join(format!("{name}-witnesses.tsv"))).unwrap(),
    );
    writeln!(
        out,
        "rule\tsteps\tcode_bytes\tsource\tclass\tscope\tstack_words\tfirst_instruction"
    )
    .unwrap();
    for (rule, (count, size, step)) in rules {
        assert!(e.equalities.contains(&(step.class, rule)));
        writeln!(
            out,
            "{rule}\t{count}\t{size}\t{:?}\t{}\t{:?}\t{}\t{:?}",
            step.source, step.class, step.scope, step.stack_words, step.instruction
        )
        .unwrap();
    }
    out.flush().unwrap();

    // Rank the source terms behind duplicated code separately from the
    // rule totals so shared applications and repeated literals stand out.
    let mut terms: Vec<_> = sources.into_values().collect();
    terms.sort_by_key(|(n, _, _)| std::cmp::Reverse(*n));
    let mut terms_file = std::io::BufWriter::new(
        fs_err::File::create(dir.join(format!("{name}-sources.tsv"))).unwrap(),
    );
    writeln!(
        terms_file,
        "source\trule\tcode_bytes\tsteps\tfirst_scope\tfirst_instruction"
    )
    .unwrap();
    for (size, count, step) in terms {
        writeln!(
            terms_file,
            "{:?}\t{}\t{size}\t{count}\t{:?}\t{:?}",
            step.source, step.rule, step.scope, step.instruction
        )
        .unwrap();
    }
    terms_file.flush().unwrap();
}
