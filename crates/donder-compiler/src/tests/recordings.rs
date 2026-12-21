//! Regression checks for the five recorded shows in docs/spec/acceptance.md.
//! The local binary observations extend the same portable checks if available.
mod capture;
#[path = "../../tests/support/keyboard.rs"]
mod keyboard;
mod report;

use crate::{Compiler, Target};
use donder_ir::Op;
use donder_machine::Executable;
use donder_model::{Built, Selection, data::Target as Object};
use donder_runtime::{Event, Player};
use donder_values::{Color, Number, Tick};
use keyboard::keyboard;
use report::Report;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Dimensions {
    fixtures: Vec<usize>,
    ports: Vec<usize>,
}
struct Snapshot {
    colors: Vec<Color>,
    packed: Vec<u8>,
}
type Interpreter<'a> = Player<&'a [u8], Vec<u32>>;
struct Replay<'a> {
    name: &'a str,
    image: &'a Executable<Vec<u8>>,
    dims: &'a Dimensions,
    events: Vec<Event>,
    cursor: usize,
    last: Option<Tick>,
    warm: Interpreter<'a>,
}

impl<'a> Replay<'a> {
    // Arbitrary sequence observations have no input history. Spread them
    // over independent warm players, each checked against fresh evaluation.
    // Keep the console trace and the seek / adjacent-microsecond sequence
    // together on the original player, in capture order.
    fn series(&mut self, ticks: &[u32], ordered_tail: usize) -> Vec<Snapshot> {
        if !self.events.is_empty() {
            return ticks.iter().map(|&t| self.at(t)).collect();
        }
        let (queries, tail) = ticks.split_at(ticks.len() - ordered_tail);
        let lanes = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .div_ceil(2)
            .min(8)
            .min(queries.len());
        let mut samples = std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for lane in 0..lanes {
                let mut run = Replay {
                    name: self.name,
                    image: self.image,
                    dims: self.dims,
                    events: vec![],
                    cursor: 0,
                    last: None,
                    warm: self.fresh(Tick(0)),
                };
                workers.push(scope.spawn(move || {
                    run.warm.render(Tick(0));
                    (lane..queries.len())
                        .step_by(lanes)
                        .map(|i| (i, run.at(queries[i])))
                        .collect::<Vec<_>>()
                }));
            }
            workers
                .into_iter()
                .flat_map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        samples.sort_unstable_by_key(|&(i, _)| i);
        assert_eq!(samples.len(), queries.len());
        samples
            .into_iter()
            .map(|(_, frame)| frame)
            .chain(tail.iter().map(|&t| self.at(t)))
            .collect()
    }
    fn verify(&self, t: Tick, frame: &Snapshot, other: donder_runtime::Frame<'_>, mode: &str) {
        assert_eq!(other.time, t);
        assert_eq!(other.output.iter().len(), frame.colors.len());
        assert_eq!(frame.packed.len(), self.dims.ports.iter().sum::<usize>());
        assert_eq!(frame.colors.len(), self.dims.fixtures.iter().sum::<usize>());
        assert!(
            other
                .ports()
                .map(|p| p.len())
                .eq(self.dims.ports.iter().copied())
        );
        let colors = other.output.iter();
        let first = colors.zip(&frame.colors).position(|(a, b)| a != *b);
        assert!(
            first.is_none(),
            "{} {mode} tick {t:?} changed logical pixel {first:?}",
            self.name
        );
        let bytes = other.ports().flatten();
        let first = bytes.zip(&frame.packed).position(|(a, b)| a != *b);
        assert!(
            first.is_none(),
            "{} {mode} tick {t:?} changed output byte {first:?}",
            self.name
        );
    }
    fn fresh(&self, t: Tick) -> Interpreter<'a> {
        let mut player = Player::new(self.image.borrowed()).unwrap();
        for &event in &self.events[..self.cursor] {
            assert!(event.tick <= t);
            player.apply(event).unwrap();
        }
        player
    }
    fn at(&mut self, tick: u32) -> Snapshot {
        let t = Tick(tick);
        if !self.events.is_empty() && self.last.is_some_and(|last| last > t) {
            self.warm.reset();
            self.cursor = 0;
        }
        while let Some(&event) = self.events.get(self.cursor).filter(|e| e.tick <= t) {
            self.warm.apply(event).unwrap();
            self.cursor += 1;
            if self
                .events
                .get(self.cursor)
                .is_some_and(|next| next.tick == event.tick)
            {
                // Query between same-time revisions as well as after the batch.
                let partial = Snapshot::read(self.warm.render(event.tick));
                self.verify(
                    event.tick,
                    &partial,
                    self.fresh(event.tick).render(event.tick),
                    "event",
                );
            }
        }
        self.last = Some(t);
        // The independent replay of the event prefix can render concurrently.
        let mut fresh = self.fresh(t);
        let (frame, other) = std::thread::scope(|scope| {
            let independent = scope.spawn(|| fresh.render(t));
            let frame = Snapshot::read(self.warm.render(t));
            (frame, independent.join().unwrap())
        });
        self.verify(t, &frame, other, "fresh");
        eprintln!("{} verified fresh replay at {} us", self.name, tick);
        frame
    }
}
impl Snapshot {
    fn read(frame: donder_runtime::Frame<'_>) -> Self {
        Self {
            colors: frame.output.iter().collect(),
            packed: frame.ports().flatten().collect(),
        }
    }
}

