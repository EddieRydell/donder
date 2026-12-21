//! Write the reference consumed by authors and tested for freshness in CI.
use super::{BUILTINS, CONTEXT, Ty};
use donder_values::Kind;
use std::fmt::Write;

pub fn reference() -> String {
    let mut out = String::from("# Effect language builtins

<!-- Generated from crates/donder-frontend/src/builtins/catalog.rs by `pnpm generate:builtins`. Do not edit. -->

The [effect language](effect_language.md) chooses an exact signature first. If no signature matches, it widens ints to floats before considering conversions that round present floats down to ints. For functions marked `...`, each extra argument combines with the previous result from left to right. Numeric functions apply item by item to tuples. The point functions below operate on whole tuples.

## Context values

| Name | Type | Meaning |
| --- | --- | --- |
");
    for c in CONTEXT {
        let ty = match c.kind {
            Kind::Int => Ty::Int,
            Kind::Float => Ty::Float,
            Kind::Color => Ty::Color,
            Kind::Bool => Ty::Bool,
        };
        writeln!(out, "| `{}` | {ty} | {} |", c.name, c.description).unwrap();
    }
    let mut category = None;
    for b in BUILTINS {
        if category != Some(b.category) {
            writeln!(out, "\n## {}", b.category).unwrap();
            category = Some(b.category);
        }
        writeln!(out, "\n### `{}`\n\n```text", b.name).unwrap();
        for sig in b.signatures {
            writeln!(out, "{}", sig.render(b.name)).unwrap();
        }
        writeln!(
            out,
            "```\n\n{}\n\n```text\n{}\n```",
            b.description, b.example
        )
        .unwrap();
    }
    out
}

#[test]
fn reference_is_current() {
    assert_eq!(
        include_str!("../../../../docs/effect_builtins.md").replace("\r\n", "\n"),
        reference(),
        "run pnpm generate:builtins"
    );
}
