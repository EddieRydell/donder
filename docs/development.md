# Development

## Get started

The main Cargo workspace contains the host libraries in [crates](../crates/),
the CLI and the [Tauri desktop application](../apps/desktop/). The React
frontend lives in [apps/desktop/frontend](../apps/desktop/frontend/).
[Firmware](../firmware/esp32/README.md) has its own workspace, toolchain and
lockfile. See [architecture](architecture.md) to find the owner of a change.

Use the toolchain in [rust-toolchain.toml](../rust-toolchain.toml) and the
Node.js and pnpm versions in [package.json](../package.json). Install the
[Tauri prerequisites](https://tauri.app/start/prerequisites/) for your host.
From the root, install dependencies and check a project.

```sh
pnpm install
cargo install cargo-hakari --locked
cargo run --locked -p donder-cli --bin donder -- --path examples/starter check
```

Use `pnpm tauri dev` for interactive development. Let it start the frontend
server. Use the [built desktop checks](testing.md#windows-desktop-interaction-checks) for
repeatable application tests. Keep scratch projects, output and captures
under `target/`, outside the [example projects](../examples/).

## Checks

For a focused Rust change, choose the packages that own the behavior.

```sh
cargo test --locked -p donder-values -p donder-reference
cargo test --locked -p donder-compiler -p donder-machine -p donder-runtime
cargo test --locked -p donder-model -p donder-project-io -p donder-editor
```

Compile `donder-compiler` with the `tooling` feature to inspect
`Compiler::evidence()` after a run. It includes selected rules, execution
scopes, storage layout, search counts and emission count.

`pnpm check:core` covers Rust formatting, Hakari freshness, the dependency
boundaries, strict Clippy and workspace tests. `pnpm rust:boundaries` checks
normal and build dependencies in both workspaces under unified and isolated
features. It checks each main-workspace package in isolation, tests the
checker against synthetic workspaces and exercises the firmware audit parsers.
Only the [board builds](#firmware-runtime-constraints) check linked firmware.

For the [full gate](testing.md#the-gate), run `cargo fmt` and `pnpm check`.
This adds frontend lint, unused-code checks, production build, frontend tests
and host firmware tests. Host storage tests require a C compiler and native
libclang. Set `DONDER_HOST_LIBCLANG_PATH` to the library file or its directory.

| Platform | Install | Path |
| --- | --- | --- |
| Windows | `winget install LLVM.LLVM` | Your LLVM `bin` directory, commonly `C:\Program Files\LLVM\bin` |
| macOS | `brew install llvm` | The `lib` directory under `brew --prefix llvm` |
| Debian/Ubuntu | `apt install libclang-dev` | The LLVM `lib` directory containing `libclang.so` |

## Generated files

Regenerate the artifacts affected by a change and verify the results before
submitting. The command definitions live in [package.json](../package.json).

| Source | Command | Result |
| --- | --- | --- |
| Effect builtin catalog | `pnpm generate:builtins` | [Builtin reference](effect_builtins.md) |
| Typed data definitions | `pnpm generate:schema` | [Field inventory](spec/schema.md) |
| Desktop commands and DTOs | `pnpm generate:bindings` | [TypeScript bindings](../apps/desktop/frontend/src/generated/bindings.ts) |
| Application capabilities | Tauri build tooling | `apps/desktop/gen/schemas/` |

## Errors

- Project IO reports diagnostics with a path, code, severity, message and
  source positions. A missing asset warning belongs at the document that
  references the asset. Source columns use UTF-16 code units for LSP and Monaco.
- Model edit errors identify the affected object, member and field. Map the
  site to its GUI control without printing or reparsing the document.
- For activity failures, name the action and the relevant file, controller
  or device. Preserve the reason through to the UI.
- Keep filesystem operations in their owning IO layer. Use `fs_err` for
  path-aware errors and see [clippy.toml](../clippy.toml) for restricted calls.

## Firmware runtime constraints

`donder-values`, `donder-machine` and `donder-runtime` are 32-bit
`no_std` libraries. The portable Clippy checks ban wide numeric types. The
firmware audit checks for wide arithmetic helpers in the linked instructions
of all three libraries. It also checks instruction RAM placement, the show
and DMA regions, heap and stacks, and RTC buffers. See
[machine resources](spec/machine.md) for capacity accounting.

Follow the [firmware setup](../firmware/esp32/README.md#toolchain) for the
pinned SDK and its environment variables. These commands run from the
repository root and do not flash a device.

```sh
cargo fmt --manifest-path firmware/esp32/Cargo.toml --check
pnpm firmware:cargo clippy --release --bin loader --locked -- -D warnings
pnpm firmware:cargo clippy --release --features dig-quad --bin loader --locked -- -D warnings
pnpm firmware:build
pnpm firmware:build --board dig-quad
```

Both board builds write `target/firmware/donder-esp32.bin`. The last one
determines its pin mapping. Report physical output, timing and DMA completion
separately from linked checks.

## Builds

[Cargo Hakari](../.config/hakari.toml) unifies dependencies for host crates
through `donder-workspace-hack`. It excludes `donder-values`,
`donder-machine`, `donder-runtime` and `donder-device-protocol` to keep
host-only features out of firmware. After changing dependencies or features,
run `cargo hakari generate` and `cargo hakari manage-deps` and review the
changes. Different profiles, compiler wrappers or `RUSTFLAGS` can require
separate builds.

For benchmarks use Criterion through `pnpm bench:effect-vm:quick` or
`pnpm bench:effect-vm`. Keep raw results under `target/`. See
[performance](performance.md) for recorded conditions.

## Dependency maintenance

Dependency freshness is checked locally, not by external update PRs. Inspect
both Cargo workspaces and the pnpm workspace; the ESP32 workspace under
`firmware/esp32` has its own manifest and lockfile and is checked separately.
Use read-only checks: `pnpm outdated`, `pnpm audit`, `cargo outdated
--workspace`, `cargo deny check advisories -W unmaintained`, and `cargo tree -i
<crate>`. For firmware use `--manifest-path firmware/esp32/Cargo.toml` with
`cargo outdated` and `cargo tree`, and run `cargo deny` from `firmware/esp32`
(it takes no `--manifest-path`). The `-W unmaintained` form keeps
vulnerability advisories fatal while printing inherited unmaintained packages.
Check direct and transitive dependencies, including SDK and HAL packages.
Do not update a manifest or lockfile during an inspection. Report separately
available upgrades, security advisories, unmaintained transitive packages,
upstream Git patches, and intentionally pinned hardware SDK revisions, and
summarize before making changes.

Upgrades land together in one pass, not alongside other work: a lockfile
change to a widely used crate (`serde`, `syn`, `proc-macro2`, `windows`,
`tauri`) gives everything downstream a new hash and costs a near-cold build.
Adding a dependency changes only its own entries (`cargo update -p <crate>`),
never a bare `cargo update`, and is followed by `cargo hakari generate` and
`cargo hakari manage-deps`.

See [testing and benchmarks](testing.md) for where tests live and the
benchmark workflow, and [architecture](architecture.md) for how the crates fit
together.
