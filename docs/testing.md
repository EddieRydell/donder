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

### Compiler and playback comparisons

```powershell
$env:DONDER_SEARCH_SHOW = 'layer_test'
$env:DONDER_SEARCH_WORKERS = '1'
cargo bench --locked -p donder-compiler --features tooling --bench compiler_search -- --quick
```

The workload defaults to Starter's `layer_test`. Select `hero` for
Stanford Room, or `diamond_mine`, `most_wonderful_time_2026`,
`ding_dong_2026` or `fein` for Rydell House.

The benchmark defaults to one worker. The `workers` field reports the
actual size of the compiler pool. `setup_ms` measures pinning, project
loading and checking, sequence lookup and pool setup after the
benchmark starts. `first_compile_ms` covers selection and the first
compilation in the process, including lazy rule initialization and
first-use queries. It excludes process creation, project loading and
worker pool construction. Start a new process for each first-use sample.

- `fresh_compile` uses a fresh `Compiler` with empty lowering, binding
  and template caches after first use.
- `unchanged_compile` repeats an unchanged show on the same compiler.
- `incremental_compile` alternates the original show and one with the
  first eligible fixed clip shortened by 1 ms. This includes validating
  the changed show on the edited iterations.

These three timings include show selection. Their `checked_fresh`,
`checked_unchanged` and `checked_incremental` counterparts prepare each
new checked input outside the timer. Both sets drop the resulting program
inside the timer. Each reuse case starts with the unmodified show compiled
once on its own `Compiler`.

The Windows benchmark uses the same `mimalloc` allocator as the desktop and
CLI. The timing thread is pinned. Extra workers can move. Keep worker counts,
allocator, project snapshot, optimization limits and cache conditions the same
across revisions. To test scaling separately, set `DONDER_SEARCH_WORKERS`
to the desired count in a fresh process. Different worker counts should
emit byte-identical shows.

Criterion also measures playback of 64 spread frames and 60 consecutive
frames. The bench prints encoded image bytes and VM workspace bytes.

To compare sampled RGB8 output, set `DONDER_REFERENCE` to a temporary image
path under `target/` and set `DONDER_RECORD=1` for the baseline. Clear
`DONDER_RECORD` for the candidate. Use the same workload and machine for both
runs. The comparison reports spread and dense samples, including the known
rounding-sensitive meteor window in Most Wonderful Time. These are host
measurements of sampled frames.
