# Making light shows in Donder with an AI assistant

Give the audience a pattern they can recognize. When the music brings it back,
change what happens next.

For example, let six rings of a star catch the opening strum, starting about
20 ms apart. The eye reads one expanding gesture. Answer the next strum on a
wreath. Let the first solo travel low across the yard. When the same voice
comes back, briefly empty the yard and send the familiar gesture all the way
up the house. The audience knows where to look, and you still have somewhere
new to take them.

This guide is for a show author and a command-line assistant working together.
The author supplies the taste, the recording, the display and the final call.
The assistant can map the music, inspect a project, propose choreography,
write precise variations and check what actually comes out of the renderer.
Use as much of that help as the author wants.

## The short version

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

Jump to [project setup](#read-the-project), [musical decisions](#hear-the-arrangement),
[staging](#direct-the-eye), [a worked phrase](#score-a-phrase-and-its-return),
[color](#give-colors-jobs), [gradients and a runnable example](#shape-a-note-with-a-gradient),
[review](#watch-the-result), [learning from other shows](#learn-from-finished-shows)
or [a reusable brief](#a-brief-to-give-an-assistant).

## Read the project

Start with the author's instructions and the project's own `AGENTS.md`.
For a new project, see [First show](first_show.md) and the
[starter instructions](../examples/starter/AGENTS.md). Follow imports from
`project.data.donder`. Find the active layout, one working sequence, its
layers and graph, the effect scripts it imports, its audio and any useful
mark collections. Look for shared curves, gradients and groups before adding
more. The [project language](project_language.md) describes the documents.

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

### Make a map from the audience's point of view

For each useful group, write down its visible shape, its members, its order,
which other groups contain those pixels and what a spectator can resolve.
A few minutes spent here prevents a perfectly timed chase from taking the
wrong route.

| Question | Quick experiment | Decision |
| --- | --- | --- |
| Which end is first? | Send one short pulse through the first, middle and last items in preview. | Record physical left and right, top and bottom, and any reversed runs. |
| Does the eye see one surface? | Sweep the entire group, then repeat the sweep independently on each fixture. | Choose one crossing or a row of simultaneous answers. |
| Can two parts keep separate colors? | Light the groups separately, then together. | Split shared pixels or separate the gestures in time. |
| What survives at street distance? | Shrink the preview until the whole display fits in a small rectangle. | Simplify detail that turns into noise. |
| What must remain visible? | Identify any fixed lighting requirements with the author. | Keep them separate from musical choices and include them in the final preview. |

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

## Hear the arrangement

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

## Direct the eye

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
[starter library](../examples/starter/effects/standard.donder), try `Pulse`
for a single envelope, `Chase` for ordered steps, `Wipe` for a crossing,
`RadialWipe` for an expanding answer and `Spin` for angular motion.
`MarkPulse`, `MarkChase`, `MarkWipe` and `MarkFieldWipe` are worth inspecting
when the performance has useful event marks. Try `Twinkle` or `Candle` for
a low texture only where texture belongs. Inspect the imported version's
parameters, units, ranges and defaults. A similar name can hide a different
coordinate system or a parameter that the selected mode ignores.

When learning an effect, run it on a line, a ring and a broad surface.
Change one parameter at a time. Save a thumbnail of the result and a sentence
about its musical use. For custom work, read the [effect tutorial](effect_tutorial.md),
[language](effect_language.md) and [builtins](effect_builtins.md). Keep a new
effect in the show project when the existing library cannot express the idea.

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

## Score a phrase and its return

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

## Give colors jobs

Think in groups that a viewer can name. The architecture might hold a deep
blue while the yard answers in warm gold. Let the left and right ends share
a palette even when they play different rhythms. Let the window wreaths
belong to one family, then give one of them permission to stand out when it
takes the lead.

In a study of ten hand-sequenced house shows, roughly 92% of the visible color mix
on average belonged to the two strongest families at a given instant. The
study sampled 30 groups eight times a second, weighted colors by brightness
within each group and gave active groups equal weight. It used twelve broad
color families and considered frames with at least five active groups.
Paired trees and opposing roof ends often shared color even while
their motion differed. Use that observation to try a simpler passage.
A full-spectrum rainbow is a good reason to use the whole spectrum.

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

## Shape a note with a gradient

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

Across the same ten shows, 12,940 of 19,746 effect clips used a gradient
with distinct colors, after excluding 108 clips that bypassed their stored
gradients in rainbow modes. White starts and ramps reaching their final color
before the end were common. The interesting question is how much light is
left when that color arrives.

### Try a one-second ruby note

In a disposable copy of [starter](../examples/starter/), replace the empty
`clips: [],` line in [the empty sequence](../examples/starter/sequences/empty.data.donder)
with this field. The file already imports `effects` and routes the default
layer to the root.

```donder
  clips: [
    Clip {
      name: ruby_answer,
      description: none,
      targets: [all_outputs],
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
donder --path . render empty --at 0.99s --at 1s --at 1.5s --at 1.75s --at 2s --target output_01
```

On the starter's first output, all 113 pixels agree. The sampled values in
order are `#000000`, `#ffffff`, `#802a2a`, `#400000` and `#000000`.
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

## Watch the result

### Validate the project and the picture separately

Run `donder --path . check` from the project directory. Investigate warnings
about documents nothing imports. A check of the reachable project can succeed
while your new sequence sits outside it. Confirm that the intended sequence
can be rendered by name.

For a disputed cue, sample before, during and after it. For example, with
the copied starter above, try the following.

```sh
donder --path . render empty --from 0.9s --to 2.1s --step 0.1s --target output_01
```

Use finer spacing for fast events. Read the colors in pixel order. A run
such as `#400000×113` represents 113 matching pixels. Compare the intended
target with its neighbors and any parent group that may keep it illuminated.
Check both the departure and arrival of a traveling cue.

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

| What you see | What to inspect | First edit to audition |
| --- | --- | --- |
| Every beat lands but the show feels flat | Same footprint and gesture on every accent | Remove half the answers and save the high group for the return. |
| The big hit is invisible | Bright floor, old tail or an early peak | Clear the destination briefly and retime the arrival. |
| The house looks busy but nothing leads | Several equally sharp edges competing | Soften the background and stagger the answers. |
| A chase jumps across the house | Member order, reversed strings, scope or a gap in the layout | Preview one moving head and repair the path. |
| Reds keep turning yellow | Shared targets or green left in the graph | Separate the color roles on those pixels. |
| Every phrase looks pale | White heads overlapping or a level curve hiding saturated stops | Bring the hue forward and remove selected white starts. |
| The ending feels accidental | Tail extends beyond the sequence or a group never releases | Score the last disappearance against the recording. |

## Learn from finished shows

Study a few seconds on either side of a decision. Record what the musician
does, what was visible before, where the eye goes next and what the author
kept dark. Then try the principle on a different layout or instrument.
These times refer to particular arrangements and will move in other edits.

| Passage | Decision worth studying | Exercise |
| --- | --- | --- |
| Ding Dong, opening and solos near 0:24 and 0:40 | A strum spreads through six rings. The returning voice gets a wider stage. | Preserve the articulation while changing the height of the reply. |
| Carol of the Bells, 1:11–1:12 and around 1:50 | Exposed high notes nearly empty the display before a red sweep and a broad white arrival. Later the image contracts while the music stays loud. | Make a loud phrase compelling with a narrow moving accent. |
| It's the Most Wonderful Time of the Year, opening and 2:19–2:29 | Brass alternates across arches. A sustained line flows through separate short replies. | Give the two durations independent shapes. |
| Rainbow into We Wish You a Merry Christmas, near 0:32 | The scene changes and waits several seconds to widen. | Separate recognition of a new idea from its biggest reveal. |
| Hero, 1:08–1:34, visual study | House and yard take turns. A bright slice crosses the tree and the regions briefly meet in pink. | Clear the previous path before sending the next edge across it. |

### Build a useful feedback loop

**Keep a reference set chosen by the author.** Separate human originals,
assistant experiments and approved revisions. When testing musical judgment,
withhold an entire song. Mark the important moments from audio alone before
opening its sequence. Otherwise it is easy to rediscover cues you already saw.

**Compare like with like.** Annotate major changes, handoffs and pulse events
separately. For a first timing check, match predictions one to one to human
events within a stated tolerance and inspect the misses by ear. Count missed
events and extra predictions. Repeat with the same number of events shifted
in time to see how much agreement a dense beat grid gets by chance. Check
whether a supposed miss is a deliberate anticipation or a visible arrival
late in a clip. One sweep can occupy fifty clips and still be one decision.

**Measure what viewers saw.** Track active regions, brightness, color
families, changes of lead, travel direction and time spent nearly still.
Prefer rendered fixture values for pixel questions. For video measurements,
check region boundaries against the layout and account for glow, perspective
and compression. Use the same camera and scale. A still held chord can be
perfect. Reducing stillness by filling every gap can improve a statistic
while making the lead harder to find.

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

## A brief to give an assistant

> Read this project's authoring instructions and inspect the working sequence
> closest to my request. Preserve the original. Tell me which recording,
> layout, groups and effects you found and where you have uncertainty.
>
> Listen to the exact edit. Mark the important entrances, handoffs, releases
> and returns. Sketch the quietest scene, the biggest reveal and the gesture
> that ties them together. Say what you will keep in reserve.
>
> Make a phrase and its return in a new sequence. Give me two distinct
> treatments of the hardest decision. Keep the timing and framing comparable.
> Use my preference to finish the arc. Check actual output colors, motion,
> sync and the ending. Leave live output alone.
>
> Hand back the sequence name, changed files, preview location if available,
> a few timestamps worth watching and any checks you could not perform.

The most useful final question for the author is often **"Where did you look
when the music changed?"** If the answer surprises you, watch that handoff
again before adding another effect.
