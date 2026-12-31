# Sequence compiler

The [effect language](effect_language.md) and the selected show share one
production pipeline. `Compiler::compile` takes the `CheckedShow` returned by
`project.show(id, retain)?.program()` and produces a `PreparedShow` for the
CPU/ESP32 runtime (and desktop Preview, live output, and exports can also
compile shows to WGSL compute shaders via `donder-compiler/src/gpu` and
`donder-gpu`). Compilation runs on one thread.

The Rust code is the single source of truth for the IR grammar, rewrite rules,
VM opcodes, and cost model—see the [source index](spec.md) for where every
rule lives.

## Pipeline overview

| Stage | Authoritative code | Role |
| --- | --- | --- |
| Checked surface | [`donder-frontend`](../crates/donder-frontend/src/check/mod.rs), [`donder-language::surface`](../crates/donder-language/src/surface/mod.rs), [`donder-model`](../crates/donder-model/src/selection/stage.rs) | Parse, type-check, expand tuples and builtins, and resolve selected show targets and signals. |
| Canonical IR & binding | [`TermStore`](../crates/donder-compiler/src/store/mod.rs), [`store::bind`](../crates/donder-compiler/src/store/bind/mod.rs), [`compose::show`](../crates/donder-compiler/src/compose/show.rs) | Lower checked bodies into the `:slotted` `oatlog` term store, bind invocations, resolve signal routing, and specialize call families. |
| Equality saturation | [`donder-esat`](../crates/donder-esat/src/engine.rs), [`optimize::search`](../crates/donder-compiler/src/optimize/search.rs), [`optimize::dag_extract`](../crates/donder-compiler/src/optimize/dag_extract.rs) | Run unified `Signal` + `Term` saturation (confluent simplification, algebraic/spatial rewrites, affine collection, loop tightening, stencils/culling, and signal fusion) and extract candidate witnesses. |
| Whole-show selection | [`show.rs`](../crates/donder-compiler/src/show.rs), [`optimize::extract`](../crates/donder-compiler/src/optimize/extract.rs), [`vm::candidates`](../crates/donder-compiler/src/vm/candidates.rs) | Close congruence classes over signals and `Calls` tuples and pick admissible implementations by additive cost. |
| VM backend | [`vm::registers`](../crates/donder-compiler/src/vm/registers.rs), [`vm::schedule`](../crates/donder-compiler/src/vm/schedule.rs), [`vm::kernel`](../crates/donder-compiler/src/vm/kernel.rs), [`vm::emit`](../crates/donder-compiler/src/vm/emit.rs), [`vm::image`](../crates/donder-compiler/src/vm/image.rs) | Assign virtual registers, select instructions, verify scratch/image/workspace limits, and encode bytecode for [`donder-runtime`](../crates/donder-runtime/src/dsl/vm/strip.rs). |
| GPU backend (desktop) | [`gpu::emit`](../crates/donder-compiler/src/gpu/emit.rs), [`donder-gpu`](../crates/donder-gpu/src/lib.rs) | Lower selected shows to WGSL compute shaders and evaluate batched frames on `wgpu`. |

`Compiler` keeps its persistent `Database` (`TermStore` and memoized bind,
search, and placement caches) across edits and drops the per-build show state
after each compilation.

## Core semantic invariants

Rewrite and lowering rules must preserve these contracts (the executable
definitions live in [`semantics.rs`](../crates/donder-compiler/src/semantics.rs)
and [`sampling.rs`](../crates/donder-language/src/sampling.rs)):

- **Missing vs. skipped:** Floats are `Present(finite f32)` or `Missing`
  (encoded as `NaN` in VM slots; no source infinities). A false `guard` skips
  an iteration or produces black at a `sample` boundary and is distinct from
  `Missing` (a skipped term leaves a sum unchanged; a missing term makes it
  missing).
- **Presence preconditions:** Real-algebraic rewrites like `x * 0 → 0` require
  a proof that `x` is present/finite (via `TermMeta` bounds/flags), because
  `value_or(missing * 0, 1)` is `1`, not `0`. Floating-point reassociation can
  change rounding, hashes, and boundary decisions; memory/index safety proofs
  must hold on the actual chosen representation.
- **Integer arithmetic:** 32-bit signed wrapping; integer `//` and `%` by zero
  yield `0`. Array/table indices clamp; empty tables return their element
  default; out-of-bounds fixture signal reads return black.
- **VM and ESP32 limits:** The CPU strip VM runs over up to 128 pixels per
  strip, 192 row bytes per lane, 16 nested selections, and 256 scans per
  program, using 32-bit arithmetic only (no `f64`/`u64`/`i64` in
  `donder-runtime`). Source type checking never enforces VM capacity limits;
  admission checks them when compiling an executable root.

## Inspecting and tracing programs

Production compilation:

```rust,ignore
let selected = project.show(show_id, retain)?;
let mut compiler = donder_compiler::Compiler::new(donder_compiler::VmTarget {
    image_limit: None,
    workspace_limit: Some(128 * 1024),
});
let prepared = compiler.compile(selected.program())?;
```

Enable the `tooling` feature on `donder-compiler` for standalone inspection:
- `donder_compiler::reference` evaluates checked surface expressions directly
  without lowering, saturation, or VM scheduling.
- `compile_baseline` compiles without optional algebraic optimization,
  saturation, or specialization (useful for differential checks).
- `compile_definition` / `VmTarget::compile_definition` /
  `VmTarget::compile_application` compile standalone definitions with explicit
  limits.
- `donder_compiler::tooling::{Schedule, Storage, Strip}` computes symbolic work
  bounds and scratch storage for a bytecode program:

```rust,ignore
use donder_compiler::tooling::{Schedule, Storage, Strip};

let code = &lowered.program.bytecode;
let strip = Strip {
    lanes: 73, first: Some(0), count: Some(73), new_target: true,
    geometry: 73, composed: 73,
};
let bounds = Schedule::from(code).infer(&[], [strip]);
println!("{bounds:?} {:?}", Storage::of(code));
```

To verify static work estimates against observed runtime execution on an
exported show, run with the `work-trace` feature:

```sh
cargo run --release -p donder-compiler --features work-trace --example explain_work -- SHOW.dondershow 32
```

Standalone calibration benchmarks live in `vm_cost` and
`crates/donder-runtime/benches/calibration/fit.mjs`.
