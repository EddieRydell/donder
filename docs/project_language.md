# Donder project language

A Donder project is a folder of documents written in one language. Data
documents describe what the editor edits: the project, controllers, input
devices, the layout, fixtures, sequences, consoles, curves and gradients. Script documents
hold effects and operators in the [effect language](effect_language.md). Both
kinds share one lexer and one set of literal rules. Project IO loads the
documents into the typed `DonderProject`, which is authoritative from then on.

## Goals

1. **Exact correspondence with the editor.** A valid data document is exactly
   one editor state, and every editor state is exactly one data document. Every
   field the text holds, including names and descriptions, can be shown and
   edited in the GUI, and the GUI stores nothing the text omits.
2. **Canonical tokens.** A state has exactly one canonical sequence of tokens,
   which saving prints. Whitespace, line breaks, number spellings and explicitly
   written default fields or expanded forms are normalized on save: `1` in a
   float field saves as `1.0`, `0.60` as `0.6`, `1.50s` as `1.5s`, default
   fields (`description: none`, `space: LinearRgb`, all-zero `tensions`, default
   `layer`/`scope`/parameters, empty `params`/`played`/`bindings`) are omitted,
   and linear-RGB gradients, straight-segment curves and unlabeled instant marks
   save in their compact forms (`#rrggbb`, `Gradient[...]`, `Curve[...]`, `4s`).
   Saving never changes anything else you wrote: not the order of fields, not a
   non-default value.
3. **One schema.** The Rust document types in
   `crates/donder-project-io/src/document/types.rs` are the schema. Their
   `#[derive(Data)]` (`crates/donder-data-derive`) generates decoding, encoding
   and a shape description from the same field lists.

## Documents

| Kind | File | Contains | Comments |
| --- | --- | --- | --- |
| Data | `*.data.donder` | Data declarations; the root is `project.data.donder` | No |
| Script | `*.donder` | Effects and operators, with document-local functions | `--` line comments |

A data document may mix declaration types, for example a sequence with the
curves it uses. A script may declare effects, operators or both.

Data documents have no comments, because comments have no place in the editor
state and the GUI could not keep them. Objects that deserve prose have a
`description` field instead, which the GUI shows and edits. Scripts keep
comments: the GUI never rewrites code, so their source text is kept exactly.

## Lexical structure

Shared by both kinds unless noted.

- **Whitespace** separates tokens and is otherwise insignificant.
- **Comments** (scripts only): `--` to the end of the line. In a data document
  `--` is an error.
- **Identifiers**: `[A-Za-z_][A-Za-z0-9_]*`. Names of objects, fields and
  parameters are `snake_case`; types, variants and enum options are
  `PascalCase`. The casing is a rule, not a convention: the wrong case is an
  error, so `whole_target` and `WholeTarget` cannot both appear.
- **Keywords** in data documents: `import`, `from`, `true`, `false` and `none`.
  `import` and `from` are field names where a field name is expected, as in an
  edge's `from:`. Scripts reserve their declaration and statement words
  (`effect`, `operator`, `fn`, `let`, `guard`, `if`, `else`, `for`, `in`, `match`) and
  their member words where a member starts (`param`, `input`, `sample`).
- **Numbers** are decimal: `0`, `42`, `-7`, `1.0`, `0.35`, `-2.5`. A fraction
  has digits on both sides of the `.`. There is no `+`, no separator, no
  exponent, NaN or infinity. Data converts between integers and floats: a float
  field takes `1` as `1.0`, and an integer field takes `3.0` as `3` but rejects
  `2.5` (expected a whole number). Parameter values in sequences and consoles
  follow the same rules. Any spelling is accepted (`0.60`, `012`), and a data
  float is the nearest 32-bit float. Saving prints integers without leading
  zeros and floats as the shortest spelling that reads back as the same float,
  always with a `.`: `0.6`, `1.0`.
- **Durations** (data): a non-negative decimal number of seconds followed by
  `s`: `1s`, `0.25s`, `249.753832s`. Exact to the nanosecond, so at most nine
  significant decimals. Saving drops trailing zeros: `1.50s` saves as `1.5s`,
  `1.0s` as `1s`.
- **Distances** (data): meters followed by `m`, exact to the micrometer, so at
  most six significant decimals: `0m`, `0.35m`, `-1.2m`. Saving drops trailing
  zeros.
- **Colors**: `#` and six hexadecimal digits. Data colors are lowercase:
  `#38bdf8`, and `#38BDF8` is an error with a fix.
- **Strings**: double-quoted UTF-8 with escapes `\"`, `\\`, `\n` and `\t`;
  nothing else needs escaping. No multi-line literal; use `\n`.
- **Paths** (data): `<` relative path `>` in imports and asset fields:
  `<effects/standard.donder>`. Paths are relative to the project root, use `/`,
  and may contain any character except `>`, `<` and line breaks.

## Data grammar

```text
document     = import* declaration*
import       = "import" name "from" path ("," path)* ";"
declaration  = TypeName name record_body
record_body  = "{" (field ("," field)* ","?)? "}"
field        = name ":" value
value        = literal | reference | list | typed_list | tuple | record | named | map
record       = TypeName record_body?        -- a fieldless variant is its bare name
named        = TypeName name record_body    -- a named clip inside a sequence or console
typed_list   = TypeName list                -- e.g. Gradient[...], Curve[...]
list         = "[" (value ("," value)* ","?)? "]"
tuple        = "(" value "," value ("," value)* ")"
map          = "{" (name ":" value ("," name ":" value)* ","?)? "}"
reference    = name ("." name)*
literal      = integer | float | duration | distance | color | string | path
             | "true" | "false" | "none"
```

The schema, not the grammar, decides which form each field takes. Records and
variants both start with their type name: a field of type `Port` holds
`Port { ... }`, and a field whose type has several variants holds whichever one
it is, such as `E131 { ... }` or `Donder { ... }`. A variant without fields is
its bare name, `Multicast`, never `Multicast {}`; a record always has its
braces. Clips in a sequence or console are flattened to `Effect { ... }` /
`Effect name { ... }` and `Automation { ... }` / `Automation name { ... }`.
Inline straight-segment curves and linear-RGB gradients use `typed_list`
shorthand (`Curve[(0.0, 1.0), (1.0, 0.0)]`, `Gradient[(0.0, #fff4d6), (1.0, #ff2a00)]`),
and a single-stop linear-RGB gradient at `0.0` is written as a bare color
(`#ffffff`). An effect parameter's enum option is written the same way as a
variant: `Forward`, or `FixedTime { revolution_time_ms: 250.0 }` for an option
with fields. A `map` appears only for effect and operator parameter values,
whose keys are the definition's parameter names.