fn check(name: &str) {
    // The two house cases each capture almost a gigabyte of source.
    // Serialize their peak allocations alongside the other recorded shows.
    static RECORDING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = RECORDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let case = capture::Case::load(name);
    let mut session = donder_project_io::load(root().join("examples").join(&case.project)).unwrap();
    let live = name == "jam";
    let id = session
        .find(
            if live {
                Object::Console
            } else {
                Object::Sequence
            },
            name,
        )
        .unwrap();
    let geometry = session.project.geometry().unwrap();
    let built = session.program_unprepared(id, &Selection::All).unwrap();
    eprintln!(
        "{name}: {} clips, {} fixtures, {} load warnings",
        built.clips.len(),
        geometry.fixtures.len(),
        session.warnings.len()
    );
    for warning in &session.warnings {
        eprintln!("{name}: {} {:?}", warning.path, warning.message);
    }
    drop(session);
    let defs = built.program.definitions();
    let Op::Show(show) = &defs.term(built.program.root()).unwrap().op else {
        panic!()
    };
    let dims = Dimensions {
        fixtures: geometry
            .fixtures
            .iter()
            .map(|name| geometry.targets[name][0].len())
            .collect(),
        ports: show.outputs.clone(),
    };
    assert_eq!(
        case.shape,
        [
            dims.fixtures.len(),
            defs.pixels().len(),
            dims.ports.len(),
            dims.ports.iter().sum()
        ]
    );
    let mut compiler = Compiler::default();
    let result = compiler.compile(&built.program, &Target::DESKTOP);
    let e = compiler.evidence();
    eprintln!(
        "{name}: {} classes, {} rounds, {} examined, {} emissions",
        e.original, e.rounds, e.examined, e.emissions
    );
    let image = result.unwrap_or_else(|e| panic!("{name}: {e:?}"));
    assert_eq!(e.emissions, 1);
    report::witnesses(name, e, &image);
    eprintln!("{name} {:?}", image.layout().parts());
    eprintln!(
        "{name}: {} image bytes, {} workspace bytes",
        image.layout().image_bytes(),
        image.layout().workspace_bytes()
    );
    drop(compiler);
    let mut replay = Replay {
        name,
        image: &image,
        dims: &dims,
        events: if live { keyboard(&built) } else { vec![] },
        cursor: 0,
        last: None,
        warm: Player::new(Executable::open(image.bytes()).unwrap()).unwrap(),
    };
    let mut report = Report::new(name, &geometry.fixtures, &built, show);
    case.compare(&dims, &mut replay, &mut report);
    // Explicit end-to-start seek and repeated identical query in portable CI.
    let first = case.observations[0].tick;
    let sample = replay.at(first);
    let repeat = replay.warm.render(Tick(first));
    let colors = repeat.output.iter().eq(sample.colors);
    let bytes = repeat.ports().flatten().eq(sample.packed);
    assert!(colors && bytes, "{name} repeated observation changed");
    report.verify();
}

#[test]
fn hero() {
    check("hero")
}
#[test]
fn jam() {
    check("jam")
}
#[test]
fn layer_test() {
    check("layer_test")
}
#[test]
fn ding_dong_2026() {
    check("ding_dong_2026")
}
#[test]
fn fireflies_2026() {
    check("fireflies_2026")
}
