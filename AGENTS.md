# Repository guidelines for the Donder rewrite

## Start here

Read `docs/spec/README.md`, the approved plan, `docs/spec/acceptance.md` and the contracts for the milestone in progress. The implementation is being rebuilt from an approved clean source reset. Preserve current project and script syntax, author workflows, the React interactions, brand, examples and assets. Video-based fixture capture and its pattern were removed. Rebuild tests for the new architecture. Do not recover old implementation source or tests from Git, another checkout, generated docs, caches, prior sessions or agent memory. The prior CLI and data under `target/rewrite-oracle/` are for black-box behavioral comparisons only. Never link or ship them.

The checkpoint and removed implementation are not a design reference. Treat surviving manifests as dependency/version inventories until their packages are rebuilt. Retained UI callers are interaction requirements. Reconnect them to the new generated contract. Old module names, app wiring and machine limits mentioned in guides do not require preserving those internals.

Run the approved milestones in order and advance automatically on passing evidence. Resolve local choices within the contract. Pause for significant behavioral discrepancies, an unclear architectural decision, changes to representation or ownership, or new external dependencies. Report incomplete gates honestly. Do not replace a failed gate with a stub, fallback, disabled check or second path.

## Structure

- Follow the production graph in `docs/spec/README.md`. Independent crates are `donder-values`, `donder-ir`, `donder-machine` and `donder-runtime`. Keep shared and playback code portable. Firmware lives in its separate `firmware/esp32` workspace.
- The frontend elaborates directly into checked IR. The model constructs the whole closed program in that language. Keep one expression vocabulary. The core cannot name a machine, e-class or backend implementation. The reference evaluator depends only on IR and values.
- From the first working slice, every optional optimization and implementation alternative is an egg rewrite with an explicit equality and premises. Extraction chooses a scheduled derivation per target. Allocation and encoding only realize that decision. Exact resource checks, cheap aggregate speed estimates, one winning emission. No symbolic cost interpreter or separate baseline compiler.
- The machine owns instruction and image definitions. Preview, export, desktop outputs and firmware share one player. Keep rendering and input processing allocation-free. Define the spec in code through typed constructors, exhaustive rules, direct semantics and tests. Keep Markdown for explanation.
- Each public API is listed in its crate root or declared public module roots. No glob re-exports or reaching through private modules. Keep `unreachable_pub` and `unnameable_types` in both workspaces.

## Authoring and testing

Preserve `examples/starter`, `examples/stanford_room` and `examples/rydell_house` including local media. Their AGENTS files guide show authors. The starter guide ships with new projects. Use temporary directories for synthetic cases. Never put scratch projects under examples.

Follow `docs/project_language.md` and `docs/spec/projects.md`. The admitted typed project is authoritative. Preserve document ownership, mutual imports, every explicit data field, GUI visibility, editable names and descriptions, and canonical round trips. Save by printing typed data, preserving verbatim scripts. No comment preservation, per-token provenance or typed-to-text mutation phase. Keep editing state split by workflow and object-kind conversion at the DTO boundary.

Tests are explicitly authorized for this rewrite. Build new behavioral and architectural checks with each milestone. Use Criterion only for benchmarks. Report performance separately. Desktop is the primary development target. Classic ESP32 capacity, portable widths and firmware build checks are required. No claim of physical verification without a device.

## Agent-Specific Instructions

### Development version policy

Donder is pre-release with no users or compatibility obligations; the current project and serialization formats are one moving development line; the product version (the workspace `version` in `Cargo.toml`) only counts releases. Do not add migrations, compatibility layers, legacy aliases, shims, version ranges, or fallbacks; change the current implementation, fixtures and docs in place. Do not add fallbacks when something fails; that hides errors. Keep safeguards that detect malformed data, corruption, impossible values, or an actually incompatible current format.

### Rules

- Never reinvent a solved problem. Use dependencies (after asking the user) rather than the wheel. Before adding one, use its latest compatible release and record any reason for an older one beside it. Change only that dependency's lockfile entries (`cargo update -p <crate>`), never a bare `cargo update`; freshness updates are one deliberate pass, because each lockfile change to a widely used crate rebuilds nearly everything. Dependency inspection procedure: `docs/development.md`.
- Avoid strings in internal logic; prefer enums or structured data.
- Single way of doing things; SSOT; minimize clutter.
- Desktop GUI look, wording and behavior follow `BRAND_GUIDE.md`; compose controls from `ui/kit` instead of raw HTML controls.
- All static frontend styling values (colors, typography, spacing, dimensions, shape, motion, breakpoints, and so on) are defined in `apps/desktop/frontend/src/styles.css` and reach runtime code through `theme.ts`. TypeScript and JSX use only CSS-backed or genuinely runtime/data-dependent values. Reuse existing classes and tokens; add a semantic one when none fits.
- `apps/desktop/frontend/src/generated/bindings.ts` and `apps/desktop/gen/schemas/` are generated; regenerate with `pnpm generate:bindings` and the Tauri tooling, never hand-edit.
- Never step frames. Motion is always smooth at the playback rate: a source authored on coarser frames (a Vixen effect on 50 ms frames) is interpolated, never held frame to frame. Effect semantics are independent of frame rate; only scripts that read the `frame` or `frame_rate` builtins depend on it.
- The runtime is 32-bit. `donder-runtime`, `donder-values` and `donder-machine` never use `u64`, `i64`, `u128`, `i128` or `f64` (clippy bans them; `pnpm firmware:build` checks the binary). Details: `docs/development.md`.
- `DesktopState` owns GUI edit transactionality and history. Snapshots are immutable `Arc<ProjectSession>`; an edit makes one candidate clone and shares the accepted snapshot. Mutate clips through `Arc::make_mut` only when they change; mutation helpers edit the candidate they receive and do not clone the session again.
- Background save/render scheduling uses the single latest-request scheduler in `state_tasks/`; do not add another channel scheduler. Preview frames and MP4 export are drawn only by the Preview's wgpu renderer (`apps/desktop/src/preview/`).
- Keep waveform decoding, caching and drawing in `sequence/sequenceWaveform.tsx`, not `SequenceCanvas.tsx`; pass palette values in rather than duplicating colors.
- GUI edits mutate typed domain state only: never construct, inspect or mutate document text, run project checks, or reload from text after mutation. Persistence belongs to the IO save path.
- Do not use git unless the user requests it; work in the user's checkout and do not create worktrees unless asked.
- Do not use `.env` files.
- Keep temporary scripts, profiling captures and build artifacts under the ignored `target/` directory in this repository. Do not commit raw logs, captures, profiler output, screenshots or implementation journals; record durable results, with date and conditions, in `docs/performance.md`.
- Docs describe current behavior and durable contracts. Consolidate superseded investigation notes into the current reference and remove the journal.
- Avoid unrelated edits to lockfiles, IDE files and generated assets.
- Do not start or leave a frontend dev server running; the user needs `pnpm tauri dev` to own the port.
- Do not jump to editing when the conversation is diagnosing or discussing design. When planning, ask relevant questions and list the files the plan affects.
- Run focused checks during reconstruction. Once restored, run `cargo fmt`, `pnpm check` and `pnpm firmware:build` and fix regressions. Not needed for docs, example projects or other changes the checks do not cover.
- Do not switch to a git branch other than `main` unless the user specifically asks for it