**Schema order with canonical defaults.** Fields of a record are written in
schema order; writing fields out of order is an error, never a silent
reordering. Fields with a schema default (`description: none`, `audio: none`,
an effect's default layer or `scope: PerFixture`, empty `params`/`played`/`bindings`,
`space: LinearRgb`, all-zero `tensions`, and effect or operator parameters equal
to their definition's declared default) are accepted if written explicitly and
omitted on save. Lists keep their order, which is meaningful and is the GUI's
order.

A trailing comma is accepted everywhere, and the printer writes one after the
last item of every multi-line record, map or list.

The parser recovers at field, item and declaration boundaries, so one document
reports every syntax error with its range. A record cut short by a syntax error
does not also report the fields the error swallowed.

## Names and references

**Every object other objects refer to has a name**: controllers, input
devices, controls, the layout, fixtures, groups, fixture definitions, fixture
shapes, sequences, layers, console clips, named sequence clips, mark collections,
graph operator nodes, consoles, curves and gradients. The name is the object's
only identity: references use it, and the GUI shows and edits it. Sequence
clips need a name only when an automation clip binds one of their parameters
(the GUI names a clip automatically when you bind it, and allows naming or
clearing any sequence clip). Objects nothing refers to (routes, edges, console
events, unnamed sequence clips) have no name. No document contains a numeric ID;
loading assigns session identities in document order.

| Object | Unique within |
| --- | --- |
| Top-level declarations | their document |
| Fixtures and groups | their layout |
| Fixture shapes | their fixture definition |
| Ports | their controller |
| Controls | their input device |
| Layers; graph nodes and `root` together; named clips; mark collections | their sequence |
| Layers; graph nodes and `root` together; clips; live mark collections | their console |

An edge leaving a layer names it `layers.layer` and the root node is named
`root`, so a layer and a graph node may share a name. The GUI derives names from what
it creates (`pulse`, `pulse_2`, `dim`), and a name typed in the GUI is
converted to `snake_case` (`Glow Trail` becomes `glow_trail`).

**References** are dotted paths resolved from where they are written:

- a bare name resolves in the enclosing scope: a declaration of the same
  document, a layer, clip, node or mark collection of the same sequence, or a
  layer, node, clip or live mark collection of the same console;
- `layers.layer` in an edge's `from:` reaches a layer's graph node;
- `alias.name` reaches a top-level declaration of an imported document;
- a fixture or group of the project's layout is named alone, `all_outputs`,
  without an import, whatever groups list it, so changing group membership
  changes no reference;
- `device.control` reaches a button or axis of an input device.

The expected kind comes from the schema, so a reference to the wrong kind of
object is an error at the reference.

## Objects

Every object is a top-level declaration: nothing is written inside another
object. A fixture names its `definition`, a declaration of its layout's document
or of another one it imports. Parameter values, clips, layers and groups are
values of the object that holds them, and a parameter's curve or gradient is
written in the value or names a declared one. Effect and operator code is always
a named script declaration.

The GUI names every sequence, console, controller, input device and fixture
when it is added and declares it in a document of its own,
`<folder>/<name>.data.donder`, such as `sequences/opening.data.donder`; a name
whose document exists is refused. The project overview renames and deletes its
members. Renaming a member alone in its document renames the
document to match. Deleting a member removes its document, after the editor lists
what else changes; moving or deleting a document clears undo. Duplicating a
fixture copies its definition under the copy's name, declared beside the layout,
so the copy's geometry is its own; deleting the last fixture that places a
definition declared in the layout's document deletes that definition. Linked
curves and gradients follow their declaration; making one
independent keeps its current value in the parameter. Imports follow typed
references, a new document is imported from the root, and undo and redo include
document registration and imports.

## Imports

```text
import effects from <effects/standard.donder>, <effects/my-effects.donder>;
import layouts from <layouts/outputs.data.donder>;
```

- An import binds an alias to the top-level declarations of one or more
  documents, which must not repeat names. Paths are relative to the project root
  and cannot leave it.
- Aliases follow the rule for object names: `snake_case` and not a keyword. A
  document imports each target once.
- An import exposes its documents' own declarations, not what those documents
  import. Each document declares the imports it uses.
- Mutual imports are valid: the loader indexes a document's declarations before
  following its imports.
- Scripts import nothing; their functions are document-local.
- When the GUI references an object in another document, it reuses an import or
  adds one with a deterministic alias such as `scripts` or `scripts_2`.
- The project is the documents reachable by imports from `project.data.donder`
  and every object they declare, in the order the loader meets them: each
  document's declarations, then the documents it imports. A file in the folder
  is not part of it until something imports it. Each
  `*.donder` file nothing reaches gets a warning, with a fix that imports it
  from the root. The fix extends the root import named for what the document
  declares (`scripts`, `layouts`, `sequences`, `consoles`, `devices`, ...), or the first `alias_2`, `alias_3`, ... without a
  name clash. A project has exactly one layout, the one its
  root names; another `Layout` in a document it reaches is a load error.

Prepared playback never sees paths, aliases or names.

## Schema

Each record lists its fields in order. `Option<T>` is a `T` or `none`; `[T]` is
a list.

### Project

```text
import layouts from <layouts/outputs.data.donder>;
import devices from <input_devices/keyboard.data.donder>;
import controllers from <controllers/controllers.data.donder>;
import sequences from <sequences/empty.data.donder>, <sequences/layer_test.data.donder>;
import consoles from <consoles/jam.data.donder>;

Project starter {
  format: 12,
  layout: layouts.outputs_layout,
  routes: [
    Route {
      target: output_01,
      pixels: none,
      reverse: false,
      controller: controllers.output_controller,
      port: "1",
      start: Next,
      encoding: Rgb { order: (1, 0, 2) },
      gamma: 1.0,
      brightness: 1.0,
      dither: false,
    },
  ],
}
```

| Field | Type |
| --- | --- |
| `format` | integer, the current format marker |
| `description` | `Option<string>` (omitted when `none`) |
| `layout` | a `Layout` reference: the project's one layout |
| `routes` | `[Route]`, how the layout's fixtures are wired to the controllers |

The root document `project.data.donder` holds exactly one `Project`, which no
other document may declare. Its `format` marks the current
project format, `PROJECT_FORMAT_VERSION` in `donder-project-io`: any change to
any document format bumps it. The loader reads it before decoding anything else
and refuses a project in another format; there are no migrations. The root document cannot be moved, renamed or
deleted, and there is no other manifest, lockfile or asset inventory. The project's
controllers, input devices, sequences and consoles are those its documents
declare.

New projects start with `project.data.donder`, an empty layout in
`layouts/layout.data.donder`, one sequence in `sequences/sequence.data.donder`,
and no controllers, input devices, routes or consoles. The root document
imports the bundled standard effect and operator libraries, so they are part of
the project; a sequence document imports the ones it uses.

### Controllers

```text
Controller output_controller {
  protocol: E131 {
    sender_name: "Donder Thirty Output Controller",
    bind_address: "0.0.0.0",
    priority: 100,
    mode: Unicast { destination: "192.168.7.2" },
    start_universe: 1,
    universes: 30,
    channels: 339,
    fseq_channel: 1,
    ports: [Port { name: "1" }],
  },
}

Controller dig_quad {
  protocol: Donder {
    device: "b0cbd8030790",
    ports: [DonderPort { name: "port_1", output: 1, slots: 450 }],
  },
}
```

- `Controller`: optional `description`, `protocol`.
- `protocol` is one of:
  - `E131 { sender_name, bind_address, priority, mode, start_universe,
    universes, channels, fseq_channel, ports: [Port] }` with `mode` either `Multicast` or
    `Unicast { destination }`;
  - `ArtNet { bind_address, destination, mode, start_universe, universes,
    channels, fseq_channel, ports: [Port] }` with socket addresses such as
    `"0.0.0.0:6454"`, `mode` either `Unicast` or `Broadcast`, and
    `start_universe` the 15-bit port-address of the first universe;
  - `Donder { device, ports: [DonderPort] }`, `device` the controller's twelve
    lowercase hexadecimal digits.
- An E1.31 or Art-Net controller sends `universes` consecutive universes from
  `start_universe`, each of `channels` channels (at most 512; 510 carries 170
  RGB pixels). Its channels are numbered across all of them: with 510 channels
  per universe, channel 510 from 0 is the first channel of the second universe.
  A route, and one pixel, may run on from one universe into the next.
- `fseq_channel` is where FSEQ files place the controller's first channel,
  from 1, as the player's channel outputs number it: FPP sends FSEQ channel
  `n` to the universe its channel outputs start at or before `n`. Its
  channels follow on across its universes. `none` leaves the controller out
  of FSEQ files. Two controllers in one FSEQ file take no channel twice, and
  channels no controller takes are zero.
- Ports are the controller's physical outputs, in the order its channels fill
  them. A port's `name` is free text, as the controller itself names the
  output (`"7"`, `"1A"`), unique within the controller; routes name it.
  - `Port`: `name` and optional `description`.
  - `DonderPort`: `name`, optional `description`, `output` (the Donder controller's
    physical output, from 1) and `slots`. Each is its own channel stream.
- A port's pixel count is the sum of the routes on it; nothing stores it.

### Input devices

```text
InputDevice keyboard {
  description: "The computer keyboard, for playing the jam console.",
  driver: Keyboard,
  controls: [
    Button { name: kick, input: Key { code: KeyA } },
    Button { name: swell, input: Key { code: KeyS } },
    Button { name: boost, input: Key { code: KeyD } },
    Button { name: tap, description: "Tap along to the beat.", input: Key { code: Space } },
  ],
}
```

- `InputDevice`: optional `description`, `driver`, `controls`. Every input device the
  project's documents declare is one its consoles can play from.
- `driver` is `Keyboard`, the computer keyboard; `Midi { port }`, the MIDI
  input ports whose name contains `port`, ignoring case, or every port when it
  is `none`; or `Osc { port }`, OSC messages sent over UDP to `port`, from 1 to
  65535, on every network interface. No two OSC devices of a project share
  a port.
- A control is `Button { name, [description], input }`, pressed or released, or
  `Axis { name, [description], input }`, a position from 0 to 1.
- A keyboard button's `input` is `Key { code }`. `code` is a key by its browser
  `KeyboardEvent.code` name: `KeyA` to `KeyZ`, `Digit0` to `Digit9`, `F1` to
  `F12`, `Space`, `Enter`, `Tab`, `Escape`, `Backspace`, `ArrowUp`,
  `ArrowDown`, `ArrowLeft`, `ArrowRight`, `ShiftLeft`, `ShiftRight`,
  `ControlLeft`, `ControlRight`, `AltLeft`, `AltRight`, `Minus`, `Equal`,
  `BracketLeft`, `BracketRight`, `Backslash`, `Semicolon`, `Quote`, `Comma`,
  `Period`, `Slash`, `Backquote`, `Numpad0` to `Numpad9`, `NumpadAdd`,
  `NumpadSubtract`, `NumpadMultiply`, `NumpadDivide`, `NumpadDecimal`,
  `NumpadEnter`, `Insert`, `Delete`, `Home`, `End`, `PageUp`, `PageDown` and
  `CapsLock`. `donder_model::KeyCode` is the one list of key names; the schema
  reads it.
- A MIDI button's `input` is `Notes { low, high, channel }`, note numbers from
  0 to 127 with `low` at most `high`, each note its own press held from note on
  to note off (one note when `low` is `high`), or
  `ControlChange { number, channel }`, from 0 to 119, held at 64 and above. A
  MIDI axis's `input` is `ControlChange { number, channel }` or
  `PitchBend { channel }`. `channel` is the MIDI channel the input reads, from
  1 to 16, or `none` for every channel.
- An OSC button's `input` is `Address { path, argument }`, pressed by its
  message's argument `argument`, numbered from 0 to 255, above 0, which is the
  press's velocity up to 1, released by 0, and pressed at velocity 1 and
  released at once by a message without a number there. An OSC axis's `input`
  is `Address { path, argument, low, high }`, that argument running from
  `low` to `high`, two finite floats with `low < high`. Arguments that are
  not numbers or booleans are skipped. `path` is a `/` and then printable
  characters other than spaces and `*?[]{}#,`, matched exactly. Controls of a
  device may share a `path` and read different arguments.
- Control names are unique within their device, and no two controls read the
  same input; every note of a button's range is an input it reads. Two MIDI
  inputs of the same kind conflict when they share a note or number and a
  channel: when either reads every channel, or both read the same one.

In the GUI, the project overview adds and attaches input devices, and an input device
opens in its own editor.

### Layouts and fixtures

```text
Layout outputs_layout {
  root: [all_outputs],
  items: [
    Group { name: all_outputs, members: [output_01] },
    Fixture {
      name: output_01,
      definition: fixtures.vertical_113,
      transform: Transform {
        position: (0m, 0m, 0m),
        rotation: (0.0, 0.0, 0.0),
        scale: (1.0, 1.0, 1.0),
      },
    },
  ],
}

FixtureDefinition vertical_113 {
  shapes: [
    Shape {
      name: vertical_strip,
      diameter: 0.05m,
      reverse: false,
      transform: Transform {
        position: (0m, 0m, 0m),
        rotation: (0.0, 0.0, 90.0),
        scale: (1.0, 1.0, 1.0),
      },
      geometry: Line { length: 11.2, count: 113 },
    },
  ],
}
```

- `Layout`: `description`, `root`, `items`. `items` lists every fixture and
  group once, each `Group { name, description, members }` or
  `Fixture { name, description, definition, transform }`, where `definition` is
  a `FixtureDefinition` reference. Fixture order in `items` is placement order.
- `root` and a group's `members` name items of the layout in display order. An
  item may be a member of several groups, and of the root as well. Each list
  names an item once, a group cannot contain itself through its members, and
  every item is in `root` or some group, whole or by a slice.
- A group member may also be a slice, `Slice { fixture, start, count }`: the
  `count` pixels of a placed fixture from its pixel `start` (from 0), in the
  fixture's pixel order, such as one strand of a folded megatree string:
  `members: [mega_tree_left, Slice { fixture: mega_tree_string_1, start: 0, count: 50 }]`.
  A slice names a fixture, not a group, selects at least one pixel and no
  pixel past the fixture's last. Clips and routes still target whole fixtures
  and groups; only groups list slices.
- A group targets its fixtures and slices depth-first in member order; a
  pixel reached more than once keeps its first position.
- `Transform`: `position`, an `(x, y, z)` tuple of distances from -2,147m to
  2,147m; `rotation` in degrees and `scale`, each a tuple of floats.
- `FixtureDefinition`: `description`, `shapes: [Shape]`.
- `Shape`: `name`, `diameter` (a distance from 1µm to 100m), `reverse`,
  `transform`, `geometry`, which is one of:
  - `Pixel`
  - `Line { length, count }`
  - `Polyline { points: [(x, y, z) distances], count }`
  - `Arc { radius, start_degrees, sweep_degrees, count, closed }`
  - `Grid { columns, rows, width, height, axis, corner, serpentine }` with
    `axis` either `Rows` or `Columns` and `corner` one of `BottomLeft`,
    `BottomRight`, `TopLeft` or `TopRight`

Lengths inside geometry (`length`, `radius`, `width`, `height`) are floats in
meters. Fixture rules are in [fixture authoring](fixture_authoring.md).

Each shape is a strand, which effects read as `pixel.strand` and
`pixel.along`; a grid's rows (or columns, along its `axis`) are a strand each,
in wiring order.

### Routes

The project's `routes` wire its layout's fixtures to its controllers' ports;
the project example above has one. In the GUI, Outputs on the project overview
edits them.

- `Route`: `target` (a fixture; groups are not routed), `pixels`, `reverse`,
  `controller`, `port`, `start`, `encoding`, `gamma`, `brightness`, `dither`.
- `port` names one of the controller's ports.
- `start` is `Next` or `Channel { channel }`:
  - `Next` begins right after the route before it on its port, in route order.
    The first route on an E1.31 or Art-Net port begins right after the last
    route on the controller's previous port, or at channel 0 on its first
    port. The first route on a Donder port begins at the port's channel 0.
  - `Channel { channel }`, from 0, counts across all of an E1.31 or Art-Net
    controller's universes, or in the Donder port. It places routes that
    leave gaps or follow a controller's own per-output addresses; a route
    after it with `Next` follows on from it.
- `dither: true` varies each byte over an eight-frame cycle so it averages to
  the exact level, keeping dim colors' hue. It suits outputs that receive every
  frame at a high rate; at a long FSEQ step the cycle shows as flicker.
- `pixels` is `PixelSpan { start, count }`, or `none` to route the whole target,
  including later pixel-count edits.
- `reverse: true` sends the route's pixels last first, for wiring that runs
  against the fixture's pixel order, such as the half of a strand that folds
  back. Effects count a fixture's pixels in its own order, so the wiring never
  changes which end a chase starts from.
- `encoding` is `Rgb { order: (a, b, c) }` or `Rgbw { order: (a, b, c, d) }`:
  the color each of a pixel's channels carries, in channel order, with 0 red,
  1 green, 2 blue and 3 white. `(1, 0, 2)` is GRB, the order of WS2811 and
  WS2812 pixels. `Channels { colors: [#ffffff] }` gives each pixel one
  channel per color, 1 to 4 colors and none black, for lights that show one
  color each: a gray channel is a dimmer lit at the pixel's brightness (the
  most of its red, green and blue) scaled by the gray, and a colored channel,
  such as one of a set of red and green strings (`[#ff0000, #00ff00]`), lights
  at as much of its color as the pixel holds.

