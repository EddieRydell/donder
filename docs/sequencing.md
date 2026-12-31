# Sequencing with Donder

Use the recording, the display and the author's references to decide what to
make. You can work entirely in Donder files, edit the open sequence through
the CLI, or switch between them. The examples assume the current Donder CLI.
Run `donder --help` to see what is installed. In the Donder repository,
`cargo run --release -p donder-cli --` can stand in for `donder`. Run file
commands in the project folder, or put `--path <folder>` before the command.

## Start with a passage

1. Check the exact recording, including edits, lead-in and explicit or clean
   version. Listen through a transition and mark the pickup, impact, answer
   and release. If you cannot hear the track, say so. A waveform can help
   locate a hit. It cannot tell you which voice should carry the scene.
2. Read `project.data.donder`, the chosen layout and a reference sequence.
   Trace one fixture through its groups. A fixture shown under two groups
   still has one set of pixels. Check direction, physical spacing and sight
   lines. Look at the show from the audience's position.
3. Inspect the actual scripts imported by the sequence. Library names, input
   sockets, parameter ranges and defaults can differ across projects. Check
   the operator graph even when the timeline looks simple. In an open editor
   use `context --graph --effects` with explicit attachment as shown below.
4. Try a short phrase. For example, let one narrow warm line climb the house
   during the pickup. Pull the background down as it climbs. On the hit, open
   the line into a broad cool field, then let the outline answer in amber.
   Leave a quiet space before the next entrance. A new direction or a change
   of scale can make a repeated hook recognizable without repeating the shot.
5. Watch a short MP4 with a little music on both sides. Inspect a PNG for
   muddy overlaps, missing targets and accidental hotspots. Listen for the
   end of each gesture as well as its attack. Revisit the whole song after
   local edits. Choose changes by ear and eye.

## Choose what owns the motion

| What you want | What to author |
| --- | --- |
| One precisely timed gesture | A timed effect clip with a gradient and a local curve |
| Irregular kicks, syllables or hand-placed accents | A named mark collection and a mark-aware effect |
| Several elements breathing together | One automation clip with several bindings and individual windows |
| A texture that follows the recording | A local `AudioCurve`, optionally on a shared automation |
| A reveal, silhouette, tint, trail or ducking across clips | Layers routed through operator nodes |
| A distinctive repeated movement | A parameterized effect script, then a few clips that direct it |
| A transformation of any existing signal | An operator script with named inputs |

Use `WholeTarget` for one gesture across a group and `PerFixture` to restart
the effect on each fixture. Check whether an effect uses physical coordinates,
pixel order, strand or member order. A left-to-right wipe across windows and a
chase around their wiring give different motion. Try the same motif on two
scales. Use separate clips when individual targets need different timing.

A mark has a time and duration, with an optional label. A beat might be
`(4.25s, 0s)`, a phrase `(8s, 2.5s, "answer")`. Keep them ordered and within
the sequence. Point a marks parameter such as `MarkPulse.beats` at the
collection by name. Read what the effect actually draws. The starter's
`MarkPulse` places clusters, while `MarkChase` and `MarkWipe` move light.
Use marks to conduct accents, and shape the travel and decay between them.

## Compose the light before adding more clips

A layer's editor color labels it. The clips produce its light. Overlapping
clips on one layer combine by channel-wise maximum. Multiple wires into
one input, including `root`, also combine by maximum. Red and green can
therefore make yellow. A black clip cannot erase an existing bright clip.
Route the material to separate layers when you need explicit control.

Follow each path from a layer node to the single root. Disconnected nodes do
nothing. An empty input is black. A direct wire to root can defeat a mask or
dimmer on a parallel branch. The node position only places it on the canvas.
Look up the exact input names in `operators/standard.donder`.

