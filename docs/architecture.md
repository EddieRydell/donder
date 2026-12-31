# Architecture

The [executable specification](spec.md) links each translation to its owning crate. Firmware builds use only the VM and shared playback types from this pipeline.

Donder turns a folder of source documents into frames of LED color. Each stage
has one owner:

```text
.donder documents → donder-frontend → donder-project-io
                                             ↓
                              donder-model → DonderProject ← GUI edits
                                             ↓ show(id, retain)
                                      SelectedShow
                                             ↓ program()
                                    donder-compiler
                                             ↓ PreparedShow
                                     donder-runtime
                                             ↓
                            preview, live output and ESP32
```

## Crates

| Crate | Owns |
| --- | --- |
| `donder-language` | Shared values and clocks, [checked surface expressions](../crates/donder-language/src/surface/expressions.rs), [semantic IR operations](../crates/donder-language/src/ir) and VM programs. Each language feature builds independently. The embedded subset uses `no_std + alloc`. |
| `donder-frontend` | Script checking, diagnostics, source maps, recovery and the builtin catalog, plus data parsing, schemas and canonical printing. |
| `donder-data-derive` | `#[derive(Data)]` for the data-document types: a type's Rust definition is its project-language schema, records for structs and choices for enums. Used by `donder-project-io`. |
| `donder-model` | The typed domain model: fixtures, the layout, routes, controllers, input devices, sequences, consoles, script definitions (effects and operators), opaque object ids, geometry preparation, validation, and the validated edits that change it: `ProjectEdit::Put` and `ProjectEdit::Remove` batches over one `Object` enum. |
| `donder-project-io` | Source documents and object addresses, imports, linking, diagnostics, the data-document schema (`document/types.rs`, derived by `donder-data-derive`), loading declarations into typed state, printing them back, saving and project copies. See [project language](project_language.md). |
| `donder-esat` | AOT-compiled `oatlog` per-body equality-saturation engine, interval bounds, and IR opcode alphabet. Isolated so edits to `donder-compiler` do not re-run the `oatlog` proc-macro. |
| `donder-compiler` | Lowering, composition, semantic optimization, contextual VM extraction and WGSL GPU shader code generation. Only the selected implementation is encoded. |
| `donder-gpu` | WGSL GPU compute runtime (`wgpu`) and multi-frame batch evaluator for Preview, live output, and exports on desktop. |
| `donder-runtime` | `no_std + alloc` show playback, the same on the host and the firmware: a trusted show in memory (`PreparedShow`) and its evaluation into one buffer it owns (`ShowPlayback`) by the private strip interpreter. The show's record layouts (`format`) are private to it. The default `host` feature adds clip rasters. The `builder` feature exposes image construction and resource accounting. Playback tracing is separate. |
| `donder-runtime-iram` | `#[iram]`: under the runtime's `iram` feature, links a function, or every function of an impl, into ESP32 instruction RAM (`.rwtext`). |
| `donder-output` | E1.31 and Art-Net transports, and FSEQ v2 export for FPP. |
| `donder-device-protocol` | The editor-controller wire protocol, `no_std`: HTTP paths, the access point password, the JSON commands and replies, and the UDP clock packets. The desktop and the firmware both use it. |
| `donder-audio-analysis` | Beat and downbeat detection from song audio: decoding, the log-mel spectrogram and the embedded Beat This! model (small, MIT licensed) run with tract. Host-only. |
| `donder-language-server` | The language server for data documents and scripts, independent of its transport. See [Text editing](#text-editing). |
| `donder-import` | Importing an xLights show's or a Vixen profile's layout, controllers and routes into a project: one reader per source and one shared project builder. Used by both editor hosts and the CLI. |
| `donder-preview` | The window and offscreen wgpu renderer, PNG frames and synchronized MP4 export in `crates/donder-preview`. |
| `donder-cli` | Explicit desktop attachment, `source`, `preview`, `check`, `render` (fixture colors at chosen times), `export-fseq`, `import`, `test` (test patterns to live controllers), `lsp` (the language server over stdio) and `builtins` (the generated builtin reference). `preview`, `render` and `export-fseq` accept `--compute cpu\|gpu`. |
| `donder-editor` | Typed GUI projection, edits, bounded undo/redo history (`EditHistory`), selection, clipboard and model conversion shared by desktop and web, and in its `dto` module the serialized editor contract exported to TypeScript. Edit helpers mutate the candidate session they are given. |
| `donder-test-support` | Dev-only playback workloads shared by runtime and compiler tests and benchmarks. |
| `donder-workspace-hack` | Generated by cargo-hakari: one dependency feature set for every Cargo command; see [development](development.md#builds). |
| `apps/web` | Browser bindings for the project workspace, shared editor, compiler, language server, import and export services, and WebGPU Preview. The same React frontend selects its host through `#host`. |
| `apps/desktop` | The Tauri app: workflows, background scheduling and history in `desktop_state` and `state_tasks`, platform IO, the Preview subprocess bridge (`preview/`: host, playback clock and pipe protocol over `donder-preview`), and the React frontend. |
| `firmware/esp32` | The controller firmware, a separate Cargo workspace. See [ESP32 loading](esp32_loading.md). |

Each crate's `lib.rs` is its public facade; implementation modules are not
alternate entry points.

## Editing

After loading, the typed `DonderProject` is the model. `SourceProject` records
the import graph, script source text, asset references and each document's
declared objects by id and name; it is not a second editable model. Loading
assigns every object a fresh session identity, an opaque id from one
project-wide counter, so references and the objects they name agree whatever
order they are read in. The model knows objects only by id: a declared object's
document and name live in the source inventory alone. Every typed object has
exactly one declaration. The project includes everything declared in the
documents reachable from its root.

The desktop captures the working texts in parallel and reads the imports and
declaration of each standalone sequence of at least 64 KiB. The Project page
lists these reserved identities in declaration order. Small files, mixed
documents and shared definitions load in full. Opening a deferred sequence
or restoring its active tab resolves the captured body against the accepted
session, validates it and admits its playback inputs. Errors and missing asset
warnings in that body appear at this point. A failed load leaves the source
available for repair in Text. The editor keeps opened shows in memory and
checks their bodies again on source changes. Loading alone creates no undo
step. Undo and redo load the active and playing shows if the restored snapshot
predates their first use.

Local sequence and console edits can keep other sequences deferred. Structural
edits and path changes load all remaining bodies first. A deferred document
cannot be printed, and saving the desktop working copy writes only dirty
buffers. CLI `check` validates every reachable body. Targeted `render`,
`preview` and `export-fseq` use the same lazy index as the editor and derive
only the assets their selected sequences need. Unchanged scripts reuse checked
open definitions. Changing a script invalidates dependent resolution and validation.

The GUI host's `Commands` object also serves attached clients. At frontend
build time `apps/desktop/frontend/bindingMetadata.mjs` uses the TypeScript
compiler to reflect the Specta bindings, including nested input types and
parameter order. `src/editorBindings.ts` in that frontend intersects the
result with the running host's own methods, validates named JSON arguments,
supplies progress channels and applies returned snapshots to the shared store.
The private reply channel is excluded. New GUI actions require no CLI or MCP
registration. Regenerate the bindings and rebuild the editor. Browser
availability follows the same host implementation the GUI uses.

A desktop advertises its PID and a random local capability in the user's home
directory under `.donder/sessions`. The CLI contacts a loopback listener only for
`sessions` and `--attach`. The webview samples the open timeline on request.
A change of editor, selection or focus invalidates the token used together with
the project epoch and revision. Under the authoring lock, a batch reconciles
external changes before preparing a single candidate and history entry.
Attached preview takes an immutable session and releases that lock before
rendering. The client chooses and writes the destination. See the
[sequencing guide](sequencing.md).

A session edit validates the candidate, then adds the imports its references need and
a root import for every document the root no longer reaches, such as a new
object's own file, so editors never add imports themselves. Moving a document
changes where an object is written, not the references to it; making one
independent copies it under fresh ids. Saving prints names back from the ids,
so data documents are exactly the typed state: saving prints the canonical text
of each project-owned data document, and scripts are kept byte for byte. State
that outlives a reload, such as the desktop's render target, keeps declarations
(document and name) and resolves them in each new session.

Loaded and historical states are immutable `Arc<ProjectSession>` snapshots. A
GUI edit:
1. clones the current session once, sharing unchanged stores and clips;
2. mutates that candidate's typed state;
3. validates the edit, repairing what it left broken;
4. asks the person to confirm repairs that remove or change what they made;
5. publishes the accepted snapshot to state, history, save and render work.

An audio curve stores only its local settings in the typed project. Host
derivation shares unscaled 50 Hz RMS levels by audio asset and band. Model
admission smooths them across the song, selects the clip or operator window
and simplifies the shaped envelope within 1/255 at the original samples.
The graph preview and baking use the same envelope calculation. Playback
receives ordinary curves, with no audio decoding or filtering on the device.

The audio analyses, font rasters and decoded images effects read are derived
from asset files, not documents: the project holds them beside its typed
state (`DonderProject::with_derived`), outside its equality, and admission
binds each analysis's samples to its hidden program parameter and each raster
or image to its parameter. `donder_project_io::assets::derive` reads each file once. The desktop
derives what a snapshot lacks on the latest-request scheduler, keeps results
by file and settings, and installs them as a new snapshot under a new
revision, which adds no history and dirties no document; until then, and
after a failure the transport bar shows, audio reads as silence, text as
blank and images as black. The CLI derives everything when it loads a project and fails if it
cannot.

The model has one store per kind of object, keyed by id, in the order the
loader meets the declarations. `DonderProject::get::<T>(id)` finds an object of
kind `T` and `objects::<T>()` lists every one, so there is one lookup for every
kind. Every model edit is a batch of `ProjectEdit`s:
`Put(Object)` writes an object under the id it carries, in place of the object
with that id or as a new object, and `Remove(ObjectId)` removes one;
`PutMember(Site, MemberValue)` writes a member in place of the one with its id,
and `RemoveMember(Site)` removes a member or the part of one its field names.
The batch is validated as one change. Effects and operators are one kind of object, a
`ScriptDefinition`; a clip checks that its definition is an effect and an
operator node that its definition is an operator (`DefinitionProblem`).

A `DonderProject` exists only validated, so every reference it holds
resolves. It hands out objects as `View`s (`project/view.rs`): an object with
its id and project, whose methods follow its references without failing, such
as a console's clips. The project root holds what the project plays on:
`layout()`, the one layout every fixture target names a fixture or group of,
`controllers()`, `input_devices()` and the root's `routes`. An id from outside
the project, such as a request, stale UI state or a CLI flag, is checked once
with `view(id)`, which is `None` when the project lacks it; from then on the
view's references are followed, not looked up again.

Every domain rule lives once
in the model's validation. A broken rule is a `ProjectValidationError`: the
object it concerns and a typed `ValidationProblem`; its sentence is written
once, in `Display`. Every place in a project has one address, a `Site`
(`site.rs`): an object, a `Member` of it (a clip, layer, automation clip, event,
control, port, route, layout item, ...) and a `Field` of either.
`ProjectValidationError::site` says where a problem lies, repairs and edits
name where they change, and `DonderProject::member` finds what a site names. The
model refuses an edit it cannot apply with an `EditRejection`.

An edit never fails because of what it leaves broken elsewhere. Each
`ValidationProblem` says how its member gives way (`give_way`, matched
exhaustively in `validation/repair.rs`), so a new rule must say it: a
`Repair` is the problem's site and a `GiveWay` (`Remove`, `Shrink`, `Reset`,
`Forget`), applied to a member the edit left alone, until the project is
valid. A member the edit added or changed
never gives way; when it breaks a rule, or no repair answers a problem, the
edit is refused. In a conflict, such as overlapping outputs or two automation clips
on one parameter, the untouched side gives way. Repairs only remove or shrink,
so they end. `DonderProject::take_repairs` returns what an edit repaired; a
repair that removes or changes something the person made needs confirmation,
one that only forgets what pointed at something gone does not. The desktop
holds an edit that needs confirmation until the person confirms it, and
`repair_changes` says what it changes. Deleting a document from the
workspace removes the objects it declares the same way (`remove_documents`).

`DonderProject::for_each_reference` is the one listing of every reference from
one object to another; project IO uses it to keep imports visible.

The GUI addresses an object by its document path and declared name, and the
object's kind picks its editor. `apply_edit` is the one entry for GUI
edits: `GuiEdit::Put` writes a value at sites of the open object (a name,
description, color, a clip's timing or effect, a parameter, ...), the same
field of several members together, by copying each member, setting the field
and writing it back; `GuiEdit::Remove` removes what a site names, and what
named it gives way. A `GuiSite` mirrors the model's `Site`, with no object for
the open one. Renaming or removing an object alone in its file renames or
deletes the file. The remaining kind-specific edits (`GuiEdit::Sequence`,
`Layout`, ...) compute what they write: adds, splits, moves, arranges, pastes.
Every edit returns one `GuiEditUpdate`: the changed document, the selection a
selection edit leaves, what a cut or paste took, and the names it created.

A rejected edit leaves the previous snapshot untouched. GUI edits never touch
document text, never run project checks, and never reload from disk. The
sequence clipboard is the one exchange with text: copy prints the selection as
a document of its own (`write_sequence_clipboard`), and paste reads one with the
loader beside the session's printed documents, interning each address to the
id the session gives it (`read_sequence_clipboard`); the desktop reads and
writes the system clipboard from Rust. Saving and
render refresh are scheduled from the accepted revision through the single
latest-request scheduler in `state_tasks/`.

Project workflows own ordering, external-edit preconditions and rollback. A
rename publishes its new paths even if a later preference refresh fails, and a
failed staging restore reports where the original payload was kept. The desktop
accepts only the current preferences format; there are no migrations.

## Text editing

Both hosts edit text in Monaco, and every language feature comes from
`donder-language-server`: diagnostics with quick fixes, formatting, semantic
tokens, hover, definition, references, rename, completion, the outline and
signature help. Semantic tokens are the only highlighting; there is no
TextMate or Monarch grammar.

The server is a plain `Server::handle(message) -> replies` loop with no async
runtime. Requests use the current texts and the latest project check.
For a deferred sequence, the first request for its links indexes that body
against the captured texts. Cross-file references and renames require the
complete index, built once per snapshot on demand. Each document keeps what the server
derives from its text (line index, syntax tree, tokens, script analysis) until
the text changes, so requests on a very large document do not lex or parse it
again. Clients sync documents incrementally, and data documents are colored
through `semanticTokens/range`, only where they are shown. The host calls
`Server::idle` once messages pause for `IDLE_DELAY_MS`; that is when the
latest check is taken and its diagnostics published. Features read:
- the check's `ProjectIndex`, which links each name in a data document to what
  it resolved to, for navigation across documents. It is used only while every
  open document still has the text the check read; definition, references and
  rename first take a new check;
- `donder_frontend` for data and scripts. Both use partial parses and tokens to keep editor assistance available during edits.

Who checks the project depends on the host:

| Host | Server | Checks | Transport |
| --- | --- | --- | --- |
| Desktop | `Server::with_source`, a thread in the app process | `DesktopState`, whose working-copy check the server publishes through its `DocumentSource` | The `language_server_send` command and the `language-server-message` event |
| Browser editor | `Server::with_source` in the editor worker | The mounted project and its source drafts through `DocumentSource` | Worker messages |
| Other editors | `donder lsp` | The server | stdio |

The desktop uses `check_editor_project`. Full checks use `check_project` or
`check_shared_project`. They share one loader and reuse unchanged readings
through `ProjectCheckCache`. A check reads each
document once, its override or its file, and loading, the per-document syntax
report and the unreferenced-document warnings all read that text.
`ProjectCheckReport::into_session` gives the loaded project or its
diagnostics; loading reports nothing but `IoDiagnostic`s, which are also the
diagnostics the desktop serializes to its frontend and the language server
publishes. Loading resolves names to ids, converts documents into typed state
and records links; the model then validates the project, and an error is placed
at the text of the object, member and field it names. The desktop's text editor sends Monaco's edits to
`update_document` as they happen, and snapshots carry no document text: the
editor reads it with `document_text` when it opens a document and when the
document's revision moves for another reason, such as a GUI edit or a reload.

The frontend's `LanguageClient` (`ui/source/languageClient.ts`) maps the
protocol onto Monaco's providers. Edits to documents Monaco has not opened,
such as a rename's, go to `apply_text_edits`, which opens them as unsaved
working copies.

## Show compilation and playback

The project loader caches checked definitions by source. A model edit reuses
each unchanged definition and validates its arguments. Show compilation
connects those calls to clip clocks, layer mixes, operator ports and console
inputs. The show graph uses logical identities. A separate placement table
owns builder handles and maps live inputs to the console store.

The [sequence compiler](sequence_compiler.md) lowers checked definitions into the
native `oatlog` canonical [`TermStore`](../crates/donder-compiler/src/store/mod.rs) and runs
confluent simplification, binding, specialization, and show routing on one
thread. Competing per-body rewrites run in batched AOT-compiled `oatlog`
theories ([`donder-esat`](../crates/donder-esat/src/engine.rs)),
choosing lexical witnesses by additive cost before
[whole-show congruence](../crates/donder-compiler/src/show.rs) and
[extraction](../crates/donder-compiler/src/optimize/extract.rs) select a show
from physically admissible placements. The VM maps selected `TermStore` terms
to self-contained virtual registers (and the desktop GPU path lowers them to
WGSL compute shaders via [`donder-compiler/src/gpu`](../crates/donder-compiler/src/gpu/mod.rs)
and `donder-gpu`). Its scheduler, resource accounting and
encoder share one physical schedule. Every successful build checks the
predicted image and workspace sizes against the finished show.
See the [source index](spec.md).

`project.show(show_id, retain)` resolves the selection or returns `SelectionError`.
`selected.controls()` maps console inputs. The editor reuses `Compiler` across snapshots
and calls `compiler.compile(selected.program())`. A `TargetError` leaves the project editable.
`Retain::All`, `Controllers` and `Outputs`
select hardware outputs. An output is one byte stream for an
E1.31 or Art-Net controller's channels across all its universes, which the
transport splits into universe packets, so a route or a pixel can straddle a
universe boundary; or one Donder port.
Project loading resolves imports and names. Model selection resolves layouts,
groups and device selection before playback.

A prepared show, a sequence's or a console's, is encoded as a header, a section table and sections of
fixed-size records that refer to one another by index. A `PreparedShow` holds
those bytes in memory, and playback reads the records where they lie.
Admission checks the format version, length, aligned section boundaries,
content ID and required timing metadata. Record references and bytecode
still require a trusted compiler. Its
`workspace_bytes()` is the exact size of its playback buffer.
`prepared.into_playback()` (a `ShowPlayback`) owns that buffer and lays the nodes' frame buffers, scan
frames, port bytes, the strip workspace and a console's state out in it,
and each later call borrows them again. `evaluate(time)` returns
borrowed fixture colors and packed controller bytes at the requested microsecond.
It reuses the previous result only at the same tick with unchanged inputs.
Output dithering still uses the frame number. Evaluation cannot
fail and does not allocate. The VM and record layouts are private to the
runtime; callers build shows only through `ShowBuilder`'s owner-bound
handles: one `clip` call places a bound program on a target for a while,
`operator` and `mix` build the graph, and `route` packs a target into a
port through an optional gamma and brightness table, which the builder writes
once. Equal programs are written once.

Evaluation pushes whole frames through the signal graph. The nodes run in
topological order, each into a frame buffer that is reused once its last
reader has run; the playback buffer holds as many as the show uses at once,
one after another: a layer max-composites its active clips,
found by a binary search over its clips' start order and latest ends; an
operator runs over every pixel and reads its inputs' frames of this frame at
any pixel; a mix keeps each channel's maximum. A layer with no active clip
writes a black frame, and while every input of a node is black, a mix writes
black and an operator with a proven black-input color writes that color
without running its program. Nothing carries from one frame to the next, so
every frame depends only on its time. Colors are 32-bit floats per channel
throughout; only packing the output bytes narrows them. Packing clamps each
channel to 0..1 and reads it through the route's table, interpolated, as a
level in 1/256 of a byte, then rounds it to the nearest byte or, on a dithered
route, against a threshold that cycles over eight frames and is offset per
pixel, so the bytes average to the exact level.

The same `PreparedShow` runs in three places. All three map wall time to
show time and choose rendered frames through `donder_language::time::PlaybackRate`, so a
playback speed and its frame timing (scaled or constant) behave identically
everywhere:

- **Preview.** The desktop sends the encoded show, projected fixture
  geometry and clock anchors to a separate winit/wgpu process when their
  revisions change. Each pipe message is a JSON header and a binary payload;
  the show and fixture instances travel as raw bytes. That process evaluates frames itself, so pixels never cross
  Tauri IPC. Audio state arrives as timestamped anchors that the Preview
  interpolates and corrects to. A separate process also keeps GTK and wgpu from
  sharing one Wayland surface. The Preview draws the layout flat or, with
  **3D preview** on, in perspective from a camera the mouse orbits; exports
  share its renderer and camera.
- **Live output.** One switch for every controller type. While it is off, Play
  plays only the Preview. While it is on, the desktop service evaluates
  controller bytes and sends them over E1.31 or Art-Net, and drives the project's
  Donder controllers, which play uploaded shows on the editor's clock
  (`desktop_state/device_playback.rs`). Output is opt-in and fails
  closed: turning it off blacks out active ports, terminates E1.31 streams and stops
  Donder controllers. A controller that is missing or fails is reported in the
  live-output status and does not stop the others. mDNS discovery runs only
  while live output drives Donder controllers or a view that lists them is open.
- **Controllers.** Shows, built for a controller's ports, are sent to the
  ESP32 loader, which keeps them in RAM beside their playback buffer until
  the next show or a restart.

Perform mode plays a console instead of a sequence (`desktop_state/perform.rs`).
Starting arms the console on the project's controllers and starts a session clock;
sequence playback stops until the performance ends. Keys from the main window
and from the Preview (forwarded over its event pipe), MIDI and OSC are stamped
on the session clock when the desktop receives them and become `ConsoleEvent`s:
an `InputEvent` (a control by its index in `ArmedConsole::controls`, a note,
press, release or move, and a value) at its time. The desktop keeps only which
presses are held (`desktop_state/perform/inputs.rs`), so a repeating key
presses once. The events fan out in order to every evaluator, and each routes
them itself: the live output worker plays its own `ShowPlayback` on the
session clock, the Preview receives the console show as its content, then the
events as they arrive, with the session time as its clock anchor, and each
Donder controller plays its part of the console (`desktop_state/device_playback.rs`,
`device/console.rs`). An evaluator that joins mid-performance replays the
performance's events from the start. Frame caches include the events applied,
since an event changes a frame without changing its time.

The show is trusted: only the host builder writes it, so opening it
(`PreparedShow::decode`, or `PreparedShow::read`, which lets the caller write
the bytes in place) checks nothing but its format version, and playback
indexes records without checking them. The header holds an `id`
(`PreparedShow::id`), a hash of the show the builder writes, which a
controller reports so a host can tell which show it holds; playback never reads
it. A console is a show with voices, live mark
collections, live automations and its routing: how many controls it reads, each
`On`'s actions, each clip's voices and played values, and the `Start` it runs
for each `always` clip. `ShowPlayback` routes each input (`console.rs`),
keeping the only performance state: the copy each voice last started, when
and for how long, and whether it is held, each axis's position, each live
automation's last value and the held presses. The playback buffer holds the
live store: three words per live automation (its value, its integral's base
and the seconds that base holds from) and the snapshots of those integrals
at each clip's start, which `Start` writes, and which a `Set` updates for
clips yet to start. A new playback starts the
`always` clips. Routing issues commands (`Start` with a duration, `Stop`,
`Mark` and `Set`), which change only the playback buffer; before each frame,
a held copy whose length ended starts again where its next pass begins.
Every console clip, `always` clips included, is a voice, with as many voices
as its largest `Play` `copies`. Programs read a live automation's
words (an operator's fused into its consumer's program included); it holds its
starting value until the first `Set`. A live collection is read by marks
records that name it (`AutomationMapping::LiveMarks`). The format is a numbered current version; a mismatch is rejected
(`LoadError::Version`) rather than migrated, as is input shorter than the header.

Performance design is described in [performance](performance.md).