### Sequences

```text
Sequence layer_test {
  duration: 249.753832s,
  frame_rate: 144,
  marks: [
    MarkCollection {
      name: wipe_marks,
      color: #45b7ff,
      times: [4s, 5s, 6s, 7s],
    },
  ],
  layers: [
    Layer { name: default, color: #38bdf8, enabled: true },
    Layer { name: glow, color: #e0414f, enabled: true },
  ],
  clips: [
    Effect {
      target: all_outputs,
      start: 58.971401s,
      duration: 1s,
      scope: WholeTarget,
      effect: effects.Pulse,
      params: {
        gradient: gradients.ember_core_gradient,
        pulse_shape: Curve[(0.0, 1.0), (1.0, 0.0)],
      },
    },
    Automation {
      target: all_outputs,
      start: 0s,
      duration: 249.753832s,
      curve: Curve[(0.0, 0.505), (0.103248, 0.787)],
      bindings: [
        Bound { binding: NodeParam { node: dim, param: amount }, window: (0.0, 1.0) },
      ],
    },
  ],
  graph: Graph {
    nodes: [
      LayerNode { layer: default, position: (566.45416, -474.141) },
      RootNode { position: (1393.0885, -375.6623) },
      LayerNode { layer: glow, position: (444.03857, -40.094635) },
      OperatorNode {
        name: dim,
        operator: operators.Dim,
        position: (815.0807, -62.519207),
      },
    ],
    edges: [
      Edge { from: layers.default, to: root },
      Edge { from: layers.glow, to: dim.input },
      Edge { from: dim, to: root },
    ],
  },
}
```

