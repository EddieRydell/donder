# Testing and benchmarks

`pnpm rust:boundaries` checks the shared, surface, IR and VM configurations independently and builds playback without default features. It checks direct dependencies against the allowed edges and inspects the resolved features and transitive dependencies of each production root, including build dependencies. `pnpm check` runs this before the workspace tests.

## Checking feature boundaries

A workspace build unifies features across packages. Check the language on
its own with `cargo check --locked -p donder-language --no-default-features`.
Repeat with each of `--features surface`, `--features ir` and `--features vm`
separately. Check playback with
`cargo check --locked -p donder-runtime --no-default-features` and model
validation with `cargo check --locked -p donder-model`. The firmware build
also verifies the linked interpreter's width and instruction RAM placement.

## The gate

```bash
cargo fmt
pnpm check
```

`pnpm check` runs the following steps in order.

1. Check formatting, workspace-hack freshness and production dependency boundaries.
2. Run Clippy on every target with warnings denied, then run the workspace Rust
   tests. The desktop compares the committed TypeScript bindings with a temporary export.
   Run `pnpm generate:bindings` to update them.
3. Lint the frontend, check for unused exports, build for production and run the frontend tests.
4. Run the firmware storage and transport tests on the host (`pnpm storage:test`).

The storage tests need a host C compiler and `DONDER_HOST_LIBCLANG_PATH`; see
[development](development.md#checks). They build in
`target/storage-host`. Check the linked firmware with the
commands in the [firmware README](../firmware/esp32/README.md#validation).

The Linux release build runs the gate before packaging. Local documentation and example-only changes do not need the gate.

The tests share their build with `pnpm tauri dev` and the CLI; see
[development](development.md#builds). The `iram` feature is linted by
`pnpm firmware:build`, which compiles it.

The dev profile compiles workspace crates at opt-level 1 and dependencies at
opt-level 2. Tests load and compile whole projects, and unoptimized builds made
them many times slower.

## Where tests live

- Integration tests are in `crates/*/tests`, unit tests beside their modules, and
  desktop service tests beside the desktop workflows. `donder-project-io`'s
  integration tests form one binary, `tests/project_io`, around their shared
  helpers.
- `examples/starter` is the fixture for realistic project flows. Invalid or
  synthetic projects are written to temporary directories in the test that needs
  them.
- Shared playback workloads are in the dev-only `donder-test-support` crate,
  used by the runtime integration tests and both benchmarks. Runtime unit tests
  use it only for helpers whose values are language types; a test that builds
  a prepared sequence with it belongs under `crates/donder-runtime/tests`.

Key contracts and their tests:

| Contract | Tests |
| --- | --- |
| Save and reload preserve meaning | `donder-project-io` `exact_round_trip`, `roundtrip`, `path_refactor` |
| Strict parsing with exact locations | `donder-project-io` `schema_strictness`, `diagnostics` |
| Controller fragments match full playback | `donder-compiler` `output_selection` |
| Show round trips and version rejection | `donder-compiler` `sequence_archive`, `clip_sampling` |
| Any source compiles or reports diagnostics, without panics or stack overflow | `donder-compiler` `compiler_totality` |
| Language semantics and diagnostics | `donder-runtime` `dsl`, `arrays`, `event_queries`, `hsv_intrinsics` |
| Preparation folds, slots and stages the right work | `donder-runtime` `optimization` |
| Playback does not allocate | `donder-runtime` `playback_allocations`, `donder-compiler` `controller_allocations` |
| A strip computes every pixel as that pixel alone | `donder-runtime` `strips` |
| Staged and fused execution match plain sampling | `donder-runtime` `prepared_uniform`, `staged_execution`, `fusion`, `spatial_signal` |
| Black inputs fold away during preparation | `donder-compiler` `standard_operators` |
| GUI edits, history and save | desktop `authoring_acceptance`, `working_copy`, `sequence_rows_acceptance` |
| Starter frame checksums | `donder-compiler` `starter_sequence_behavioral_checksums...`, `led_output` |

Checksum and active-effect-count changes are behavior changes. Update the expected
values only for an intentional renderer or language change, and say why.

## Benchmarks

Benchmarks use Criterion only; output goes to `target/criterion`.

```bash
pnpm bench:effect-vm:quick     # smoke pass
pnpm bench:effect-vm:save      # baseline before optimization work
pnpm bench:effect-vm:compare   # compare against that baseline
pnpm bench:effect-vm           # full set
```

- **`prepared_playback_bench`** (`donder-runtime`): the library's Pulse, Chase,
  Twinkle and Butterfly on four 512-pixel sequences, timed through
  `ShowPlayback::evaluate`. That includes scheduling, VM execution,
  composition and output encoding.
  Focused run: `cargo bench -p donder-runtime --bench prepared_playback_bench -- prepared_effect_suite_4x512_pixels`.
- **`render_bench`** (`donder-compiler`): preparation of the starter project,
  then representative frames 8398, 8450, 8494, 8530, 9270, 9504 and 9650, plus
  layered, operator and mark workloads. Render-only cases drop output routes but
  keep fixtures. These benches assert frame checksums and active effect counts.
  Focused run: `cargo bench -p donder-compiler --bench render_bench -- controller_output_dense_60_frames`.

Timings are advisory. Device frame times decide; see [performance](performance.md).

### Compiler search experiment (tooling feature)

```bash
cargo bench --locked -p donder-compiler --features tooling --bench compiler_search
```

This dedicated benchmark uses Starter's `layer_test` and does not require
uncommitted audio. It compares the existing search with greedy selection at
the same limits and at a larger budget (20 rounds, 64 explicit unions,
512 additional e-nodes). It reports search configuration and stop reasons,
scope witnesses, scheduled candidates and complete show assignments in a
separate instrumented run. Criterion times cold and reused compilation,
uniformly sampled and dense playback on the same checked project. Actual
prepared-image and playback-workspace bytes and sampled RGB8 differences are
printed for every profile. Timings are not ESP32 measurements; sampled
agreement does not establish equivalence on every input.

The experimental greedy path uses positive stage-weighted tree costs for
scoped witness selection and independently chooses the lowest weighted work
at each clip site. Signal alternatives are still enumerated; final memory
admission, VM lowering, and whole-show measurements remain in place. The
default compiler does not enable greedy selection. Do not use the reported
cost alone as evidence of faster execution.

The standalone `crates/donder-compiler/benches/egglog_scope.egg` sketch
can be run using the egglog CLI. It demonstrates subsumption, algebraic
equations and a uniform-domain analysis together, without introducing a
production dependency. It is a small integer example, not the Donder
semantics; porting the typed arena and binder rules requires a separate
design and equivalence assessment.
