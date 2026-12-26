//! Donder's semantic IR consists of native egglog constructors. The host
//! provides literal data, scalar primitives and the calling convention.

/// Egglog constructors of the semantic language. The compiler registers
/// external data sorts and supplies the analysis and optimization rules.
pub const TERMS: &str = include_str!("terms.egg");

/// Whole-show constructors reference lexical terms. Their event and
/// placement identities have the lifetime of one checked selection.
pub const SHOW: &str = include_str!("show.egg");

pub use crate::scalar::{
    Binary, Constant, Context, Domain, Param, Quaternary, Reducer, Ternary, Unary,
};