- `Sequence`: optional `description`, `duration`, `frame_rate`, optional `audio`
  (a path or omitted when `none`), `marks`, `layers`, `clips`, `graph`.
- `MarkCollection`: `name`, optional `description`, `color`, `times`, in time order.
  An unlabeled instant mark is written as a bare duration, `4s` (reading `(4s, 0s)`
  too); a lasting mark is `(4s, 2.5s)`, and a labeled mark is `(4s, 2.5s, "chorus")`,
  for lyric words, singers or section names. A beat lasts zero; a mark must end by
  the sequence's end. The timeline draws a lasting mark's span, and the marks
  inspector edits each mark's time, duration and label.
- `Layer`: `name`, optional `description`, `color`, `enabled`. The first layer is the
  default layer, which new clips use and which cannot be deleted. Deleting
  another layer deletes its clips.
- `clips` holds flattened `Effect` and `Automation` entries, optionally named as
  `Effect my_clip { ... }` or `Automation my_auto { ... }`. Sequence clips only
  require a name when bound by an automation `ClipParam`; console clips always
  require a name.
  - Timed effect: `Effect [name] { target, start, duration, [layer], [scope], effect, [params] }`.
    `layer` defaults to the first (default) layer, `scope` defaults to `PerFixture`
    (or `WholeTarget`), and `params` defaults to `{}`.
  - Played effect (console only): `Effect name { target, [played], [layer], [scope], effect, [params] }`,
    where `played` defaults to `[]`.
  - Automation: `Automation [name] { target, start, duration, curve, [bindings] }`,
    where `bindings` defaults to `[]`. A binding is `Bound { binding, window }`,
    and its target is `ClipParam { clip, param }`, a parameter of a named timed
    effect clip, or `NodeParam { node, param }`.
  - The target is one fixture or group. An effect plays over that target; an
    automation uses it for its timeline row and can bind several parameters.