| Desired combination | Operation and practical consequence |
| --- | --- |
| Share space | `Max` keeps each brighter channel. `Add` sums and can lose headroom quickly. |
| Use a moving stencil | `IntensityModulate` multiplies `source` by the brightness of `mask`. Black closes the gate. `Multiply` multiplies channels separately, so mask color matters. |
| Preserve the foreground color | `ProportionalMix` attenuates `low` as `high` brightens. `MaskFill` can replace the background wherever the foreground is lit. Check its options. |
| Cut holes | In the starter, `Mask` blacks out lit overlaps and keeps areas lit by only one input. It differs from multiplying by a grayscale stencil. |
| Recolor light | `Colorize` applies a tint to brightness. `HueShift` rotates hue. `ColorChange` uses the high color with the low intensity where high is lit. |
| Select highlights or a color | Inspect `Threshold`, `LumaKey` and `ChromaKey`. Check the key source, softness and what happens at black. |
| Add spatial detail | `Blur` smooths along a fixture. `Trail` spreads along pixel order within a frame. `Bloom` isolates bright regions and spreads them. `Grit` adds texture. |

In the starter's `Bloom`, audition `GlowOnly` to see the isolated branch.
Compare `Add`, `Screen` and `Lighten` on a bright passage. Preserve room for
the next accent. For a trail that lasts **in time**, design a fading tail in
the clip, mark envelope or automation. A spatial scan has no previous frame.

Gradient interpolation is another choice. `LinearRgb` interpolates channels,
`Hsv` travels the shorter hue arc, and `Oklab` gives more even perceived
lightness between colors. Try a saturated gradient on a moving motif and
reserve a near-white stop for a particular accent. Change the palette with
the musical section, and keep one recognizable color or direction for a
returning theme.

## A four-second example

This standalone sequence uses the starter display's `all_outputs` group.
Substitute an actual fixture or group on another display. The cool line
grows as the amber bed retreats. Both changes come from one automation.
The bed has no bypass around its dimmer. Save this as
`sequences/answer.data.donder` and include its path in the root's sequence
import. Use a unique declaration name if `answer` is taken.

```text
import effects from <effects/standard.donder>;
import operators from <operators/standard.donder>;

Sequence answer {
  description: "A cool sweep pushes back an amber wash.",
  duration: 4s,
  frame_rate: 100,
  audio: none,
  marks: [],
  layers: [
    Layer { name: bed, description: none, color: #ff8a20, enabled: true },
    Layer { name: lead, description: none, color: #00dcff, enabled: true },
  ],
  clips: [
    Clip {
      name: amber,
      description: none,
      target: all_outputs,
      placement: Timed { start: 0s, duration: 4s },
      content: Effect {
        layer: bed,
        scope: WholeTarget,
        effect: effects.SetLevel,
        params: { light_color: #ff6308 },
      },
    },
    Clip {
      name: sweep,
      description: none,
      target: all_outputs,
      placement: Timed { start: 0s, duration: 4s },
      content: Effect {
        layer: lead,
        scope: WholeTarget,
        effect: effects.Wipe,
        params: {
          gradient: Gradient { space: Oklab, stops: [(0.0, #007aff), (1.0, #afffff)] },
          wipe_position: Curve { points: [(0.0, 0.0), (0.6, 0.85), (1.0, 1.0)], tensions: [0.0, 0.0] },
          pulse_shape: Curve { points: [(0.0, 0.0), (0.3, 1.0), (1.0, 0.0)], tensions: [0.0, -0.3] },
        },
      },
    },
    Clip {
      name: open_up,
      description: none,
      target: all_outputs,
      placement: Timed { start: 0s, duration: 4s },
      content: Automation {
        curve: Curve { points: [(0.0, 0.0), (0.55, 1.0), (0.72, 1.0), (1.0, 0.0)], tensions: [0.0, 0.0, 0.0] },
        bindings: [
          Bound { binding: ClipParam { clip: sweep, param: pulse_width }, window: (0.04, 0.48) },
          Bound { binding: NodeParam { node: bed_level, param: amount }, window: (0.32, 0.02) },
        ],
      },
    },
  ],
  graph: Graph {
    nodes: [
      LayerNode { layer: bed, position: (0.0, 0.0) },
      LayerNode { layer: lead, position: (0.0, 180.0) },
      OperatorNode { name: bed_level, operator: operators.Dim, params: {}, position: (280.0, 0.0) },
      RootNode { position: (600.0, 100.0) },
    ],
    edges: [
      Edge { from: layers.bed, to: bed_level.input },
      Edge { from: bed_level, to: root },
      Edge { from: layers.lead, to: root },
    ],
  },
}
```

