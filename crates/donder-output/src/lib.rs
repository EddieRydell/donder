//! Controller output consumes the player's ordered, packed ports.
#![forbid(unsafe_code)]

mod fseq;
pub use fseq::export_fseq;
mod streams;
pub use streams::{Failure, Streams};
mod patterns;
pub use patterns::{Command, Pattern, Test, TestTarget, run_tests};

use donder_model::{Output, Project, data::*};
use donder_runtime::{Frame, Player};
use donder_values::Tick;
use std::io;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn controller(project: &Project, output: Output) -> io::Result<&Protocol> {
    let Ok(Declaration::Controller(c)) = project.get(output.controller) else {
        return Err(invalid("Unknown controller"));
    };
    if output.port != 0 && !matches!(c.protocol, Protocol::Donder { .. }) {
        return Err(invalid("Expected the controller's network stream"));
    }
    Ok(&c.protocol)
}