- **Parameters are overrides.** A parameter absent from `params` follows the
  definition's declared default, including when that default changes later;
  writing a parameter equal to its declared default is accepted on load and
  omitted on save. Values are typed by the definition and written in its
  parameter order: ints, floats, bools, colors, enum options (`Forward`, or with
  every one of its fields in order, `FixedTime { revolution_time_ms: 250.0 }`),
  mark collections by name, curves and gradients by reference or as literals,
  and arrays as lists. Inline literals use compact canonical forms:
  - Straight-segment curves: `Curve[(position, value), ...]`; curves with any
    non-zero segment tension: `Curve { points: [(position, value), ...], tensions: [...] }`
    (values in 0..1, mapped onto the parameter's declared range; one tension in
    -1..1 per segment between points).
  - Solid linear-RGB gradients at `0.0`: bare `#rrggbb`; multi-stop linear-RGB
    gradients: `Gradient[(position, #color), ...]`; non-linear-RGB gradients:
    `Gradient { space: Oklab, stops: [(position, #color), ...] }`.
  - A marks value may be `none`: no collection, so the effect sees no marks. New
    effects and operators start with `none`, and deleting a collection sets the
    values that named it to `none`. A text is a string of at most 64 characters,
    `"Merry Christmas"`. A font is `Font { file: <fonts/sans.ttf>, height: 8 }`,
    a TrueType or OpenType file and a line height of 1 to 256 pixels, or `none`,
    which draws nothing. An image is `Image { file: <images/tree.png>, size: 32 }`,
    an image file and the longest side, 1 to 256 pixels, it is scaled down to, or
    `none`, which is black.
- `Graph`: `nodes` and `edges`. A node is one of:
  - `LayerNode { layer, position }`, named by its layer, which appears in at
    most one node;
  - `OperatorNode { name, operator, [params], position }` (`params` omitted when empty);
  - `RootNode { position }`, named `root`, exactly one.

  Every node has one output, so an edge names only the input it reaches:
  `to: dim.input` names an operator input and `to: root` the root
  node. `position` is the node's place on the graph canvas.

Every place a `0..1` value reaches a parameter (an automation clip's binding, a
console's `Set` and a console's `PlayedValue`) has a `window: (low, high)`, the
part of `0..1` the binding uses: the value `v` becomes `low + (high - low) * v`
before it maps onto the parameter's range. `(0.0, 1.0)` is the whole range,
`(0.0, 0.7)` stops at 70% of it and `(1.0, 0.0)` inverts it. Both ends lie in
`0..1`. The window belongs to the binding, so one automation clip bound to two
parameters has a window for each.

Layers produce signals, operators combine and transform them, and the single
root node is what plays. Nodes not connected to the root are kept but not
prepared. An input with no edge, the root's included, is black. Any input may
have several edges: they combine by their channel-wise maximum, as the clips
of a layer do.

