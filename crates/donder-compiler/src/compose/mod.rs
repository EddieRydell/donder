//! Bind applications to logical signals, clocks and parameter values.
#[cfg_attr(
    not(any(test, feature = "tooling")),
    expect(unreachable_pub, reason = "exported only by compiler tooling")
)]
pub(crate) mod application;
mod operands;
pub(crate) mod shape;
pub(crate) mod show;
mod specialize;

#[cfg(any(test, feature = "tooling"))]
pub(crate) mod residual;
