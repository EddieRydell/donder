//! Compare analytical work and interpreter events on a prepared show.
//! This diagnostic owns the thread's trace callback. It is never timed.
use donder_compiler::tooling::{Bounds, Schedule, Strip, Work};
use donder_language::vm::InstructionWord;
use donder_runtime::PreparedShow;
use donder_runtime::trace::{self, Event};
use std::cell::RefCell;

#[derive(Default)]
struct Query {
    code: Vec<InstructionWord>,
    query_end: usize,
    target_end: usize,
    params: Vec<Option<u32>>,
    strips: Vec<Strip>,
    observed: Work,
}

#[derive(Default)]
struct Report {
    query: Query,
    queries: usize,
    exact: usize,
    outside: usize,
    inferred: Bounds,
    observed: Work,
}

impl Report {
    fn finish_query(&mut self) {
        let q = &mut self.query;
        if q.strips.is_empty() {
            if !q.code.is_empty() {
                let schedule = Schedule {
                    query: &q.code[..q.query_end],
                    target: &[],
                    body: &[],
                };
                let mut bounds = schedule.infer(
                    &q.params,
                    [Strip {
                        lanes: 1,
                        ..Strip::default()
                    }],
                );
                bounds.lower.output = 0;
                bounds.upper.output = 0;
                self.queries += 1;
                self.exact += usize::from(bounds.lower == bounds.upper);
                if !bounds.includes(q.observed) {
                    eprintln!(
                        "Query {} fell outside its bounds\n{bounds:?}\n{:?}",
                        self.queries, q.observed
                    );
                    self.outside += 1;
                }
                self.inferred += bounds;
                self.observed += std::mem::take(&mut q.observed);
                q.code.clear();
            } else {
                q.observed = Work::default();
            }
            return;
        }
        let schedule = Schedule {
            query: &q.code[..q.query_end],
            target: &q.code[q.query_end..q.target_end],
            body: &q.code[q.target_end..],
        };
        let bounds = schedule.infer(&q.params, q.strips.drain(..));
        self.queries += 1;
        self.exact += usize::from(bounds.lower == bounds.upper);
        if !bounds.includes(q.observed) {
            eprintln!(
                "Query {} fell outside its bounds\n{bounds:?}\n{:?}",
                self.queries, q.observed
            );
            self.outside += 1;
        }
        self.inferred += bounds;
        self.observed += std::mem::take(&mut q.observed);
    }

    fn record(&mut self, event: Event<'_>) {
        let q = &mut self.query;
        match event {
            Event::Query {
                query,
                target,
                body,
                params,
            } => {
                self.finish_query();
                let q = &mut self.query;
                q.code.clear();
                q.code.extend_from_slice(query);
                q.query_end = q.code.len();
                q.code.extend_from_slice(target);
                q.target_end = q.code.len();
                q.code.extend_from_slice(body);
                q.params.clear();
                q.params.extend(params.iter().copied().map(Some))
            }
            Event::Strip {
                count,
                first,
                lanes,
                new_target,
            } => {
                q.strips.push(Strip {
                    count: Some(count as i32),
                    first,
                    lanes,
                    new_target,
                    ..Strip::default()
                });
                q.observed.output += lanes as u64
            }
            Event::Dispatch { op, lanes, runs } => {
                q.observed += Work::dispatch(op, lanes as u64, runs as u64)
            }
            Event::Filter(n) => q.observed.filter_lanes += n as u64,
            Event::Iteration => q.observed.iterations += 1,
            Event::Combine(n) => q.observed.combines += n as u64,
            Event::Neighborhood(n) => q.observed.signal_reads += n as u64,
            Event::Probe => q.observed.search_probes += 1,
            Event::Tile { pairs, rows } => q.observed.tile_batch(pairs as u64, rows as u64),
            Event::Compact {
                hashes,
                probes,
                tests,
            } => {
                q.observed.hashes += hashes as u64;
                q.observed.hash_probes += probes as u64;
                q.observed.key_tests += tests as u64;
            }
            Event::Disk {
                tiles,
                candidates,
                hits,
                ranges,
            } => {
                q.observed
                    .disk_visits(tiles as u64, candidates as u64, hits as u64, ranges as u64)
            }
            Event::Gradient => q.observed.gradient_samples += 1,
            Event::Geometry(n) => {
                q.observed.geometry += n as u64;
                if let Some(last) = q.strips.last_mut() {
                    last.geometry = n
                }
            }
            Event::Compose => {
                q.observed.composed += 1;
                if let Some(last) = q.strips.last_mut() {
                    last.composed += 1
                }
            }
        }
    }
}

thread_local! {static REPORT: RefCell<Report>=RefCell::new(Report::default());}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: explain_work SHOW.dondershow [SAMPLES]")?;
    let show = PreparedShow::decode(&fs_err::read(path)?).map_err(|e| format!("{e:?}"))?;
    let count = args
        .next()
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(32)
        .min(show.frame_count() as usize);
    let mut player = show.clone().into_playback();
    trace::listen(Some(|e| REPORT.with_borrow_mut(|r| r.record(e))));
    for i in 0..count {
        let frame = i * show.frame_count() as usize / count;
        player.evaluate(show.frame_time(frame as u32));
    }
    trace::listen(None);
    REPORT.with_borrow_mut(|r| {
        r.finish_query();
        println!(
            "{count} sampled frames, {} queries, {} exact, {} outside bounds",
            r.queries, r.exact, r.outside
        );
        println!(
            "Lower    {:?}\nObserved {:?}\nUpper    {:?}",
            r.inferred.lower, r.observed, r.inferred.upper
        );
        if r.outside > 0 {
            Err("work mismatch".into())
        } else {
            Ok(())
        }
    })
}