Try replacing the two root edges with a `ProportionalMix` node. Wire
`layers.lead` to its `high` input, `bed_level` to `low`, and the node to
`root`. Compare the edge of the sweep against amber. For a stencil experiment,
send the bed to `IntensityModulate.source`, the sweep to its `mask` and only
that operator to root. Now the sweep reveals amber instead of contributing
its own blue.

## Animate a parameter or a relationship

For one gesture, give an eligible parameter its own curve. For example, replace
a constant `intensity` on `SetLevel` with
`Curve { points: [(0.0, 0.0), (0.07, 1.0), (1.0, 0.0)], tensions: [0.0, -0.35] }`. The horizontal
axis runs over the clip, or over the sequence for a node. Resizing stretches
the motion. An inline curve on a parameter and an automation binding to the
same parameter are mutually exclusive.

For coordinated changes, use a timed `Automation` clip like `open_up`.
Its target puts it on a timeline row. Its **bindings** determine what it
controls. Each window maps the curve value `v` to
`low + (high - low) * v`, then into the receiving parameter's range.
On a 0–10 parameter, `(0.0, 0.1)` reaches 1. A reversed window makes
complementary motion. A boolean switches at 0.5. Plain enum options follow
their declaration order. Check `supportsAutomation` in the effect or operator
catalog before choosing a parameter.

Two automations driving the same parameter must not overlap. Before the first
one the parameter holds its first value, and between them it holds the
previous end value. Put an explicit return to baseline into the envelope
when you want an isolated accent. When repeating a phrase, copy the automation
and the effect clips it drives together so their bindings follow the copies.
Check global node bindings separately.

### Let the song shape a detail

For a sequence with a song, try the following in place of the `Curve` on
`open_up`. It reacts to the low end of the actual recording. Listen for
sustained bass opening the mask too long or a kick arriving behind the
visual. Keep important cues and silences under deliberate control.

```text
AudioCurve {
  low: 30.0,
  high: 120.0,
  attack: 0.01s,
  release: 0.18s,
  normalization: Song,
  gain: 1.0,
  floor: 0.0,
  invert: false,
  offset: 0.0,
  response: Curve { points: [(0.0, 0.0), (0.25, 0.06), (1.0, 1.0)], tensions: [0.0, 0.0] },
}
```

- Choose the band by listening to what you want to follow. Attack smooths
  rises and release smooths falls. A positive `offset` delays light in seconds.
- `Song` keeps the contrast between passages. `Clip` normalizes each window
  to its own peak, including each half of a split. `None` uses raw amplitude.
- `floor` removes quiet material and rescales what remains. Gain precedes
  clamping and the response curve. Inversion comes last. Use a narrow binding
  window for subtle motion. For example, keep a base glow alive while a
  quieter texture opens and closes over it.
- An audio curve follows the new recording segment after a move or resize.
  In the editor, choose **Follow audio** or **Audio** in the curve picker.
  After the analysis is ready, **Bake to Custom** makes editable points that
  stay independent of the song. Consoles have no song.
- For color travel, use the envelope to drive a hue shift, a mix or a
  parameter that selects a position within a gradient. Inspect the declared
  type before wiring it. A color socket and a normalized number are distinct.

## Write a small script when the gesture is missing

Read a similar definition and its comments first. Effects generate a signal.
Operators sample signals provided to named inputs. This operator lets the
incoming color take over smoothly, including when it is black. It is useful
when a gradual crossfade should replace the normal channel-wise maximum.

```text
operator Crossfade {
  input outgoing;
  input incoming;
  param mix_amount: float in 0..1 = 0;
  sample { outgoing * (1 - mix_amount) + incoming * mix_amount }
}
```

Put that definition in a script such as `operators/crossfade.donder`. Add
`import transitions from <operators/crossfade.donder>;` to the sequence.
Use `operator: transitions.Crossfade`, feed both inputs, and drive
`mix_amount` with a node binding. Remove bypasses for the two branches.
For new effects, expose meaningful controls such as width, phase, palette and
travel direction. Use normalized clip progress for phrase-length motion and
elapsed time for a fixed physical speed. Use a deterministic seed where
repeated playback should match. For text or images inspect the effect's font,
file and size requirements and check asset paths on the target machine.