Every fixture or group has one row of effect clips and one row of automation clips. A
member of several groups shows its rows under each, and every copy holds the
same clips. An automation clip's row is only placement: moving it between rows does
not change its bindings. One automation clip can bind several parameters. The curve's
`0..1` value, through the binding's window, maps onto each parameter's declared
range (a curve parameter's point values), an enum's options in order, or a bool
(on at 0.5). Several automation clips may bind the same parameter if they do not
overlap in time; preparation merges them into one curve. Before the first the
parameter holds that automation clip's first value, and in a gap it holds the value
the previous one ended on, so splitting an automation clip leaves playback unchanged.
Deleting a bound clip or operator forgets its bindings; an edit that leaves a
binding's parameter missing or unable to follow an automation clip removes the
binding, after asking.

A parameter an automation clip can drive may instead follow a curve of its
own: its value is a curve literal or reference,
`speed: Curve[(0.0, 0.2), (1.0, 0.8)]`, in place of one number,
bool or option. The curve runs over the clip's own time (an operator node's
over its sequence or console session) and maps onto the parameter as an
automation clip's does. A parameter that follows its own curve takes no
automation clip binding, `Set` or played value. Resizing a clip stretches its
curves; splitting it cuts them, so the halves play as the whole did. An
automation clip is for a curve that drives several parameters or clips.

In the editor:

- A fixture or group listed in several places shows the same clips in every
  occurrence. To play the same effect on separate targets, create one clip per
  target. Select those clips together to edit or copy them as a set.
- Copy and cut put the selection on the system clipboard as a data document:
  one `Sequence clipboard`, the copied sequence with only the selected clips
  or marks, and the imports its references need. Paste reads
  that document against the open project, so any text in this format pastes,
  and other text is refused.
- Copy and paste of effect clips and automation clips together keeps relative timing and
  target offsets, names pasted clips afresh, places each clip on the layer of
  its layer's name, and remaps bindings to the copies. Bindings to clips outside
  the copied selection are dropped, and a binding to an operator node is kept
  when the sequence pasted into has the node and no overlapping automation clip binds
  it; a lone automation clip pastes without clip bindings. Marks paste
  into the collections of their names.
- A paste that does not fit is rejected as a whole. Moving, resizing, cutting or
  pasting a selection is one history entry.
- Resizing an automation clip crops it: the edge moves over fixed content,
  points outside the new window are dropped, and a cut edge gains a point at the
  value it cut through. Holding Ctrl while resizing stretches the curve instead.
  Splitting crops it into two automation clips with the same bindings.
- The slice tool (C, or the scissors button) cuts clips: clicking cuts the
  clip under the line, and dragging vertically cuts every clip the line
  crosses, in one history entry. The right half of an effect clip is a fresh
  clip whose `time` and `progress` start again at zero; the automation clips that drive
  the left half drive it too, so they continue across the cut. Alt snaps the line to
  marks, and Escape returns to selecting.
- Automation clip points keep their authored order and edit as in FL Studio's
  automation clips, with per-segment tension. Clicking anywhere in a clip below
  its header adds a point there (preserving split tensions on the segment it
  cuts) and drags it; the header moves the clip. Dragging a segment's midpoint
  handle bends that segment (Shift snaps to 0.25 detents, including 0 for
  straight and ±1 for a stair step); double-clicking or
  right-clicking a midpoint handle resets it to straight. A point
  wins over the clip edge it sits on. Right-clicking a point removes it, and a
  right-drag removes every point it sweeps over (a curve keeps one). A dragged
  point stays between its neighbors, so a step (two points at one time) never reorders. Shift aligns
  the dragged point's time or value with a neighbor; Alt snaps clip edges and
  point times to visible marks. Committing a curve drops points that cannot
  affect sampling.
- In the graph, operator names, parameters and automation controls live inside
  each node, and layer controls inside layer nodes. Right-click to add or delete;
  deleting a layer asks where its clips should move. The default layer and the
  output cannot be deleted.
- Row heights, node sizes, graph pan and zoom and guides are workspace
  preferences, not project data, and are outside undo history.

### Consoles

A console is played live from input devices instead of on the timeline; it
never plays on top of a sequence. Each action edits it at the time of the event
that runs it: `Play` and `Start`..`Stop` place clips, `Mark` adds a mark and
`Set` writes a parameter's value. See [Live input](live_input.md) for how a
console plays.

```text
Console jam {
  description: "Play the outputs live from the keyboard.",
  frame_rate: 100,
  marks: [MarkCollection { name: beat, color: #22c55e, times: [] }],
  layers: [Layer { name: default, color: #38bdf8, enabled: true }],
  clips: [
    Effect background {
      target: all_outputs,
      scope: WholeTarget,
      effect: effects.MarkPulse,
      params: {
        beats: beat,
        accent: gradients.cool_gradient,
        pulse_shape: curves.ease_down,
        decay_seconds: 0.01,
      },
    },
    Effect flash {
      target: all_outputs,
      scope: WholeTarget,
      effect: effects.Pulse,
      params: { gradient: gradients.white_strobe_gradient, pulse_shape: curves.ease_down },
    },
    Effect wash {
      target: all_outputs,
      scope: WholeTarget,
      effect: effects.Pulse,
      params: { gradient: gradients.aurora_gradient, pulse_shape: curves.center_peak },
    },
  ],
  always: [Always { clip: background, length: 4s }],
  events: [
    On {
      happening: Press, control: devices.keyboard.kick,
      actions: [Play { clip: flash, copies: 4, length: Fixed { duration: 0.4s } }],
    },
    On {
      happening: Press, control: devices.keyboard.swell,
      actions: [Start { clip: wash, length: 4s }],
    },
    On { happening: Release, control: devices.keyboard.swell, actions: [Stop { clip: wash }] },
    On { happening: Press, control: devices.keyboard.tap, actions: [Mark { into: beat }] },
    On {
      happening: Press, control: devices.keyboard.boost,
      actions: [
        Set { param: ClipParam { clip: background, param: decay_seconds }, window: (0.0, 1.0) },
      ],
    },
    On {
      happening: Release, control: devices.keyboard.boost,
      actions: [
        Set { param: ClipParam { clip: background, param: decay_seconds }, window: (0.0, 1.0) },
      ],
    },
  ],
  graph: Graph {
    nodes: [
      LayerNode { layer: default, position: (80.0, 120.0) },
      RootNode { position: (420.0, 120.0) },
    ],
    edges: [Edge { from: layers.default, to: root }],
  },
}
```

