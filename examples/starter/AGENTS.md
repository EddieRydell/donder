# Donder show

This folder is a lighting show made with Donder. You are helping its author
write and change the show: its sequences, effects, operators, fixtures and
layout. You edit this project's documents only; Donder itself, the app that
plays the show, is not part of this folder and is not yours to change.

## Before sequencing

Read the sequencing guide in `SEQUENCING.md` (in the Donder repository,
`../../docs/sequencing.md`). Listen to the passage when possible. Check the
actual layout, effect and operator definitions, existing mark collections and
the graph feeding `root`. Give each layer a musical role. Consider a mask or
blend, a shared automation with different binding windows, an audio curve for
texture, or a custom effect before multiplying clips. Decide by watching and
listening to short rendered passages with their transitions.

Edit project files directly for whole phrases and custom scripts. For work on
a person's current selection, use `donder sessions`, then explicitly choose
`donder --attach <PID> context --graph --effects`. Refresh context when the
sequence changes. Check pending saves before touching the same file on disk.
Use `preview` for PNGs and short videos, and finish with `donder check`.
The guide includes working examples of both workflows.

## The documents

- `project.data.donder` is the entry point. Its `Project` declaration names the
  layout, controllers, input devices and routes, the sequences that make up the
  show and the consoles played live, and its
  imports lead to every document the show uses.
- `*.data.donder` documents hold data: controllers, input devices, the
  layout, fixture definitions, sequences, consoles, curves and gradients. The Donder app edits
  these too, so keep them in the exact form described below.
- `*.donder` documents are scripts: effects and operators, such as
  `effects/standard.donder`, `effects/xlights.donder` and
  `operators/standard.donder`, the editable standard libraries, and
  `effects/space.donder` and `operators/space.donder`, the 3D ones.

Fixtures define pixel geometry, the project's one layout places fixtures and
groups, and the project's routes send pixels to controller channels. The layout lists every fixture and group once in
`items`; `root` and each group's `members` name them by display order, and a
fixture may belong to several groups (`roofs` and `left_side` can both list
`left_roof`). Every item must be in `root` or some group. The project lists its controllers and
input devices (a keyboard whose keys are buttons, or MIDI and
OSC devices with buttons and axes). A sequence places clips of effects on
layers over time, automates their parameters, and combines layers through
operators into its root node. A console is played live instead: its layers and
graph are a sequence's, and its events turn button presses and axis moves into
actions: playing, starting and stopping its clips, adding live marks and
setting clip and operator node parameters (`ClipParam { clip, param }`,
`NodeParam { node, param }`) from an axis's position or a press's velocity. Its
`always` clips play for the whole session.
Directories are only organization: any declaration may live in any data
document, or be written in place inside the object that owns it.

## Writing data documents

Data documents are strict so that the app and the text always agree:

