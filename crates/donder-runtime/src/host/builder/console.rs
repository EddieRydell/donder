//! Live inputs belong to the show. Clip and operator expressions refer to
//! the same words that event actions write. Voice IDs follow the order of
//! the voice declarations in the show root.
use alloc::vec::Vec;
pub use donder_language::routing::{
    ConsoleRouting, LengthSource, RoutedAction, RoutedClip, RoutedLength, RoutedOn, RoutedValue,
};

#[derive(Debug)]
pub struct ConsoleProgram {
    pub live: LiveStore,
    pub routing: ConsoleRouting,
}

/// Live scalar bindings take three words (value, integral and time).
/// A clip snapshot takes one. Their addresses are part of the binding.
#[derive(Debug, Default)]
pub struct LiveStore {
    pub(super) words: u32,
    pub(super) automations: Vec<(u32, f32)>,
}

impl LiveStore {
    pub fn automation(&mut self, rest: f32) -> (u16, u32) {
        let word = self.words;
        self.words += 3;
        let index = self.automations.len() as u16;
        self.automations.push((word, rest));
        (index, word)
    }

    pub fn snapshot(&mut self) -> u32 {
        self.words += 1;
        self.words - 1
    }
}