- `Console`: optional `description`, `frame_rate`, `marks`, `layers`, `clips`,
  `always`, `events`, `graph`.
- `marks` are a sequence's `MarkCollection`s with `times: []`: a console's
  collection starts empty each session and gains a mark each time a `Mark`
  action runs.
- `layers` and `graph` are exactly a sequence's `Layer` and `Graph`, with the
  same rules: the first layer is the default, a layer is in at most one layer
  node, there is one output node, and operator inputs on the output path are
  connected.
- `clips` are named `Effect` and `Automation` entries (`Effect flash { ... }`).
  An `Effect` with `start` and `duration` (or an `Automation`) plays on the
  session clock from the session's start; an `Effect` without `start`/`duration`
  is a played clip (carrying optional `played: [PlayedValue { param, from, window }]`,
  omitted when empty), and actions, `always` and `Set`s name only played clips.
  Marks values name the console's mark collections. Each `PlayedValue` takes
  that parameter from the press that started it, `from` `Velocity` or
  `PitchClass`, through `window`, mapped onto the parameter's range as
  automation is.
- `always` are `Always { clip, length }`: clips that play from the session's
  start, each starting again from its beginning every `length`.
- `On`: `happening`, `control`, `actions`. `happening` is `Press` or `Release`
  of a button, or `Move` of an axis, and `control` is that `device.control`. `actions` run in order, and are each one of:
  - `Play { clip, copies, length }` plays a copy of `clip` on top of
    those playing, up to `copies` (1 to 16) at once, reusing the oldest.
    `length` is `Fixed { duration }` or `Scaled { by, shortest, longest }`,
    `by` being `Velocity` or `Axis { control }` (a `device.control` axis; one
    not yet moved reads 0), a value from 0 to 1 read when the copy starts and
    mapped from `shortest` to `longest`.
  - `Start { clip, length }` plays one copy until stopped, starting it again
    from its beginning every `length`; it does nothing while the clip plays.
  - `Stop { clip }` stops every copy of the clip.
  - `Toggle { clip, length }` is `Start` while no copy plays, else `Stop`.

  A copy's effect sees its length as its `duration`; a held copy's `time`
  and `progress` start again at zero with each pass.
  - `Mark { into }` adds a mark to that live mark collection.
  - `Set { param, window }` writes the event's value into a parameter: an axis's
    position, a press's velocity, or 0 for a release. `param` is
    `ClipParam { clip, param }`, an automatable parameter of a console clip, set
    on every copy of the clip, or `NodeParam { node, param }`, an automatable
    parameter of an operator node of the console's graph. The value, through
    `window`, maps onto the parameter exactly as an automation curve does, and
    the parameter rests
    at the window's low end until the first `Set`. One control sets a parameter, by any
    of its events. Deleting a clip or node removes the `Set`s of its
    parameters.

In the GUI, the project lists its consoles with a Perform button each, the project
lists its input devices, and each input device and console has its own editor;
a console's layers and graph use the sequence graph editor.

### Audio-following curves

Use an inline `AudioCurve` wherever a sequence accepts an inline curve,
including an automation clip, an array item, a curve parameter or a parameter
that follows its own curve. Each use owns its settings. A shared library
declaration and the response editor hold ordinary points. Consoles have no song.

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
  response: Curve[(0.0, 0.0), (1.0, 1.0)],
}
```

The band increases from `low` to `high` within 0 to 24000 Hz. Attack and
release smooth rising and falling mono RMS levels across the recording.
A positive `offset` delays the lights by that many seconds. The result spans
the clip, or the sequence for an operator. `Song` divides by the song peak,
`Clip` by the peak of this window and `None` keeps the raw amplitude. Silence
has zero level. Subtract `floor` (0 inclusive to 1 exclusive), rescale the
remaining range to 0..1, multiply by nonnegative `gain`, clamp, sample
`response` and optionally invert. The receiving parameter maps this result
onto its range as usual.

Moving, pasting, resizing (even with Ctrl) or splitting follows the new
part of the recording. Split halves normalized with `Clip` each get their
own peak. Choose `Song` to keep levels comparable across cuts.

Select Audio in the curve picker or use Follow audio beside a value or on
an automation clip. Choosing Audio replaces a library link locally. Scrubbing
previews the graph, release commits one edit and Escape cancels. Advanced
contains the response, gain, floor, timing and inversion. Bake to Custom
or choosing Custom replaces the source with editable points, retaining
the current shape independently of later timing and song changes. Undo
restores the audio settings. Baking requires a successful analysis.

### Curves and gradients

A curve's points are positions and values from 0 to 1, paired with `tensions`:
one bend factor in -1 to 1 for each segment between adjacent points
(`points.len().saturating_sub(1)`). Zero is a straight line, positive bows
upward toward higher values, negative bows downward, and exact ±1.0 is a true
stair step (holding one endpoint's value across the segment and jumping
vertically at the other). `tensions` is omitted when every segment is straight
(`0.0`), and inline straight-segment curves use `Curve[(x, y), ...]`. A curve
parameter declares its range (`curve in 0.0..100.0`) and maps a curve's values
onto it when the curve is bound, so any curve fits any curve parameter.

```text
Curve ease_down {
  points: [(0.0, 1.0), (1.0, 0.0)],
  tensions: [-0.275],
}