- Write fields in the order the existing documents use. Fields with a schema
  default (`description: none`, `audio: none`, an effect's default layer or
  `scope: PerFixture`, empty `params`/`played`/`bindings`, `space: LinearRgb`,
  all-zero `tensions`, and parameters equal to their effect's declared default)
  may be omitted and are omitted on save.
- No comments. Put prose in an object's `description` field:
  `description: "Warm wash for the chorus."`.
- Names are `snake_case` and unique where they are declared (fixtures and groups
  within their layout; layers, named clips and mark collections within their
  sequence; controls within their input device; layers and graph nodes, clips,
  live mark collections within their console). Types and variants are `PascalCase`: `Effect { ... }`, `WholeTarget`.
- Numbers are decimal, and `1` and `1.0` are interchangeable: a float field
  takes `1`, an integer field takes `3.0` but not `2.5`. Saving prints each
  number in one spelling. Durations end in `s` (`2.5s`), distances in `m`
  (`0.35m`), colors are lowercase (`#ff8800`).
- References are dotted names: `effects.Pulse` (an imported declaration),
  and a fixture or group of the layout is named alone: `target: output_01`. A
  document may only refer to declarations it imports itself:
  `import effects from <effects/standard.donder>;`.

Each clip targets one fixture or group. For independent effects on several
rows, write a separate clip for each target. Sequence clips are unnamed unless
an automation binds them (`Effect chorus_pulse { ... }`); `layer` defaults to
the sequence's first layer and `scope` defaults to `PerFixture`:

```text
Effect {
  target: all_outputs,
  start: 58.97s,
  duration: 1s,
  scope: WholeTarget,
  effect: effects.Pulse,
  params: {
    gradient: Gradient { space: Oklab, stops: [(0.0, #fffaff), (1.0, #ff3355)] },
    pulse_shape: Curve { points: [(0.0, 1.0), (1.0, 0.0)], tensions: [-0.4] },
  },
}
```

An automation clip is drawn in its target's automation clip row, and its curve
drives the parameters it binds while it plays:
`Automation { target: all_outputs, start: 0s, duration: 4s, curve: Curve[(0.0, 0.0), (1.0, 1.0)], bindings: [Bound { binding: NodeParam { node: dim, param: amount }, window: (0.0, 1.0) }] }`, where `dim` is an operator node of the graph.

A number, bool or plain option parameter that an automation clip could drive
can follow a curve of its own instead, over its clip's time:
`speed: Curve[(0.0, 0.2), (1.0, 0.8)]` (values 0..1 of its range).
Use that for a value that changes over one clip; use an automation clip for a
curve that drives several clips or an operator.

`params` lists all required parameters and any non-default overrides, in
the order the effect declares them. Enum values are the option names
(`direction: Inward`), curves and gradients are references or compact literals
(`Curve[(0.0, 1.0), (1.0, 0.0)]` for straight segments or `Curve { points: ..., tensions: [-0.4] }` when bent;
`#ffffff` for a solid linear-RGB gradient, `Gradient[(0.0, #ffffff), (1.0, #ff2a00)]` for linear RGB,
or `Gradient { space: Oklab, stops: [...] }` for `Hsv`/`Oklab`), and mark
parameters name one of the sequence's mark collections. Instant unlabeled marks
are bare durations (`4s`); lasting or labeled marks are `(4s, 2s)` or `(4s, 2s, "chorus")`.

A console's effect clip is named (`Effect flash { target: all_outputs, effect: effects.Pulse, ... }`),
with optional `played: [PlayedValue { ... }]` instead of `start`/`duration` (or
with `start`/`duration` to play on the session clock from its start; an
automation clip is always timed), and its marks parameters name the console's
live mark collections. Each clip is played
either by `Play` actions (stacking up to `copies` at once) or by `Start`,
`Toggle` and `always` (one copy until stopped), not both; `Stop` stops either.
A `Move` of an axis only runs `Set`, and played `values` belong on `Press`
events. A parameter a `Set` writes holds its own value until the first `Set`, one
control sets it, and a clip parameter a `Set` writes is not also played.
`consoles/jam.data.donder` is a working console to start from.

## Writing effects and operators

Scripts use Donder's effect language. Effects declare typed parameters and
produce each pixel's color in a `sample` block of immutable `let` bindings,
guards and reductions. Operators declare `input` signals and sample them to
transform or combine layers. `--` starts a comment. Effects, operators and enum
options are `PascalCase`; parameters, inputs, functions and `let` names are
`snake_case`: `param direction: enum { Outward, Inward } = Outward;`. A
declaration or parameter may carry a description, which the app shows:

```text
effect Glow "A soft pulse from the center." {
  param speed: float in 0..4 = 1 "Pulses per second.";
  sample { rgb(1, 0.6, 0.2) * (0.5 + 0.5 * sin(time * speed * TAU)) }
}
```

Ints and floats convert on their own, so whole numbers need no `.0`: an int
widens where a float is taken and a present float rounds down where an int is. Tuples
carry points and pairs, and math on them works item by item:
`let (x, y) = rotate((pixel.x, pixel.y) * 2 - 1, radians(angle));`. An enum
several parameters share is declared once, `enum Direction { Outward, Inward }`,
and named as their type. `min`, `max`, `concat` and `rand` take any number
of arguments; `rand(seed, pixel.index, floor(time * 8))` hashes them together.

Effects run for every pixel of every frame, so keep them cheap: loops and
reductions over many items are the usual cost, and most effects can be written
without them. Read the existing effects in `effects/` before writing a new one.
An operator that blurs, glows or spreads light along a fixture reads its
neighbors with `sum for offset in -radius..=radius around input as neighbor {
neighbor * weight }`, as `Blur` and `Bloom` do, rather than computing pixel
indices with `input[...]`. Trails and long glows that fade with distance use
`scan forward input decay d`, or `scan forward input decay d as light { light * w }`
to weight the light each pixel adds, as `Trail` and `Bloom` do; their cost
does not grow with the distance. Effects and operators see only the current
frame; nothing reads another time of a signal, so light that lingers over time
is drawn by the clips themselves, with a pulse shape or curve that fades out.

Do not write defensively. Every operation is defined for every value of its
types, so no input can fail at playback. Float division by zero, overflow and
empty float extrema give `missing`. It flows through arithmetic. For an
integer argument or loop bound, use `is_present(x)` in a guard or choose a
fallback with `value_or(x, 0)` when needed. Integer `//` and `%` by zero give
zero. Each missing color channel is written as zero. Array indexes clamp,
curves hold their end values (an empty curve reads `missing`), empty gradients
are black, and samples outside a fixture are black. Write the plain expression; guards
such as `max(x, 0.000001)` divisors, near-zero checks or `if d > 0.0` branches
only add work to every pixel. Branch only when a case should look different, and
say why.

`effects/standard.donder` is the starter effect library. Beside Pulse, Chase,
Wipe, Spin, their mark-driven versions and the wipes, it holds effects ported
from Vixen 3 (Twinkle, Butterfly, Meteors, Pinwheel and others). Their levels
and curves run `0..1` like every other effect's; sliders Vixen sets in its own
`0..100` units (speed, size, twist) keep those units. Pixel effects
work on each pixel's exact position, stretched around the target's center by
`scale_x` and `scale_y`. They look close to Vixen's effects, not identical.
Read a definition's comment before using it.

`effects/xlights.donder` holds effects ported from xLights (such as `Spirals`,
`Pinwheel`, `Shockwave`, `Snowflakes`, `Fire`, `Plasma`, `Wave` and others),
matching the structure used by xLights sequence import.

`effects/space.donder` and `operators/space.donder` hold effects and operators
that use the depth of the layout: each is a solid thing in space, and a light
shows where it touches. With `space: Target` positions and sizes are measured
from the middle of the clip's target, 1 being half its longest side; with
`space: House` they are the layout's meters, so clips on different props share
one place. x runs right, y up and z toward the viewer.

In a sequence, a local audio curve can drive a parameter or automation clip.
For a bass pulse use `AudioCurve { low: 30.0, high: 120.0, attack: 0.01s, release: 0.18s, normalization: Song, gain: 1.0, floor: 0.0, invert: false, offset: 0.0, response: Curve { points: [(0.0, 0.0), (1.0, 1.0)], tensions: [0.0] } }`.
Use `Song` to retain relative levels, `Clip` to scale each passage by its own
peak, or `None` for raw amplitude. A positive offset delays the lights in
seconds. Moving or resizing follows the new section of the song.

A curve is stored with values in `0..1`; a `curve in a..b` parameter maps it
onto its own range, so any curve fits any curve parameter.

## Checking the show

From this folder, `donder --path . check` validates every document the show
reaches: syntax, imports, references, effect code, targets and assets. It warns
about a document nothing imports, which the show does not use and the check
does not validate.

A successful check does not show how the show looks. `donder --path . render
<sequence> --at 12.5s` prints each fixture's colors at that time, in pixel
order, with a run of one color written once as `#rrggbb×count`. Repeat `--at`,
or give `--from 12s --to 13s --step 0.1s`, to see motion; `--target <name>`
limits the output to a fixture or group of the active layout. The author
previews the show in the Donder app.
