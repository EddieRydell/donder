# Vixen effects

Effects ported from Vixen 3 live in the one effect library,
[`effects/standard.donder`](../examples/starter/effects/standard.donder), beside
Donder's own. They follow the Vixen 3.12 sources (commit `2439a365`), and the
removed Nutcracker effect the last sources that had it, closely enough to look
like the original, not to reproduce its output exactly. This page maps a Vixen
effect and its settings onto a library effect.

## Sequence import

`donder -p <project> import-vixen-sequence <profile> <file.tim> --name <name>`
adds a Vixen timed sequence to a project whose setup was imported from the same
profile ([profile import](profile_import.md); `--preview` names the preview
when the profile has several). The importer is
`crates/donder-import/src/vixen/sequence`.

- It reads sequence files of every format version Vixen 3 saves (2 to 9) and
  applies Vixen's own migrations, including the Nutcracker effects Vixen 3.10
  deletes.
- Each effect becomes clips of its library likeness on the fixture or group of
  the setup import that holds exactly its target element's elements. An effect
  on a single element, or on a group whose elements no imported fixture holds,
  is dropped, as are Liquid, Life, Video, the effects that drive fixture
  functions (Fixture, Gobo, Prism, Set Position and the like) and those that
  send commands (Launcher, RDS, Custom Value).
- Effects play smoothly at Donder's rate; Vixen's frame time, which the
  profile's `DefaultUpdateInterval` sets, only converts speeds Vixen counts in
  frames.
- Each Vixen layer that plays is a layer of the sequence, mixed onto the layer
  below by its Vixen layer mixing filter, an operator of
  [`operators/standard.donder`](../examples/starter/operators/standard.donder)
  (Proportional Mix, Intensity Overlay, Mask, Mask and Fill, Color Change,
  Darken for Vixen's Multiply Color, Luma Key, Chroma Key; Highest Value is
  `Max`). Where a layer has nothing lit the light below shows, as Vixen mixes
  only the layers that play at an element.
- Mark collections become the sequence's mark collections, labels kept. The
  song, fonts and pictures an effect uses are copied into the project's
  `audio`, `fonts` and `images` folders.
- It prints a report: effects played, effects dropped and why, settings played
  only approximately, and values it could not read, which play their defaults.
  Every setting of every Vixen effect is read; one Donder does not express
  exactly is reported, never left out silently.

## Effects

| Vixen effect | Library effect |
| --- | --- |
| Set Level, Alternating, Strobe, Candle Flicker, Twinkle, Dissolve | SetLevel, Alternating, Strobe, Candle, Twinkle, Dissolve |
| Pinwheel, Butterfly, Colorwash, Plasma, Bars, Border, Spiral, Shockwave, Garlands, Curtain, Spirograph, Fire, Fireworks, Meteors, Snowflakes | the same names |
| Snow Storm | SnowStorm |
| Pulse, Chase, Spin, Wipe | Pulse, Chase, Spin, Wipe; their parameters are Donder's, so read each definition |
| Circle, Diamond and Burst wipes | RadialWipe, with `shape` |
| Text | Text, a clip per line and per mark; see below |
| Countdown | Countdown |
| Picture, Glediator | Picture; a Glediator recording becomes an animated GIF of the target's grid |
| VU Meter, Vertical Meter, Waveform | Meter, MeterBar, MeterHistory; see below |
| Lip Sync | SetLevel clips per face element and phoneme, or Picture clips of the map's phoneme images |
| Balls | Ball, Bounce and Wrap with Solid, Empty, Fade, Gradient and Inverse fills |
| Shapes | Shapes: Vixen's geometric shapes, still, bouncing or wrapping; its SVG art plays as geometric stand-ins |
| Nutcracker Color Wash | Colorwash; see below |

Each definition's comment lists the Vixen modes it covers. Some modes become
several clips instead: Strobe's Advanced timing and mark sources a Pulse clip
per flash, and Chase and Spin items that are fixtures or groups of unequal
size a Pulse clip per pulse. A missing Vixen effect or mode is added the same
way: a reasonable likeness of the effect that is cheap enough to play on the
controller.