Project data records require all fields in canonical order. Write no comments
inside data documents. Use descriptions for intent. In scripts `--` starts a
comment. Supply every parameter without a default in declaration order, then
keep explicit overrides in their declared positions. Existing explicit values
can intentionally pin a default. Preserve them when editing unrelated fields.
A definition can be used by many songs. Make a separate definition when only
one song should change.

## Choose how to edit

### Direct files for whole phrases, arrangements and scripts

Read the current files first. Keep names stable for bindings, import
dependencies in the document that uses them, and add new sequence files to
the project imports. A directory alone does not include a show. Be mindful
of unsaved buffers. If the editor has pending changes to a file, use an
attached edit or let the author resolve that file first. The editor reloads
clean external changes and flags conflicting dirty ones. Never discard a
working copy to make a command pass. File edits are independent of GUI undo.

```sh
donder check
donder preview answer --at 1.8s -o answer.png
donder preview answer --from 0.25s --to 3.75s --fps 60 -o answer.mp4
donder render answer --at 1.8s --target all_outputs
```

The PNG and MP4 show the front view at 1920×1080. Add `--yaw` and `--pitch` in
degrees to look in 3D from round to the right of and above straight on; either
alone takes the other from the usual angle (−20° and 12°), and pitch goes from
−85 to 85. Video includes the linked song when available. Omit both endpoints
for the full sequence. Times are absolute seconds, with the end excluded. Use
1–120 fps. In **File → Export** the still time starts at the playhead and the
video range starts with the playback range when set; with **Settings → 3D
preview** on, exports look in 3D from the usual angle. An attached preview
follows that setting. Disk renders and FSEQ exports load requested large
sequence bodies and prepare the assets those shows need. Finish with `donder
check` for every reachable sequence and read its warnings. An unimported file
is outside the active show.

Use `donder render` for fixture colors in wiring order when troubleshooting.
It accepts repeated `--at` times, or `--from`, `--to` and `--step` together.
For a requested FPP export on a configured project, use
`donder export-fseq answer answer.fseq --step-ms 10` for 100 fps. That
writes a local file. Playback, device output and deployment are separate
actions. Never run live test patterns just to inspect an animation.

### Attached CLI for the active working copy

`donder sessions` lists local desktop processes with their projects and active
files. Match the intended window explicitly. Replace `1234` with its PID.
Never guess between several windows. Ordinary disk commands stay independent.
The OS user running the CLI needs access to the desktop session. An attached
client can do everything the person at this editor can do, including saving,
deleting project files, changing settings, and controlling connected hardware.
Only attach clients you trust.

#### GUI bindings

Use `gui` to ask the running editor for the actual operations and their named
arguments. Inspect a command or referenced type with `--describe`. Supply JSON
as the last argument, or use `-` for stdin. Omit the argument for a command
with no inputs. For example, in PowerShell, with a disposable project open:

```powershell
donder --attach 1234 gui
donder --attach 1234 gui --describe applyGuiEdit
donder --attach 1234 gui --describe ProjectGuiEdit
$state = '{"path":"project.data.donder"}' | donder --attach 1234 gui openFile - | ConvertFrom-Json
$request = @{
  path = $state.activeFile
  objectKey = $state.activeDocumentDescriptor.guiObjects[0].key
  projectRevision = $state.projectRevision
}
@{
  request = $request
  edit = @{
    type = "project"
    edit = @{ type = "addSequence"; name = "Aurora"; initialColor = "#389bff" }
  }
} | ConvertTo-Json -Depth 8 -Compress | donder --attach 1234 gui applyGuiEdit -
```

Inspect `change.type` before continuing. If the editor returns `refused`,
read the problem. For `needsConfirmation`, review the consequences with the
user before calling `confirmGuiEdit`. Re-read the current revision after an
edit. `undoActiveEdit`, `redoActiveEdit` and `saveAll` use the same working
copy as the window. File pickers still require the person at the window.
An export progress channel is supplied by the host.

