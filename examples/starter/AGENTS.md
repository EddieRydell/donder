# Donder show

This folder is a lighting show made with Donder. You are helping its author
write and change the show: its sequences, effects, operators, fixtures and
layout. You edit this project's documents only; Donder itself, the app that
plays the show, is not part of this folder and is not yours to change.

For musical sequencing, see [Choreographing a show](#choreographing-a-show)
below. Use the sections on documents, scripts and validation for technical edits.

## The documents

- `project.data.donder` is the entry point. Its `Project` declaration names the
  layout, controllers, input devices and routes, the sequences that make up the
  show and the consoles played live, and its
  imports lead to every document the show uses.
- `*.data.donder` documents hold data: controllers, input devices, the
  layout, fixture definitions, sequences, consoles, curves and gradients. The Donder app edits
  these too, so keep them in the exact form described below.
- `*.donder` documents are scripts: effects and operators, such as
  `effects/standard.donder` and `operators/standard.donder`, the editable
  standard libraries.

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

- Every field of a record is written, in the order the existing documents use,
  with `none` for an absent optional value. Copy an existing object of the same
  type as your starting point.
- No comments. Put prose in the object's `description` field:
  `description: "Warm wash for the chorus."`.
- Names are `snake_case` and unique where they are declared (fixtures and groups
  within their layout; layers, clips and mark collections within their
  sequence; controls within their input device; layers and graph nodes, clips,
  live mark collections within their console). Types and variants are `PascalCase`: `Clip { ... }`, `WholeTarget`.
- Numbers are decimal, and `1` and `1.0` are interchangeable: a float field
  takes `1`, an integer field takes `3.0` but not `2.5`. Saving prints each
  number in one spelling. Durations end in `s` (`2.5s`), distances in `m`
  (`0.35m`), colors are lowercase (`#ff8800`).
- References are dotted names: `effects.Pulse` (an imported declaration),
  and a fixture or group of the layout is named alone: `target: output_01`. A
  document may only refer to declarations it imports itself:
  `import effects from <effects/standard.donder>;`.

For a complete timed effect clip, see [Try a one-second ruby note](#try-a-one-second-ruby-note).

An automation clip is a clip too, drawn in its target's automation clip row, whose curve
drives the parameters it binds while it plays:
`content: Automation { curve: Curve { points: [(0.0, 0.0), (1.0, 1.0)] }, bindings: [Bound { binding: NodeParam { node: dim, param: amount }, window: (0.0, 1.0) }] }`, where `dim` is an operator node of the graph.

A number, bool or plain option parameter that an automation clip could drive
can follow a curve of its own instead, over its clip's time:
`speed: Curve { points: [(0.0, 0.2), (1.0, 0.8)] }` (values 0..1 of its range).
Use that for a value that changes over one clip; use an automation clip for a
curve that drives several clips or an operator.

`params` lists only the parameters that differ from the effect's defaults, in
the order the effect declares them. Enum values are the option names
(`direction: Inward`), curves and gradients are references or literals
(`Curve { points: [(0.0, 1.0), (1.0, 0.0)] }`,
`Gradient { space: LinearRgb, stops: [(0.0, #ffffff), (1.0, #ff2a00)] }`; a gradient's
`space` is `LinearRgb`, `Hsv` or `Oklab`), and mark
parameters name one of the sequence's mark collections.

A console's effect `Clip` is the same with `placement: Played { values: [] }`, or
`Timed` to play on the session clock from its start (an automation clip is always timed), and its marks parameters name the console's live mark collections. Each clip is played
either by `Play` actions (stacking up to `copies` at once) or by `Start`,
`Toggle` and `always` (one copy until stopped), not both; `Stop` stops either.
A `Move` of an axis only runs `Set`, and played `values` belong on `Press`
events. A parameter a `Set` writes holds its own value until the first `Set`, one
control sets it, and a clip parameter a `Set` writes is not also played.
If present, `consoles/jam.data.donder` is a working console to start from.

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
widens where a float is taken and a float rounds down where an int is. Tuples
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
types, so no input can fail at playback: float division by zero gives infinity
or NaN, integer `//` and `%` by zero give zero, NaN flows through arithmetic and
a NaN color channel is written as zero, array indexes clamp, curves hold their
end values (an empty curve reads NaN), empty gradients are black, and samples
outside a fixture are black. Write the plain expression; guards
such as `max(x, 0.000001)` divisors, near-zero checks or `if d > 0.0` branches
only add work to every pixel. Branch only when a case should look different, and
say why.

`effects/standard.donder` is the one effect library. Beside Pulse, Chase,
Wipe, Spin, their mark-driven versions and the wipes, it holds effects ported
from Vixen 3 (Twinkle, Butterfly, Meteors, Pinwheel and others). Their levels
and curves run `0..1` like every other effect's; sliders Vixen sets in its own
`0..100` units (speed, size, twist) keep those units. Pixel effects
work on each pixel's exact position, stretched around the target's center by
`scale_x` and `scale_y`. They look close to Vixen's effects, not identical.
Read a definition's comment before using it.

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

## Choreographing a show

Follow the author's direction. Treat the ideas below as options for the
current song and layout. Give the audience a pattern they can recognize,
then change what happens when the music brings it back.

New Project starts with an empty layout and a sequence named `sequence`.
Check what the author has added. If there are no fixtures yet, plan the
musical cues and establish the intended layout before targeting any lights.
Check the sequence's local imports before referencing effects or gradients.

Agree on the extent of the edit. For a revision, give the sequence a new
name, preserve its source and make the new document reachable from the
project. Check for shared definitions before editing one. Changing a shared
gradient can repaint several finished songs. If the request is to borrow a
tree entrance, keep the rest of the show intact and compare the untouched
fixtures and times against the original.

Keep recordings local unless the author has arranged otherwise. A cue sheet
can use times, instruments and short descriptions of vocal events. It needs
no lyric transcript. Keep preview work local and leave live output, publishing
and playlist changes to separate, explicit instructions.

1. **Listen in the dark.** Mark the moments you would miss if the display
   ignored them. Sing or tap the part you want people to notice.
2. **Walk the display.** Find the real paths, sight lines, overlaps and places
   where the lights can disappear. Choose one thing to hold in reserve.
3. **Draw two pictures.** Describe the quietest image and the biggest reveal.
   Work backward from the reveal to decide what has to leave first.
4. **Make one phrase and its return.** Watch both with the correct audio.
   Agree on the visual idea before spending it across a whole song.
5. **Build around the lead.** Add answers, then supporting motion. Check
   whether removing the last part makes the music easier to see.
6. **Render and revise.** Watch once without stopping, then inspect the
   missed attacks, muddy overlaps, weak handoffs and ending. Keep the original.

### Make a map from the audience's point of view

Preview the first, middle and last items of each group. Map physical order,
reversed runs and shared pixels. Check the outline at street distance.
Keep any required steady lighting visible in the preview.

Read the actual effect body. `WholeTarget` and `PerFixture` change the context
the effect sees. An effect using target bounds can cross an entire group or
restart on each member. An effect using only clip progress may look identical
in both cases. A chase following item order and a wipe following coordinates
can take different paths across the same fixtures. Check gaps between props,
especially on a projection across a sparse yard.

### Know what happens when clips meet

Within a layer, overlapping contributions combine by maximum on each color
channel. Multiple edges into the same graph input also use channel maxima.
Trace the operators on the way to the root before predicting the final color.

- Full red and full green on the same pixel can produce yellow. Complementary
  colors can turn a carefully drawn edge white.
- A dark clip cannot erase a bright floor on the same layer. Shorten or
  reshape the floor, move it off those pixels or use an appropriate operator
  in the project's graph.
- Two identical pulses that overlap can read as one long plateau. Look for
  the dip between notes. A small gap often restores the rhythm more effectively
  than a bigger peak.

Check the combined output. A beautiful solo layer can vanish completely in
the finished sequence.

### Make three listening passes

**First, listen for the story.** Use the exact edit that will play. With the
preview closed, write where the song seems to start, lift, hesitate, change
character, return and end. Describe the feeling in concrete terms such as
"a small mechanical toy gets loose" or "one voice gathers a crowd." Pick the
one moment the audience should remember on the way home.

**Next, follow individual parts.** Tap the sung entrances, then the bass,
then the short answers. Include pickups, held notes, breaths and the ends of
notes. Mark the point where an instrument takes over from another. Separate
a drum roll's first attack, the accelerating steps and the landing. Keep
the author's existing marks and taps as evidence of which part matters.

**Finally, check time.** Compare the recording with marks near the beginning,
middle and end. Check for a count-in, trimmed silence, a different edit or a
live tempo change. A constant discrepancy suggests an offset. A growing one
calls for checking time scales and tempo. A jump at one cut calls for checking
the edit. Fix the cause before moving hundreds of cues.

### Use analysis to find candidates

A practical analysis starts with a waveform and a spectrogram sharing a time
axis. View the entire song, then zoom to a phrase, then to a disputed attack.

- Look for a new low note, a vertical broadband attack, a change in sustained
  harmonic bands or the sudden absence of a dense texture. A quiet exposed
  entrance can carry more meaning than the loudest snare.
- Measure positive spectral change separately in low, middle and high bands.
  Compare peaks with their local neighborhood so a loud chorus does not set
  the threshold for a quiet verse. A short window helps with drum doubles.
  A longer one helps distinguish a harmonic change from a noisy attack.
- If stems are available, audition drums, bass, vocals and the remaining
  instruments separately. Check suspected attacks back in the mix. Bleed can
  make one snare appear to have four votes. Separation can soften an attack.
- Estimate a beat grid to find related phrases. Check it against actual
  transients and human taps. Keep a pickup ahead of the beat and a laid-back
  answer behind it when that is how the musician played it.
- Compare repetitions. Align two choruses by ear at their entrances, then
  ask which note is longer, where the harmony opens and what the band adds.
  Those differences are a ready-made revision plan.

### Decide which events deserve space

Keep three lanes on the cue sheet. An event can move between lanes as the
arrangement changes.

| Lane | Evidence to listen for | Visual consequence |
| --- | --- | --- |
| Structural | Return after silence, new section, change of key, unexpected stop, several parts arriving together | Change the footprint, palette or direction of the whole scene. |
| Handoff | An answer, new lead, distinctive pickup, contour change or release | Move attention between two readable places. |
| Pulse | Repeated accompaniment, internal notes of a run, regular backbeat | Keep time within an existing shape, or leave it to the music. |

For each candidate, ask what changed, whether another part confirms it,
whether it breaks an expectation and what the viewer would lose if it passed
unmarked. Group detections belonging to the same sound. Preserve genuinely
distinct notes in a roll. When two big cues compete, try making the first a
preparation for the second. Leave some events without a lighting cue.

Write a reason beside each major time. "Band returns after a breath, roof
arrives here" is actionable. "Peak 127" gives the next editor no way to
judge the choice. If the best moment is a release, mark exactly when the
previous motion must finish.

### Direct the eye

Give each phrase a lead, an answer, a background and some resting space.
Stand back and point to the lead. If your finger keeps wandering, mute the
supporting groups one at a time. The first removal that makes the lead clear
tells you where to edit.

### Match the shape of the sound

| Sound | First sketch | What to listen for on the second pass |
| --- | --- | --- |
| Picked string or bell | A bright edge travels through concentric rings and sheds color. | Does the tail die before the next articulation? |
| Long vocal | One shape opens slowly and holds its destination. | Can short orchestral replies interrupt without restarting the voice? |
| Brass conversation | Odd arches call and even arches answer. | Which section actually plays the pickup? |
| Rising drum fill | Each audible attack climbs a stair. The top step hands off to the house. | Does the run accelerate or double back? |
| Bass ostinato | A low repeating pool changes width, with occasional gaps. | Is it competing with the melody above it? |
| Unison stop | Let the moving edge reach its destination and cut the support. | Is there a breath worth keeping completely empty? |
| Key change | Carry a familiar rhythm into a new height or color family. | Can you save the highest prop for this one arrival? |

Choose an effect after drawing the gesture. In the
[starter library](effects/standard.donder), try `Pulse`
for a single envelope, `Chase` for ordered steps, `Wipe` for a crossing,
`RadialWipe` for an expanding answer and `Spin` for angular motion.
`MarkPulse`, `MarkChase`, `MarkWipe` and `MarkFieldWipe` are worth inspecting
when the performance has useful event marks. Try `Twinkle` or `Candle` for
a low texture only where texture belongs. Inspect the imported version's
parameters, units, ranges and defaults. A similar name can hide a different
coordinate system or a parameter that the selected mode ignores.

### Give the architecture a part to play

These are starting ideas for a house display. Substitute shapes that perform
the same job on your layout.

- **Roof and upper windows.** Let a phrase climb to the roof. Treat three
  windows as a chord, then let their wreaths pick out individual notes.
  The outline can hold while the interior answers. Try reversing those jobs.
- **Garage and wreath.** A coarse matrix can be a beautifully timed field of
  color. Use a wash or a broad moving division. Give the wreath above it the
  precise attack. Skip pictures that disappear at viewing distance.
- **Megatree and star.** Give the tree volume. Try broad tapered green tiers,
  a short warm trunk, a garland crossing several strands and ornaments large
  enough to read from the street. Turn on the star as its own musical event.
  One thin strand seldom carries a whole melody. Try a widening wedge or
  several adjacent strands with a trailing edge. Check the actual strand map.
- **Stairs, arches and tunnel.** Use these as a route between foreground and
  house. Let a light enter, pass the audience and disappear. A dark interval
  can make the next entrance legible. Follow the site's independent lighting
  requirements.
- **Whole house.** Try a single diagonal front across every visible surface,
  a ripple born at the garage wreath or a closing curtain that leaves only
  the windows. Let it travel through gaps. Check that the eye can pick it up
  on the other side.

For a visual joke, teach a rule twice and break it once. Let an ornament
drop off the tree, bounce along the arches and turn up in the wrong window.
Hold the window still long enough for someone to spot it. Let the next real
musical answer put it back. One readable surprise can carry a verse.

### Build with more than brightness

Change the height, width, number of voices, direction, speed, edge softness
or duration of a gesture. Try changing just one on each return. Let the
background withdraw while a solo grows. Give a loud passage a narrow,
fast-moving shape if the arrangement gets more exposed there. Save a color,
a region or a kind of motion that has never appeared before.

At a transition, decide **who leaves, who stays and who arrives**. Leave
one thread across a section boundary when the music continues underneath.
For a hard cut, remove the old tails too. At the ending, decide whether the
last visible event belongs to the attack, the resonance or the silence after
it. Check the last exported frames for a clipped fade or a stranded pixel.

### Score a phrase and its return

Here is an invented cue sheet. Replace the times with marks from the actual
recording. The band plays a quick rising fill into a chord. A singer answers.
The second time through, a higher harmony joins.

| Time | What is heard | First pass | Return, relative to the same events |
| --- | --- | --- | --- |
| 10.80 s | Last sustained syllable | Hold the center window. Let the sides fall away. | Hold all three windows as one chord. |
| 11.60 s | Breath | Clear the path to the steps. | Keep only the center wreath. |
| 11.82, 11.97, 12.10, 12.21, 12.30, 12.38 s | Six drum attacks | Climb six steps with short amber tails. | Repeat the identical rhythm. Let paired arches answer the last two steps. |
| 12.50 s | Band lands | Catch the arrival on the garage wreath. Leave the roof dark. | Arrive on the roof and star together. Give the house one broad sweep. |
| 12.86 s | Chord rings out | Let the wreath settle to ruby. | Let the roof release from the outside in. |
| 13.20 s | Voice returns | Carry ruby to the center window. | Split the reply between the side windows. Leave the center empty. |

The decreasing intervals make the climb feel urgent. Six equally spaced
steps would lose that detail. If there are only three stairs, pair the notes
as three double strikes or continue the route onto the arches. Listen to
both choices.

For a traveling arrival, measure the delay from clip start to the brightest
edge reaching the destination. If it takes 420 ms to get to the roof, start
at 12.08 s for the 12.50 s chord. A wipe with a wide head, an extended entry
or an eased position curve may reach a particular pixel well before the clip
ends. Render around the destination and adjust by the observed error. If
the approach steals attention from the steps, narrow it or use a direct hit.

### Give colors jobs

Think in groups that a viewer can name. The architecture might hold a deep
blue while the yard answers in warm gold. Let the left and right ends share
a palette even when they play different rhythms. Let the window wreaths
belong to one family, then give one of them permission to stand out when it
takes the lead.

Across ten hand-sequenced house shows, the two leading color families
averaged about 92% of the mix at a given instant. We sampled 30 groups at
8 Hz, weighting active groups equally in frames with at least five active.
Try simplifying a busy passage. Keep the full spectrum for a rainbow.

Plan how colors **change hands**. In one Rainbow arrangement, the dominant
red and green trade places near 74.88, 76.38, 77.75, 79.25 and 80.63 seconds.
Many groups already on the stage change together while the choreography
continues. Try this with a moving chase. Keep its timing and path intact and
let the entire supporting cast exchange colors at the answer.

For a transition from a rainbow into a Christmas scene, test this sequence
of decisions.

1. Intensify the rainbow by widening the bands until each hue reads clearly.
   Move the spectrum coherently through the architecture.
2. Let the last green band stay behind on the tree. Pull the other colors away.
3. Reveal the trunk, then the ornaments. Bring in a warm star on a distinct
   high entrance. Give the audience a moment to recognize the tree.
4. Widen to the house on the next phrase. Trade red and green between separate
   groups. Check overlap on the tree and wreaths for unintended yellow.

### Shape a note with a gradient

A gradient says which color to sample. A curve can independently control how
much of that color survives. Read the expression that samples them. The same
ramp can paint a fixed stripe, tint a whole scene over time or give every
passing note a white tip and a red tail.

| Sampling choice | What the viewer sees | Good first use |
| --- | --- | --- |
| `ThroughEffect` | All active items using that time coordinate change together. | A shared change of harmony. |
| `AcrossItems` | Color follows an item's place in the effect. | A rainbow laid across a row. |
| `PerPulse` | Each passing pulse gets its own color journey. | A series of bright attacks with colored wakes. |
| A coordinate computed by the effect | The sampling follows its geometry or field. | A radial wave whose edge and center differ. |

These mode names belong to effects that expose them. The starter's `Pulse`
samples both gradient and curve at clip progress. Some effects select a
generated rainbow in place of a stored gradient. Count a ramp as used only
after checking the active code path.

About two thirds of the effect clips in those shows used multicolor
gradients. Many start white and reach their final color early.

### Try a one-second ruby note

In a scratch project created with New Project, add a fixture named
`output_01` to the layout. In `sequences/sequence.data.donder` add
`import effects from <effects/standard.donder>;` before the sequence
declaration. Replace the empty `clips: [],` field with the following.
For an existing layout substitute a real target and use a fresh sequence.

```donder
  clips: [
    Clip {
      name: ruby_answer,
      description: none,
      targets: [output_01],
      placement: Timed { start: 1s, duration: 1s },
      content: Effect {
        layer: default,
        scope: WholeTarget,
        effect: effects.Pulse,
        params: {
          gradient: Gradient {
            space: LinearRgb,
            stops: [
              (0.0, #ffffff),
              (0.105, #ffdbdb),
              (0.2298, #ffb0b0),
              (0.3764, #ff7e7e),
              (0.5733, #ff3a3a),
              (0.6389, #ff2323),
              (0.7418, #ff0000),
            ],
          },
          pulse_shape: Curve { points: [(0.0, 1.0), (1.0, 0.0)] },
        },
      },
    },
  ],
```

From the copied project directory, run the following with `donder` on your path.

```sh
donder --path . check
donder --path . render sequence --at 0.99s --at 1s --at 1.5s --at 1.75s --at 2s --target output_01
```

With the default graph, the five colors on each pixel in order are
`#000000`, `#ffffff`, `#802a2a`, `#400000` and `#000000`.
The last stop arrives 74.18% of the way through the note. At that point
about 26% of the original level remains. The color stays red while the
level finishes falling. The white head gives the note definition and the
last quarter has time to show its hue.

Try editing the same note three ways.

- **Evergreen.** Keep the stop positions and swap red and green channels.
  Pair the result with ruby on separate groups. Compare the two at a distance.
- **Ember.** Move from white through `#ffe8d5` near 8%, `#ffc08e` near 21%,
  `#ff943e` near 37%, `#ff5000` near 61% and red near 91%. Try a slower
  level decay if the orange disappears.
- **Tide.** Pass through `#85ffe8` near 23%, `#00ffd0` near 49% and
  `#007ce8` near 75%, ending at blue. Hold some level through the end if the
  destination blue should be visible, then give the release its own time.

For a fair comparison, keep placement, targets and the level curve fixed
during the first color change. Check peak channels and perceived brightness.
Then change the envelope. A symmetrical swell with the same ramp can hide
the white head entirely. A white head on every fast hit can also drain the
color from the phrase. Start some of those notes partway into the palette
by trimming and rescaling the stops.

Reuse a good ramp across a family of props. In a Tiny Tree passage, dozens
of clips start together with the same color treatment. That shared attack
helps many objects read as a single instrument. They can still move in
different directions.

### Watch the result

Use the app preview or an exported video to judge motion. Verify the recording
and synchronization at several clear attacks across the actual export.
When available, compare short audio windows with the source at several
positions. A matching opening alone cannot rule out drift.

1. **Watch with sound, without pausing.** Write down where attention wanders,
   an entrance feels late or you wish a gesture would last longer.
2. **Mute it.** Point to the lead, trace each handoff and recognize the
   returning phrase. Check whether the most expansive image arrives too early.
3. **Make it small.** Judge the silhouette and palette from viewing distance.
   Then enlarge problem areas to see broken ordering or stray pixels.
4. **Inspect the joins.** Loop a few seconds on both sides of each edit.
   Look at the last frame of the old idea, the attack, the peak and the
   release. Check both sides of an excerpt borrowed from another sequence.
5. **Watch the revised show straight through.** A fix can work in a loop and
   spoil the buildup thirty seconds earlier. Check the opening and final
   silence with the playback audio attached.

Say exactly which checks you performed. If audio is missing, describe the
visual movement and leave synchronization unassessed. If you only sampled
the CLI, give the author a short list of moments to watch in motion.

### Diagnose a weak passage

- Flat rhythm? Remove half the answers and save the high group for the return.
- Invisible hit? Clear the destination briefly and retime the arrival.
- Jumping chase? Verify order, scope and gaps with one moving head.
- Pale colors? Shorten overlapping white heads and bring the hue forward.
- Accidental ending? Check for a clipped tail or a group that never releases.

### Build a useful feedback loop

Withhold a whole reference song and mark the music before watching the
author's sequence. Compare major hits and handoffs separately. Match events
one to one within a stated tolerance and count both misses and extra cues.
Shift the same predictions in time to estimate chance agreement. Look for
intentional anticipation. Fifty clips can describe a single decision.

Use rendered colors to measure active areas, palette and changes of lead.
Keep camera and scale fixed for video comparisons. Filling every still
moment can improve a motion score while making the lead harder to find.

**Audition genuinely different ideas.** Try five short versions of the same
phrase and return. Limit one to three colors, one to five props, one to a
single traveling light, one to a shrinking footprint and one to darkness
until the answer. Keep the best decision from each and watch the joins.
Do not spend the whole song cycling through the exercises.

**Ask a narrow question.** Play two anonymous cuts with identical audio,
framing, lead-in and release. Alternate the order. Ask which makes the
entrance clearer, which feels more like the singer or which version they
would want to see again. Allow both and neither. Save the reason and the
time of the decision. A preference for the tree in one chorus does not imply
that every chorus needs a tree.