## Settings

A ported effect's parameters keep Vixen's names, except:

- Vixen's `ColorGradient` is `gradient`.
- Levels are `0..1`, not Vixen's percentages: divide by 100. This covers every
  `intensity`, Twinkle's `pulse_time_variation` and `average_coverage`
  (its `minimum_level` and `maximum_level` are stored 0..1 already), Pinwheel's `x_offset`,
  `y_offset` and `center_hub`, Shockwave's `center_x` and `center_y`, and
  Snowflakes' `initial_build_up`. RadialWipe's `pulse_width` is Vixen's pulse
  percentage over 100 over the pass count, and its `center_x` and `center_y` are Vixen's -100..100
  center over 100.
- Curves are stored with values in `0..1` like every curve: divide Vixen's curve
  percentages by 100. An empty curve reads as 1 (Vixen's 100). This covers
  every `levels` array, Strobe's `intensity_curve`, Dissolve's `dissolve_curve`,
  Shockwave's `radius_curve` and `width_curve`, Curtain's `position_curve` and
  `intensity_curve`, Fire's `height` and `hue_shift`, and Meteors'
  `tail_taper`.
- Sliders Vixen sets in its own 0..100 units keep them: speeds, Pinwheel's
  `thickness`, `size`, `twist` and `rotation`, Spiral's `rotation` and
  `thickness`, Plasma's `line_density`, Garlands' `spacing`, Spirograph's
  radii and ranges, Fireworks' counts, Meteors' and Snowflakes' counts and
  lengths, and the Advanced Border's thicknesses, size and offsets.
- Vixen moves Pinwheel, Spirograph and Fireworks a fixed amount per frame, so
  their look depends on the sequence's frame interval `F` in milliseconds
  (Vixen's default is 50). The ports take per-second and per-clip settings
  instead; convert with the source sequence's `F`:
  - Pinwheel's `movement` `m` becomes `k = max(1, (1 + 0.49 m) F / 50)`:
    `turns: k` in `Iterations` motion, or `speed: 1000 k / F` (degrees a
    second) in `Speed` motion. An automation curve on `movement` (`m` is its
    value × 100) is converted point by point onto `turns` (`k / 100`) or
    `speed` (`k / F`).
  - Spirograph's `speed` `s` becomes `speed: 1000 s / F` (degrees a second).
  - Spiral's and Garlands' Speed motion scale by `F / 50` already: Spiral's
    `speed` `s` is `(1.6 s - 80) / 50` widths a second, and Garlands' `s` is
    `250 max(1, (1 + 0.99 s) F / 50) / F` rows a second.
  - Fireworks' `particle_fade` `p` and its most particles give a life of
    `L = max(1, min(p / 2, n / 20))` frames, where `n` is the explosions
    times `max_particles` (or `particles`): `particle_life: L F / 1000`
    seconds, `fade: L / (p / 2)` (the brightness lost by then) and `fall:
    4e-5 L³ / 3` cells (Vixen's gravity `Cycles² / 1e7`, Cycles rising 20 a
    frame). `velocity`, `min_velocity` and `max_velocity` times `L` become
    `reach`, `min_reach` and `max_reach`, and `random_velocity` is
    `random_reach`. The Audio source explodes on 50 ms steps whose
    `audio_level` is above `10^((Sensitivity / 10 - Gain) / 20)` of the
    loudest.
  - Meteors' and Snowflakes' X and Y speeds `S(curve, 5, -5)` cells a frame
    become `x_speed` and `y_speed` in cells a second, `1000 / F` times as
    many. Snowflakes' `build_up_speed` `b` becomes
    `((1 + 0.79 b) 50 / F - 1) / 0.79`.
  - Vixen's random and rainbow colors in Pinwheel and Spirograph change every
    frame; the ports change them 20 times a second.
- Text and Countdown draw on Vixen's grid (`positioning`). A Vixen font of
  `p` points has a line about `p × 96 / 72 × 1.15` cells high: that is the
  `font`'s `height` in pixels, and `size` is that height over the cells the
  grid is tall. The font is the installed file of Vixen's family and style,
  copied into the project's `fonts` folder. `Speed` is `speed`, the passes
  over the clip. Each line of a Text is its own clip, the block's widest line
  its `block`, so the lines move together; a mark-driven Text has a clip per
  mark and line over the mark's window, `phase` and `speed` keeping the
  effect's passes and `intensity` carrying the fade.
- Picture's image is copied into the project's `images` folder; Vixen's
  built-in tiles ship inside Vixen, not the profile, so a Picture of one plays
  blank and is reported. `native_size` is the image's longer side in
  its own pixels, since Donder keeps at most 256. `ScalePercent` over 100 is
  `scale`, the offsets are Vixen's curve minus 50 over 50, and
  `IncreaseBrightnessCurve` `c` is `boost: 1 + 0.09 c`.
- The meters read the song with `audio_level`: `Gain` and `Range` are
  decibels, `AttackTime` and `DecayTime` over 3454 are the time constants in
  seconds, and Vixen's high pass is `low`, its low pass `high`. Normalize
  folds the effect's loudest level, measured in Donder's analysis, into
  `gain`. `IntensityCurve` is `levels`, over the meter's position.
- Ball keeps Vixen's sliders: `center_speed` and `speed_variation` are their
  curves, `ball_count` is `1 + 0.99 c`, `edge_width` Vixen's `1 + 0.39 e`
  cells, and on Strings `size` holds Vixen's whole-cell radius.
- Shapes' size curves are Vixen's over 50 (`size` 2 is twice the smaller
  side), `angle` is its curve times 3.6 degrees and the offsets its curves
  over 50 less 1. Random turning is `angle_speed`, Vixen's average step of
  `(center + variation / 2) / 2 - 0.5` degrees a frame, a second; RemoveShape
  is `grow`, at Vixen's average log growth a second. Star's `star_inner` is
  Vixen's crossing of its skipped lines.
- A Nutcracker Color Wash's state advances `Speed` each 50 ms frame and blends
  through the palette's colors every 200, holding the last color after
  `(colors - 1) × 200 × count` when its count is under 10. Its converted
  `gradient` carries those times: a stop for each palette color at `10 k /
  Speed` seconds, as a share of the clip.

How the ports read their settings:

- Curves and gradients have no inline defaults, so a clip supplies them; each
  definition's comment names Vixen's default.
- `colors` and `levels` arrays pair by index, and a shorter `levels` array
  reuses its last curve.
- Vixen draws pixel effects on a grid of cells. The ports run its formulas on
  each pixel's exact position instead, in a frame spanning the target's bounds
  with y = 0 at the bottom. A frame unit is a hundredth of the target's larger
  extent, so a feature Vixen sizes in cells (a meteor's width, a garland's sag,
  a flake) is that many hundredths of the target. `scale_x` and `scale_y`
  (default 1) stretch the pattern around the target's center. Meteors,
  Snowflakes, SnowStorm, Shockwave, Fireworks, Ball, Shapes, Plasma, Pinwheel, Spiral, Garlands and Curtain can instead use
  Vixen's Strings layout: `positioning: Strings { ... }` has `string_count`
  strings of `string_length` consecutive pixels, pixel 0 of a string at the
  bottom (Vertical) or left (Horizontal), as in Vixen.
- A Vixen setting that matters only in one mode is a field of that mode's
  option, under Vixen's name, so the inspector shows it only there: the
  `static_color` of Twinkle's `SingleColor`, Butterfly's `motion`
  (`iterations` and `direction`, or `speed`), Border's `border_mode`
  (`simple_border_width`, or the `Advanced` border's type, thicknesses, size
  and offsets), the directions of Meteors' `meteor_effect` and Snowflakes'
  `snowflake_effect`, and the Strings layout's `orientation`, `string_count`
  and `string_length`. Pinwheel's `turns` and `speed` and the `speed` of
  Spiral and Garlands stay top-level parameters, because automation sets only
  those and Vixen shows automate their movement.
- Random choices are seeded by `random_seed`. They are repeatable, but they are
  not Vixen's random stream.
