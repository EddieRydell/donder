# Testing and benchmarks

The [acceptance contract](spec/acceptance.md) lists the workloads, sampling conventions, review thresholds and approved numerical differences.

## The gate

Run `cargo fmt` and `pnpm check` in the repository root. The host
gate covers formatting, dependency isolation, hakari freshness, Clippy with
warnings denied, Rust tests, TypeScript bindings, frontend lint, unused
exports, production build, frontend tests and host device-storage tests.
Review generated diffs. Keep hardware-dependent results distinct from host
verification. See [development](development.md) for prerequisites.

Regenerate the public files with `pnpm generate:builtins`, `pnpm generate:schema` and `pnpm generate:bindings`. Building the app regenerates the Tauri schemas. Run the gate again to verify freshness.

The compiler tests use the five portable workloads in every checkout. The same tests compare full frames when the local binary recordings are present under `target/rewrite-oracle/`. Keep those recordings unchanged. Inspect the reports under `target/rebuild/` to distinguish the coverage of a local run from a portable run.

## Windows desktop interaction checks

Build the frontend and embed it in the desktop binary before running the checks.
The playback scenario also exercises the attached CLI.

```powershell
pnpm frontend:build
cargo build --locked -p donder-desktop --features custom-protocol
cargo build --locked -p donder-cli --bin donder
node apps/desktop/tests/desktop.mjs
node apps/desktop/tests/playback.mjs
```

Run these scenarios one at a time on a Windows desktop with WebView2. They open
real application windows and use the system save dialog. Each run uses a new
directory under `target/rebuild` for its project, preferences, local session
registry, WebView profile and exports. The driver connects only to that
profile. It leaves a screenshot and visible text there on interaction failure.
Keep live output off. No frontend server is involved.

The first scenario draws a fixture, reuses it, patches both instances, edits a
sequence, cancels a close, discards pending text, reopens and copies the show.
The second exercises transport, the Preview process, four export dialogs,
FSEQ channel placement, attached edits and undo, curve binding and the layer
graph. Renderer tests independently decode saved media to check frame timing
and audio alignment.

## Checking feature boundaries

Check isolated normal and build dependency trees, including for the independent
reference evaluator, and portable crates with default features disabled.
Build each firmware dependency without desktop features. Use the allowed
[dependency graph](spec/README.md#dependency-contract).

Use `node .config/source-size.mjs` for nonblank Rust line counts by responsibility, including show construction in the model. Source includes comments, attributes, build scripts, tooling and helpers in ordinary modules. Dedicated tests, inline test modules, examples and benchmarks have their own column. The reference evaluator is a development-only comparison point.

The 2026-12-20 count through encoding was 17,718 lines, compared with
31,504 in the previous language, frontend and compiler. The new count
includes all of the machine, even its independent admission checks.

| Responsibility | Nonblank Rust lines |
| --- | ---: |
| Values and checked IR | 1,802 |
| Frontend and builtin declarations | 4,001 |
| Model show construction, including assets, routing and live input | 1,318 |
| Compiler, including saturation, extraction and layout | 6,820 |
| Machine, including encoding and validation | 3,777 |

The shared player adds 1,405 lines. Including the 1,369-line independent
evaluator as well brings the total to 20,492. Neither enters the compiler.

## Firmware

Run these checks with the [ESP tools](../firmware/esp32/README.md) configured. Each build replaces `target/firmware/donder-esp32.bin` and audits the linked image. The builds run without a board.

```powershell
cargo fmt --manifest-path firmware/esp32/Cargo.toml --check
pnpm firmware:cargo clippy --release --bin loader --locked -- -D warnings
pnpm firmware:cargo clippy --release --features dig-quad --bin loader --locked -- -D warnings
pnpm firmware:build
pnpm firmware:build --board dig-quad
```

## Benchmarks

Run the Criterion suite from the repository root. Windows pins the benchmark
process to its first permitted logical CPU. On other platforms pin the command
with the host's affinity tool. Use the same machine, power settings and
session for comparisons. Close competing workloads when possible.

```powershell
pnpm bench:effect-vm:quick
pnpm bench:effect-vm
pnpm bench:effect-vm:save
pnpm bench:effect-vm:compare
cargo bench --locked -p donder-compiler --bench render_bench -- --quick 'hero/(render|pack)'
```

Quick mode is a smoke measurement. For a comparison, save the full baseline
before making the change and run the compare command afterward. Criterion
stores the `effect-vm` baseline and reports under `target/criterion/`.

The [five recording cases](spec/acceptance.md) use desktop compilation, all
outputs and no optional asset derivation. The stages have separate timers.

- `cold` starts from an opened project snapshot, before demanding the selected
  show. Each sample gets a fresh session clone and compiler. Opening the
  project and cloning this snapshot stay outside the timer.
- `warm` repeats the same selection, checked program construction and compilation
  on an already demanded session with the same compiler. Both preparation
  cases end with an admitted show. The harness checks their image bytes agree.
- `edit` clones the accepted session once, edits the first clip and validates
  the candidate. Sequences shorten the clip by 1 ms. The console changes its
  description. No edit touches files or invokes the compiler.
- `render` evaluates the logical raster at every tick in the portable
  observations. `pack` repeats just the physical routing and packing of those
  rasters. Each tick has a separate prepared workspace. Jam gets its ordered
  input prefix before measurement. Setup compares both stages to ordinary
  player output. Criterion reports a batch time and the throughput in frames
  per second.

An extra untimed pass reports the peak increase in live Rust heap bytes
for each preparation and edit. It counts requested allocation sizes, including
resizes and frees, above the live bytes at the start of the pass. Process
working set, allocator overhead, native libraries and thread stacks are
separate. Keep raw data in `target/` and summarize the conditions and results
in [performance](performance.md).
