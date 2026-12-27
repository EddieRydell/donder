//! Bounded undo/redo edit history shared across desktop and browser editor hosts.
use crate::dto::EditHistoryState;

/// Bounded undo/redo stack for session snapshots.
#[derive(Debug)]
pub struct EditHistory<T> {
    undo: Vec<T>,
    redo: Vec<T>,
    limit: usize,
}

impl<T> EditHistory<T> {
    pub fn new(limit: usize) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            limit,
        }
    }

    pub fn push_undo(&mut self, entry: T) {
        self.undo.push(entry);
        self.trim_undo();
        self.redo.clear();
    }

    pub fn push_undo_from_redo(&mut self, entry: T) {
        self.undo.push(entry);
        self.trim_undo();
    }

    fn trim_undo(&mut self) {
        if self.undo.len() > self.limit {
            self.undo.remove(0);
        }
    }

    pub fn peek_undo(&self) -> Option<&T> {
        self.undo.last()
    }

    pub fn pop_undo(&mut self) -> Option<T> {
        self.undo.pop()
    }

    pub fn push_redo(&mut self, entry: T) {
        self.redo.push(entry);
    }

    pub fn peek_redo(&self) -> Option<&T> {
        self.redo.last()
    }

    pub fn pop_redo(&mut self) -> Option<T> {
        self.redo.pop()
    }

    pub fn state(&self) -> EditHistoryState {
        EditHistoryState {
            can_undo: !self.undo.is_empty(),
            can_redo: !self.redo.is_empty(),
        }
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}
