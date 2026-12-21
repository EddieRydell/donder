//! Authoring workflows shared by the desktop and the explicitly attached CLI.
#![forbid(unsafe_code)]

mod workspace;
pub use workspace::{Focus, Proposal, Save, Saved, Workspace};

pub mod dto;

mod show;

mod command;
pub use command::{Command, Context, Preview, PreviewRange, Response};

pub mod attach;

pub(crate) fn fresh(base: &str, used: impl Fn(&str) -> bool) -> String {
    let mut stem = String::new();
    for c in base
        .chars()
        .filter(char::is_ascii)
        .map(|c| c.to_ascii_lowercase())
    {
        if stem.is_empty() && !c.is_ascii_lowercase() {
            continue;
        }
        stem.push(if c.is_ascii_alphanumeric() { c } else { '_' });
    }
    if stem.is_empty() {
        stem.push_str("item");
    }
    if !used(&stem) {
        return stem;
    }
    let mut i = 2;
    while used(&format!("{stem}_{i}")) {
        i += 1;
    }
    format!("{stem}_{i}")
}

pub mod spatial;

pub mod console;
mod gui;
pub mod matching;
pub mod projection;
pub mod setup;
