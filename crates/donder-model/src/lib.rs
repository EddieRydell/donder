#![forbid(unsafe_code)]
pub mod data;
pub mod edit;

/// Version of the entire authoring format, carried on the root declaration.
pub const PROJECT_FORMAT_VERSION: data::Integer = 10;

/// Host-prepared resources for bound script applications.
pub mod prepared {
    pub use donder_ir::{Analysis, Audio, Font, Glyph, Image};
}

mod project;
/// Type identities shared with the project loader.
pub use donder_ir::{Domain, ResourceKind, Type};
pub use project::{Constraint, Definition, Library, Parameter, Problem, Project, Variant};

pub mod geometry;
mod validate;

pub use validate::ResolvedRoute;
mod program;
pub use program::{Assets, Built, Output, Selection};
