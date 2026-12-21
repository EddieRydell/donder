# Architecture

A project describes what to play. The host resolves one sequence or console
and its requested outputs into a checked program. The compiler chooses how
to run that program, and the player evaluates it at requested times. The same
player supplies Preview, exports, live output and ESP32 firmware.

```text
project documents + scripts + media
              |
        ProjectSession          editor / CLI / language server
              |
        Project::program       selected sequence or console
              |
        ir::Program            original geometry, signals, controls and routes
              |
        Compiler::compile      target and resource constraints
              |
        machine::Executable    admitted image and layout
              |
        runtime::Player        ordered inputs and time
              |
            Frame              logical colors and packed ports
```

The [dependency contract](spec/README.md#dependency-contract) shows which
crates may call which others. The diagram above follows the data. For example,
the model creates IR and the compiler consumes it. The application calls both.

## Find the owner

### Authoring

| If you need to change | Start here |
| --- | --- |
| Lexing, script syntax, builtin signatures, type checking or elaboration | [donder-frontend](../crates/donder-frontend/src/lib.rs) |
| Project declarations, validation, references, edit repairs, fixture geometry or show construction | [donder-model](../crates/donder-model/src/lib.rs) |
| Document loading, ownership, imports, text recovery, canonical printing, saving or asset preparation | [donder-project-io](../crates/donder-project-io/src/lib.rs) |
| How typed data fields become codecs and schema information | [donder-data-derive](../crates/donder-data-derive/src/lib.rs) |
| Decoding songs, detecting beats or deriving audio features | [donder-audio-analysis](../crates/donder-audio-analysis/src/lib.rs) |
| xLights or Vixen readers and conversion to project data | [donder-import](../crates/donder-import/src/lib.rs) |
| Shared edit workflows, history, editor projections, GUI requests or attached CLI sessions | [donder-editor](../crates/donder-editor/src/lib.rs) |
| Language Server Protocol requests and working-copy analysis | [donder-language-server](../crates/donder-language-server/src/lib.rs) |

### Compilation and playback

| If you need to change | Start here |
| --- | --- |
| Number, color, tick, missing-value or primitive semantics | [donder-values](../crates/donder-values/src/lib.rs) |
| Expression types, scopes, resources, observations, signals or transitions | [donder-ir](../crates/donder-ir/src/lib.rs) |
| Direct evaluation for semantic comparisons in tests | [donder-reference](../crates/donder-reference/src/lib.rs) |
| Projection, equalities, target selection, scheduling or emission | [donder-compiler](../crates/donder-compiler/src/lib.rs) |
| Instruction encodings, image admission, workspace layout or capacity reporting | [donder-machine](../crates/donder-machine/src/lib.rs) |
| Console event application, instruction execution, sampling or packing | [donder-runtime](../crates/donder-runtime/src/lib.rs) |
| E1.31 and Art-Net streams, test patterns or FSEQ export | [donder-output](../crates/donder-output/src/lib.rs) |
| GPU presentation, PNG and video rendering | [donder-preview](../crates/donder-preview/src/lib.rs) |
| Discovery records, transfer, clock, scheduling and console messages | [donder-device-protocol](../crates/donder-device-protocol/src/lib.rs) |

### Applications

- [The CLI](../crates/donder-cli/src/main.rs) reads projects from disk. An
  explicit `--attach PID` targets a running editor and its accepted working copy.
- [The desktop host](../apps/desktop/src/main.rs) owns application state,
  Tauri commands and integration with audio, output devices and Preview.
  [React](../apps/desktop/frontend/src/) uses generated command types.
  [The task scheduler](../apps/desktop/src/state_tasks/) coalesces superseded
  background requests by workflow.
- [The firmware](../firmware/esp32/src/lib.rs) owns the controller's show
  region, transport and network services. [Board startup](../firmware/esp32/src/bin/loader.rs)
  assigns network and storage to core 0 and playback and I2S1 to core 1.
  [Device storage](../firmware/esp32/crates/donder-device-storage/src/lib.rs)
  persists the controller's name and station configuration in LittleFS.

## Trace an edit

A [project session](../crates/donder-project-io/src/session.rs) tracks the
documents behind declarations, their saved versions and the typed project.
Imports can form cycles. A sequence can stay deferred until a command needs
its contents. `donder check` requests full validation.

For a GUI request, the desktop uses the [editor workspace](../crates/donder-editor/src/workspace.rs)
to make a candidate from the accepted snapshot. The model applies typed
changes and reports other references they would affect. The editor can
offer a repair before committing. A rejected or cancelled change leaves the
accepted project and history intact. Accepted snapshots can be shared with
render and save jobs.

A text buffer can contain an invalid intermediate edit. Diagnostics describe
that buffer while the accepted snapshot remains available. A save prints
changed data from typed state, keeps scripts verbatim and checks the saved
version of each affected path for external changes. Undo after saving still
compares against the current disk baseline. See [project rules](spec/projects.md)
and [saving](project_language.md#saving).

## Trace a pixel

1. [Preparation](../crates/donder-project-io/src/session/prepare.rs) resolves
   authored media through the host asset cache. The model binds script
   definitions to clips, operator inputs, automation and controls in
   [one program](../crates/donder-model/src/program.rs). An open definition
   can have higher-order helpers. A recurrence must carry first-order state,
   including inside a tuple or field. The [IR builder](../crates/donder-ir/src/builder.rs)
   checks that constraint.
2. [Projection](../crates/donder-compiler/src/projection.rs) computes which
   pixels the requested outputs need. A blur can read an unpatched neighbor.
   Storage may be dense while script indices, coordinates and target counts
   still describe the original layout. See [output selection](output_selection.md).
3. The compiler adds legal alternatives in an [equality graph](../crates/donder-compiler/src/graph.rs).
   Only this crate uses egg. [Extraction](../crates/donder-compiler/src/extract.rs)
   checks schedules against the target's capacity, estimates work and emits
   one winning image. A search limit is distinct from a proof of infeasibility.
   The `tooling` feature exposes `Compiler::evidence()` for inspection.
4. The machine validates the encoded data, control flow, typed accesses,
   routes and storage requirements. The player can own its workspace or take
   a caller-provided slice. The ESP32 uses the latter. [Machine resources](spec/machine.md)
   account for both the image and workspace.
5. The host or firmware feeds ordered input events to `Player::apply` and
   calls `Player::render` at a tick. Rendering and event application use the
   admitted storage without allocation. Preview reads logical colors. Network
   streams, FSEQ and the board's LED encoder consume ordered ports.

For a discrepancy, compare [direct observations](spec/shows.md) with a player
frame at the same tick and with the same input history. The reference
evaluator depends on IR and values, so it can check results independently
of extraction, encoding and playback. See [testing](testing.md) for the
comparison workflows.
