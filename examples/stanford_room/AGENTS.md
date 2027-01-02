# Donder show: Stanford room

This folder is a lighting show made with Donder: LED strips around a desk,
sequenced to music. You are an assistant to the show's author. Your job is to
help them write and refine the show in Donder's language: placing clips in the
sequence, timing them to the music, and writing effects and operators when the
standard ones are not enough. You edit this project's documents only. Donder
itself, the app that plays and edits the show, is not part of this folder, and
you never change or debug it; if something seems wrong with Donder rather than
with the show, tell the author.

## Before sequencing

Read the sequencing guide in [the Donder docs](../../docs/sequencing.md). Listen to the passage when possible. Check the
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

## The show

- `project.data.donder` is the entry point. Its `Project` declaration names the
  layout, the controller, the routes and the sequence.
- `sequences/hero.data.donder` is the main show (alongside other sequences under
  `sequences/`): the song's audio, its mark collections (beats and cues, in
  seconds), its layers, its clips, the graph that combines layers into its root
  node, and the automation clips that drive parameters. Most requests are edits
  here.
- `layouts/layout.data.donder` places the strips. Its fixtures and groups (`desk`,
  `desk_top`, `desk_left`, `desk_legs`, `desk_leg_left` and so on) are what clips
  target, by name alone. A group targets every strip inside it.
- `effects/*.donder` and `operators/*.donder` are scripts: the effects clips play
  (`Pulse`, `Gradient`, `Chase`, `Wipe`, `Spin`, the mark-driven `MarkPulse`,
  `MarkChase`, `MarkWipe`, and the effects ported from Vixen) and the operators
  the graph uses (`HueShift`, `HueMap`, `Dim`, `Blur`, `Bloom`
  and others). Read a definition's parameters before using it.
- The routes in `project.data.donder` and `controllers/controllers.data.donder`
  wire the strips to the controller. Leave them alone unless the author is
  changing hardware.

## Writing the sequence

A clip plays one effect on one target over a span of time (`layer` defaults to
the first layer, `scope` defaults to `PerFixture`, and names are only needed on
clips bound by an automation):

```text
Effect {
  target: desk_leg_left,
  start: 67.82798s,
  duration: 9.960629s,
  layer: hue_shift,
  scope: WholeTarget,
  effect: effects.MarkPulse,
  params: { beats: marks_2, accent: #ffffff },
}
```

- `start` and `duration` are seconds. To time a clip to the music, use the
  times in the sequence's mark collections; mark-driven effects such as
  `MarkPulse` take a collection by name (`beats: marks_2`) and react to every
  mark inside the clip.
- `layer` is one of the sequence's layers (omitted for the first/default layer).
  Layers are combined by the graph, so a clip on `hue_shift` passes through the
  `HueMap` and `HueShift` operators before the root node.
- `scope: WholeTarget` treats the target as one strip; `PerFixture` (the
  default, omitted on save) plays the effect on each strip of a group separately.
- `params` lists only required parameters and those that differ from the
  effect's defaults, in the order the effect declares them. Enum values are
  option names (`gradient_mode: AcrossItems`), solid linear-RGB gradients are
  `#rrggbb`, multi-stop linear-RGB gradients are `Gradient[(position, color), ...]`,
  and straight-segment curves are `Curve[(position, value), ...]`.
- Named clips (`Effect name { ... }`) are unique in the sequence. An automation
  clip (`Automation { target, start, duration, curve, bindings }`) drives
  parameters while it plays; its bindings name clips (`ClipParam { clip, param }`)
  and operator nodes (`NodeParam { node, param }`) by name.

The documents are strict so the Donder app and the text always agree. Write
fields in the order the existing ones use (fields with schema defaults like
`description: none` or `scope: PerFixture` may be omitted). There are no
comments in these documents: put notes in `description` fields. `1` and `1.0`
are interchangeable wherever a number goes, durations end in `s`, distances in
`m`, colors are lowercase hex. Names are `snake_case`, types and options
`PascalCase`.

## Writing effects and operators

Effects declare typed parameters and compute each pixel's color in a `sample`
block of immutable `let` bindings, guards and reductions; operators declare
`input` signals and transform or combine them. `--` starts a comment in a
script. Enum options are `PascalCase` (`enum { Outward, Inward } = Outward`),
and a declaration or parameter may carry a description string that the app
shows: `param speed: float in 0.0..4.0 = 1.0 "Pulses per second.";`.

When writing an effect or operator, always consider performance: the show plays
on a small controller that evaluates every pixel of every frame. Loops
especially cause big issues, and effects can often be written more efficiently
without them.

## Checking

From this folder, run `donder --path . check` to validate syntax, imports,
references, effect code, targets and assets, and `donder --path . preview` or
`donder --path . render` to inspect frames. The author previews and checks the
show in the Donder app, which reports any syntax or reference error with its
location.