Gradient warm_gradient {
  stops: [(0.0, #fff4d6), (0.35, #ffb000), (1.0, #ff2a00)],
}
```

A gradient's `space` is how it interpolates between stops (defaulting to
`LinearRgb`, omitted on save; inline linear-RGB gradients use `Gradient[(pos, #color), ...]`
or bare `#color` for a single stop at `0.0`); the stops themselves are the same
colors in every space:

- `LinearRgb` lerps the red, green and blue channels.
- `Hsv` lerps hue, saturation and value, with hue along the shorter arc. A gray
  stop takes its hue from the nearest stop that has one, and a black stop its
  hue and saturation, so a fade to black stays one hue.
- `Oklab` lerps Oklab's lightness and opponent axes, treating the channels as
  linear light, so mixes keep an even lightness instead of dipping through
  muddy midpoints.

The preparation step stores each stop's color in the space's own coordinates
(for Oklab, cube-rooted LMS), so playback lerps and then decodes once per
sample.

### Descriptions

The project, controllers, input devices and their controls, the layout, fixtures
and groups, fixture definitions, sequences, layers, mark collections, consoles,
live mark collections, curves and gradients have an optional `description`
(omitted when `none`). The GUI edits an open object's description in the bar
above its editor, and an item's with the item: a layout item's in its name
dialog, a layer's in its graph node, and a mark collection's in the marks
inspector. Text is trimmed, and empty text is `none`.

## Scripts

Scripts are the [effect language](effect_language.md), with these rules shared
with data:

- Enum options are `PascalCase`:
  `param direction: enum { Forward, Backward } = Forward;`, compared as
  `direction == Forward`. A `snake_case` option is an error with a fix. A
  parameter's options may carry fields,
  `Speed { speed: float in 0.0..100.0 = 60.0 }`, which a `match` arm binds;
  see [options with fields](effect_language.md#options-with-fields).
- Effects, operators, parameters and functions may carry a description string
  after their name, or for a parameter after its default. The inspector shows
  effect and parameter descriptions.

  ```text
  effect Pulse "A gradient that swells and fades over the clip." {
    param colors: gradient "Colors across the target.";
    param speed: float in 0.0..4.0 = 1.0 "Pulses per second.";
    sample { colors[pixel.fraction] * sin(time * speed * TAU) }
  }

  fn glow "Brightness of a soft dot." (position: float, head: float) -> float { ... }
  ```

- Scripts accept any number spelling and widen ints to floats; the GUI never
  reprints them.

## Validity

`donder_model::validate_sequence` and `donder_model::validate_console` are the
single sequence and console validators, and they share the layer and graph rules.
Project loading and checked GUI edits run them before accepting state;
preparation does not repeat them.

- Duration is positive. Frame rate is positive, and duration × frame rate is at
  most 250,000 frames. All times fit the portable 32-bit microsecond clock, and
  positive durations cannot round to zero.
- Names are `snake_case` and unique where the table above says. Timed objects
  fit within the sequence.
- Clips reference an existing layer, a fixture or group of the layout and an
  effect (effects and operators are one kind of script definition; a clip's
  must be an effect and an operator node's an operator),
  and supply every parameter that has no default and no unknown ones, each
  within its declared range.
- The graph has one output, typed acyclic connections, and layer nodes that
  reference distinct layers. Operator definitions, parameters and port types
  are checked even on disconnected branches.
- A parameter that follows its own curve supports automation, its curve's
  values lie in 0..1, and no automation clip, `Set` or played value drives it.
- An automation clip's bindings target existing parameters of named timed effect clips or
  operator nodes that support automation. An automation clip binds a target at most
  once, and automation clips that bind the same target do not overlap. Automation clip curve
  values and every binding window's ends lie in 0..1. A console's automation clips
  are timed and play on its session's clock.
- A console's frame rate is positive and at most 1,000. Its clips are named and
  follow the clip rules without timing, and `always` names each
  clip at most once. A clip is played either by `Play` actions or by `Start`,
  `Toggle` and `always`, not both. Actions name existing clips and live mark
  collections; `Set` names an automatable parameter of a console clip or operator
  node, which one control sets and no played value also sets; `copies` is 1 to
  16; lengths, `always`'s too, are positive, fit the playback clock and have `shortest` at most
  `longest`, and a length scaled by an axis names an axis.
- Events read controls of the project's input devices: `Press` and
  `Release` a button, and `Move` an axis, which runs only `Set`. A clip's
  played values name automatable parameters of its effect, each at most once,
  that no `Set` writes; only `Press` events start the clip and it is not in
  `always`, and `PitchClass` needs every control that starts it to read
  notes.

## Saving

Saving prints every project-owned data document from typed state with the
canonical printer: two-space indent; a record, list or map stays on one line
when it fits in 100 columns and otherwise puts each item on its own line; long
lists of numbers and tuples (curves, mark times) wrap densely. Because every
state has one canonical representation, saving a loaded project rewrites no byte
of a canonical document, and normalizes whitespace, number spellings, explicit
default fields and expanded literal forms in any other valid one. Script text is
kept exactly and never regenerated. Audio, fonts and
images are project-relative paths; copying a sequence keeps the paths and does not copy
the files. A missing asset produces a warning while remaining in typed state;
playback and rendering substitute silence for audio, blank text for fonts and
black pixels for images.

Each file is written through `donder_project_io::atomic_write`, which replaces
it with a complete synced temporary file. That keeps any one file from being
truncated, but a multi-file save is not a crash-atomic transaction. Saving
refuses, before writing anything, a typed object with no source document, a
missing source object, or a cross-document reference with no import; it never
invents an alias or flattens a definition. All declarations in loaded documents
are typed, including unused ones. Unreferenced files are left alone.

`crates/donder-project-io/tests/project_io/exact_round_trip.rs`, `roundtrip.rs`
and `path_refactor.rs` cover byte-exact save after load, whitespace
normalization, typed edits with save and reload, list order, ownership, imports,
assets, retained script text, refusal of inconsistent saves, and import-path
moves. `schema_strictness.rs` and `diagnostics.rs` cover unknown and misplaced
fields, value types, references and diagnostic ranges.

## Implementation

- `donder_frontend::data` holds the syntax tree, the error-tolerant parser, the
  canonical printer and literal rules, and the schema traits (`Data`, `Record`,
  `Reference`, `Name`, `Params`, `Meters`, `Path`).
- `donder_project_io::document` declares the document types, decodes declarations
  and encodes typed state; `loader` resolves declarations into the typed project.
  Domain validation stays with the domain types, which both loading and the
  GUI's edits call, so the text and the GUI accept exactly the same states.
- `donder-language-server` provides editor features for both document kinds;
  see [Text editing](architecture.md#text-editing).
