//! Host-only observations of executed instructions. The interpreter has
//! no dependency on compiler estimates. Register per playback thread.
use core::cell::Cell;
use donder_language::{vm::Instruction, vm::InstructionWord};

pub enum Event<'a> {
    Query {
        query: &'a [InstructionWord],
        target: &'a [InstructionWord],
        body: &'a [InstructionWord],
        params: &'a [u32],
    },
    Strip {
        count: usize,
        first: Option<i32>,
        lanes: usize,
        new_target: bool,
    },
    Dispatch {
        op: &'a Instruction,
        lanes: usize,
        runs: usize,
    },
    Filter(usize),
    Iteration,
    Combine(usize),
    Neighborhood(usize),
    Probe,
    Tile {
        pairs: usize,
        rows: usize,
    },
    Compact {
        hashes: usize,
        probes: usize,
        tests: usize,
    },
    Disk {
        tiles: usize,
        candidates: usize,
        hits: usize,
        ranges: usize,
    },
    Gradient,
    Geometry(usize),
    Compose,
}
type Listener = fn(Event<'_>);
std::thread_local! {static LISTENER:Cell<Option<Listener>>=const{Cell::new(None)};}

pub fn listen(listener: Option<Listener>) {
    LISTENER.set(listener)
}
pub(crate) fn record(event: Event<'_>) {
    if let Some(f) = LISTENER.get() {
        f(event)
    }
}
