//! One playback engine for owned and caller-supplied show storage.
#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::disallowed_types)]

extern crate alloc;
use alloc::vec::Vec;
use donder_machine::Colors;
use donder_machine::{Error, Executable};
use donder_values::Tick;

mod interpreter;
mod live;
mod packing;
mod sample;
#[cfg(feature = "tooling")]
pub mod tooling;
pub use donder_machine::Edge;
pub use live::{Event, InputError};

pub struct Player<B, S> {
    program: Executable<B>,
    storage: S,
    last: Tick,
}

impl<B: AsRef<[u8]>> Player<B, Vec<u32>> {
    pub fn new(program: Executable<B>) -> Result<Self, Error> {
        let words = program.layout().workspace_words();
        let mut storage = Vec::new();
        storage
            .try_reserve_exact(words)
            .map_err(|_| Error::Storage)?;
        storage.resize(words, 0);
        let mut player = Self {
            program,
            storage,
            last: Tick(0),
        };
        player.reset();
        Ok(player)
    }
}

impl<'a, B: AsRef<[u8]>> Player<B, &'a mut [u32]> {
    pub fn in_place(program: Executable<B>, storage: &'a mut [u32]) -> Result<Self, Error> {
        program.layout().regions(storage)?;
        let mut player = Self {
            program,
            storage,
            last: Tick(0),
        };
        player.reset();
        Ok(player)
    }
}

impl<B: AsRef<[u8]>, S: AsMut<[u32]>> Player<B, S> {
    pub fn reset(&mut self) {
        let w = self
            .program
            .layout()
            .regions(self.storage.as_mut())
            .expect("matched storage");
        live::init(&self.program, w.state);
        self.last = Tick(0);
    }
    pub fn apply(&mut self, event: Event) -> Result<(), InputError> {
        if event.tick < self.last {
            return Err(InputError::OutOfOrder);
        }
        let w = self
            .program
            .layout()
            .regions(self.storage.as_mut())
            .expect("matched storage");
        live::apply(&self.program, w.state, event)?;
        self.last = event.tick;
        Ok(())
    }
    /// Apply outstanding releases in control and note order when the
    /// input stream ends. Reuse the same held bits and transition table.
    pub fn release_inputs(&mut self, time: Tick) -> Result<(), InputError> {
        if time < self.last {
            return Err(InputError::OutOfOrder);
        }
        let state = self
            .program
            .layout()
            .regions(self.storage.as_mut())
            .expect("matched storage")
            .state;
        live::release(&self.program, state, time)?;
        self.last = time;
        Ok(())
    }
    /// Sample one retained observation in declaration order, without routing.
    pub fn sample(&mut self, retained: usize, time: Tick) -> Option<Colors<'_>> {
        let code = self.program.entry(retained.checked_add(1)?)?;
        let mut w = self
            .program
            .layout()
            .regions(self.storage.as_mut())
            .expect("matched workspace");
        interpreter::execute(code, &mut w, time);
        Some(w.raster.view())
    }
    pub fn render(&mut self, time: Tick) -> Frame<'_> {
        self.output(time, None)
    }
    /// Drive a test pattern through the show's existing physical routes.
    /// The callback sees the logical raster index of the supplied program.
    pub fn pattern(
        &mut self,
        time: Tick,
        mut color: impl FnMut(usize) -> donder_values::Color,
    ) -> Frame<'_> {
        self.output(time, Some(&mut color))
    }
    fn output(
        &mut self,
        time: Tick,
        pattern: Option<&mut dyn FnMut(usize) -> donder_values::Color>,
    ) -> Frame<'_> {
        let mut w = self
            .program
            .layout()
            .regions(self.storage.as_mut())
            .expect("matched workspace");
        if let Some(color) = pattern {
            for i in 0..w.raster.pixels() {
                w.raster.store(i, color(i));
            }
        } else {
            interpreter::execute(self.program.entry(0).expect("show"), &mut w, time);
        }
        let output = w.raster.view();
        let packed = w.packed;
        packing::pack(&self.program, output, time, packed);
        Frame {
            time,
            output,
            packed,
            ports: self.program.ports(),
        }
    }
}

pub struct Frame<'a> {
    packed: &'a [u32],
    ports: donder_machine::Ports<'a>,
    pub time: Tick,
    pub output: Colors<'a>,
}

impl Frame<'_> {
    pub fn ports(&self) -> impl Iterator<Item = impl ExactSizeIterator<Item = u8> + '_> + '_ {
        self.ports
            .clone()
            .map(|range| range.map(|i| (self.packed[i / 4] >> ((i % 4) * 8)) as u8))
    }
}