MCP clients use `describe_editor` with an optional `name` and `call_editor`
with `name` and the same JSON object in `args`. Each host lists only its
available bindings. A large response supplies a `resultId` for
`read_editor_result`. Follow `next` offsets until null before issuing another
large request. Read the result without repeating the edit.

#### Timeline shortcuts

The following commands use the active GUI sequence and include accepted
unsaved edits.

```sh
donder sessions
donder --attach 1234 context --from 58s --to 61s --graph --effects
donder --attach 1234 preview -o playhead.png
donder --attach 1234 preview --from 58s --to 61s --fps 60 -o phrase.mp4
```

Context returns JSON. Read the active file, sequence, pending saves, playhead,
playback range, visible time span, selection, focus and history. Without a
time range the clip list contains the selection. Ask for a range to include
intersecting clips and mark times. Select an effect clip and request context
again to see its current parameter values. `--effects` includes definitions.
`--graph` includes nodes, edges and the operator catalog. If the window has
no active GUI sequence, open the intended sequence before editing.

Use **the latest returned revision** on every selection or mutation. It is
an opaque token. IDs come from this session. For example, in PowerShell,
with the starter's `layer_test` open, move its spin clip slightly.

```powershell
$editor = 1234
$ctx = donder --attach $editor context --from 58s --to 61s | ConvertFrom-Json
$spin = $ctx.clips | Where-Object name -eq spin
$sel = donder --attach $editor select --revision $ctx.revision $spin.id | ConvertFrom-Json
donder --attach $editor move --revision $sel.revision 0.05
```

`select` accepts multiple clip IDs, or none to clear. `move` accepts a signed
offset in seconds. `set --revision TOKEN reverse true` changes a compatible
parameter across the current selection. Use a quoted hex color, a float,
a boolean, or a typed JSON value such as `{"type":"int","value":4}`.
A stale token, a failed save or a conflict calls for inspecting fresh context.
Do not blindly replay a change after losing the reply.

### Several coordinated changes in one undo step

Use `donder --attach 1234 edit --revision TOKEN edits.json` for a single
`GuiEdit` object or an array. Omit the filename to send JSON on standard input.
Use actual clip and node IDs from context. This example adds a shared
automation and binds an existing automation to an operator parameter.
It assumes clip 7 has an eligible `pulse_width`, clip 12 is an automation
and node 5 is a `Dim` with an available `amount`.

```json
[
  {"type":"sequence","edit":{"type":"addAutomationFor","target":{"type":"clipParam","clipId":7,"param":"pulse_width"}}},
  {"type":"sequence","edit":{"type":"bind","clip":12,"target":{"type":"compositionNodeParam","nodeId":5,"param":"amount"}}}
]
```

To add a graph operator, use its exact catalog reference. For example, with
the starter library imported, send the following object.

```json
{"type":"sequence","edit":{"type":"composition","edit":{"type":"addGraphOperatorNode","initialColor":"#ffffff","operator":{"path":"operators/standard.donder","objectKey":"Dim"},"x":360,"y":180}}}
```

Read `context --graph` again for the allocated node ID. To connect a source
to a dimmer, use a composition edit of this form with the current IDs.

```json
{"type":"sequence","edit":{"type":"composition","edit":{"type":"connectGraphNodes","connection":{"fromNode":3,"toNode":5,"input":"input"}}}}
```

A connection into the root has `"input":null`. Plan any necessary disconnections
or reconnections in the same batch. Preview the affected passage. A node with
no route to root has no visible effect. Use the GUI's Undo and Redo for accepted
batches. A refused batch leaves the sequence unchanged. Operations requiring
confirmation or file renames belong in the desktop.

In the repository the generated `apps/desktop/frontend/src/generated/bindings.ts`
lists `GuiEdit`, `SequenceGuiEdit`, `CompositionGuiEdit`, `GuiSite` and
`GuiValue`. These are also the shapes used by the inspector. Use sequence
edits, or `put` and `remove` on members. Prefer direct Donder files for a long
arrangement, a new graph with many internal references or a custom script.
A short batch is useful when the author wants to watch a change happen and
undo it together.
