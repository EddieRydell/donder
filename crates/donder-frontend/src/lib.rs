//! Script parsing, diagnostics, name resolution and checked elaboration.
#![forbid(unsafe_code)]

pub mod builtins;
pub mod syntax;

mod check;
pub use check::{
    Analysis, DefaultValue, Definition, Obligation, Parameter, Requirement, Script, Variant,
    analyze, check, elaborate, valid_identifier,
};
