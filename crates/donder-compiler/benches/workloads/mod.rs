mod host;
#[path = "../../tests/support/keyboard.rs"]
mod keyboard;
mod playback;

use criterion::{BatchSize, Criterion, Throughput};
use donder_compiler::{Compiler, Target};
use donder_machine::Executable;
use donder_model::{
    Selection,
    data::{Declaration, Duration, Id, Placement, Target as Kind},
    edit::{Edit, Member, Site},
};
use donder_project_io::{ProjectSession, load};
use donder_runtime::Event;
use keyboard::keyboard;
use playback::Frames;
use serde::Deserialize;
use std::{cell::LazyCell, path::Path};

type Image = Executable<Vec<u8>>;
#[derive(Deserialize)]
struct Suite {
    cases: Vec<Show>,
}
#[derive(Deserialize)]
struct Show {
    project: String,
    name: String,
    observations: Vec<Observation>,
}
#[derive(Deserialize)]
struct Observation {
    tick: u32,
}

struct Prepared {
    session: ProjectSession,
    image: Image,
    events: Vec<Event>,
    edit: Edit,
}

impl Show {
    fn open(&self) -> (ProjectSession, Id) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples")
            .join(&self.project);
        let session = load(path).unwrap();
        let kind = if self.name == "jam" {
            Kind::Console
        } else {
            Kind::Sequence
        };
        let id = session.find(kind, &self.name).unwrap();
        (session, id)
    }

    fn setup(&self, source: &ProjectSession, id: Id) -> Prepared {
        let mut session = source.clone();
        let mut compiler = Compiler::default();
        let image = host::measure(&self.name, "cold", || {
            prepare(&mut session, id, &mut compiler)
        });
        let events = if self.name == "jam" {
            keyboard(&session.program_unprepared(id, &Selection::All).unwrap())
        } else {
            Vec::new()
        };
        let edit = clip_edit(&session, id);
        eprintln!(
            "{}: image {} workspace {} observations {}",
            self.name,
            image.layout().image_bytes(),
            image.layout().workspace_bytes(),
            self.observations.len()
        );
        Prepared {
            session,
            image,
            events,
            edit,
        }
    }

    fn benchmark(&self, c: &mut Criterion) {
        // Laziness skips unrelated large projects when using a Criterion filter.
        let source = LazyCell::new(|| self.open());
        let fixture = LazyCell::new(|| self.setup(&source.0, source.1));
        let mut group = c.benchmark_group(&self.name);
        group.sample_size(10);
        group.bench_function("cold", |b| {
            LazyCell::force(&fixture);
            b.iter_batched_ref(
                || source.0.clone(),
                |session| prepare(session, source.1, &mut Compiler::default()),
                BatchSize::PerIteration,
            )
        });
        let mut warm = None;
        group.bench_function("warm", |b| {
            let (session, compiler) = warm.get_or_insert_with(|| {
                let mut session = fixture.session.clone();
                let mut compiler = Compiler::default();
                let initial = prepare(&mut session, source.1, &mut compiler);
                let image = host::measure(&self.name, "warm", || {
                    prepare(&mut session, source.1, &mut compiler)
                });
                assert!(image.bytes() == initial.bytes() && image.bytes() == fixture.image.bytes());
                (session, compiler)
            });
            b.iter_batched(
                || (),
                |()| prepare(session, source.1, compiler),
                BatchSize::PerIteration,
            );
        });
        drop(warm);
        let mut measured = false;
        group.bench_function("edit", |b| {
            let edit = || {
                let mut candidate = fixture.session.clone();
                candidate
                    .apply(std::slice::from_ref(&fixture.edit))
                    .unwrap();
                candidate
            };
            if !measured {
                host::measure(&self.name, "edit", edit);
                measured = true;
            }
            b.iter_batched(|| (), |()| edit(), BatchSize::PerIteration);
        });
        let mut frames = None;
        let prepared_frames = || Frames::new(&fixture.image, &self.observations, &fixture.events);
        group.throughput(Throughput::Elements(self.observations.len() as u64));
        group.bench_function("render", |b| {
            let frames = frames.get_or_insert_with(prepared_frames);
            b.iter(|| frames.render());
        });
        group.bench_function("pack", |b| {
            let frames = frames.get_or_insert_with(prepared_frames);
            b.iter(|| frames.pack());
        });
        group.finish();
    }
}

fn prepare(session: &mut ProjectSession, id: Id, compiler: &mut Compiler) -> Image {
    let built = session.program_unprepared(id, &Selection::All).unwrap();
    compiler.compile(&built.program, &Target::DESKTOP).unwrap()
}

fn clip_edit(session: &ProjectSession, id: Id) -> Edit {
    let clips = match &*session.project.objects[&id] {
        Declaration::Sequence(show) => &show.clips,
        Declaration::Console(show) => &show.clips,
        _ => unreachable!(),
    };
    let clip = &clips[0];
    let site = Site::member(id, Member::Clip(clip.name.0.clone()));
    match clip.placement {
        Placement::Timed { start, duration } => Edit::Retime {
            site,
            start,
            duration: Duration(duration.0 - 1_000_000),
            stretch: false,
        },
        Placement::Played { .. } => Edit::Describe(site, Some("Benchmark".into())),
    }
}

pub(super) fn run(c: &mut Criterion) {
    #[cfg(windows)]
    host::pin();
    let suite: Suite =
        serde_json::from_str(include_str!("../../../../docs/spec/observations.json")).unwrap();
    for show in suite.cases {
        show.benchmark(c);
    }
}
