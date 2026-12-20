//! Rebuild typed terms and enumerate equivalent bodies without scheduling them.
mod affine;
pub(crate) mod normalize;
mod realize;
pub(crate) mod rebuild;
mod rules;
mod saturate;
pub(crate) use realize::alternatives;
