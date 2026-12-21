# Whole programs, clocks and output

Read [live input](../live_input.md), [output selection](../output_selection.md) and [sequencing](../sequencing.md). All playback clients observe the same program through one player. Individual clips, layers and ports can be observable roots without constructing a different executable language.

## Meaning

Let G be the immutable layout with original coordinates, fixture membership, wiring order, strand and member labels and transforms. An observation q carries show microseconds T, input history prefix H, resources, clock origin o, duration d, target g and playback frame rate. Time in a clip is T−o, progress is that local time divided by d. The operator clock uses the show origin. Pass the requested coordinate and time through every function call.

```text
effect     : Params → Signal(Color)
operator   : Params × Signal(Color)ⁿ → Signal(Color)
clip       : Identity × Target × Clock × Signal(Color) → Clip
layer      : Bool × List(Clip) → Signal(Color)
mix        : List(Signal(Color)) → Signal(Color)
show       : Signal(Color) × Retained × Routes × Transitions → Show
```

- A closed application supplies one typed value or driver per formal and one signal per port. Substitution is simultaneous and respects binders. Specialization at one site cannot change a sibling application.
- For `start ≤ T < start + duration` and a member of the target, a timed clip observes its signal with o=start and the original target coordinate. Else there is no contribution. Per-fixture scope resets indices for each fixture. Whole-target scope numbers across all members. Time and membership tests use integer boundaries.
- Mark timestamps stay in show microseconds. For both `mark_at` and `mark_last_index`, compute the signed difference between the mark and the caller's clock origin in microseconds before converting to seconds. Preserve earlier marks as negative times with their original indices. Each repeating voice uses its current iteration origin. Durations are independent of the origin.
- Independent lights combine per channel by taking the maximum of zero and all present contributions, with positive zero for a zero result. This applies to played copies, enabled layers and ports with multiple wires. A missing channel contributes nothing to that channel. Disabled or empty layers and unconnected ports are black. A single wire transmits the exact signal, including missing and negative channels. A black input can still yield a nonblack operator output. Require acyclic signal wiring.
- In a signal read observe the upstream signal at the same show query and specified fixture-local pixel, preserving the producer's clock and geometry. Out of range reads give black. A scan runs in fixture order independently of whether all its pixels are patched.
- Automation windows map show time to normalized samples. Map those samples onto the authored range, including reversed mappings, option order or boolean halves. Curves interpolate piecewise linearly with held endpoints. Compute integral differences from origin using the actual piecewise source and its binding bounds. Validate driver exclusivity before evaluation.
- A curve parameter retains its resource sort when externally bound. The timeline driver supplies mapped points over the span from the first start to the last end, with holds across gaps. At show time t its coordinate origin is (t ? first start) / span. A lookup uses this origin plus its index, an integral starts at the origin, and crossing positions are relative to it. The first crossing skips earlier positions. The last crossing can be negative. A Set or played value supplies a constant curve with one point at zero.
- A show observes its output signal and supplies ordered patching plus addressable events including dormant voices. Definitions may share code, event identities and active copies stay distinct. Logical roots retain enough information to query an isolated clip raster.

## State and playback

Given ordered external events `(tick, ordinal, control, note?, action, value)`, fold δ from the initialized console state through all events up to the query. Same-tick events follow supplied order and actions execute in declaration order. A sequence has the empty transition table. For seeking in a console, initialize and replay the host's prefix. The player needs only current bounded state. A late consumer gets the same ordered prefix. Evaluation itself cannot advance the event history.

Suppress repeated presses per held key or note. Apply OSC axes before buttons within one message. Initialize fixed repeating voices at zero. Play allocates up to 1…16 copies and reuses the oldest on exhaustion. Capture played values and length at start. Start is idempotent while active, Stop stops every copy and Toggle chooses between the two. Repeating voices restart their local clock on each length boundary. Mark appends to the collection and drops the oldest past 1,024. Set integrates to the event time before updating its value and base. Store origin snapshots needed by each live integral. Preserve session-clock ordering across MIDI, OSC and keyboard. The [console guide](../live_input.md) supplies the control mappings and edge rules.

For exact query q with history H the result is `render(P,H,T)`. Require equality for repeat, backward seek and fresh evaluation. A cache key must distinguish requested ticks, applied event revisions and program identity. Distinct ticks which round to the same authored frame can yield different colors. A transport may map wall time using configured speed and scheduling, and a command may explicitly request a frame boundary. Never hold coarse authored frames in place of interpolation.

## Projection law

For any ordered selection R, `render(select(P,R),H,T) ≃ project(R,render(P,H,T))`. Preserve first occurrence order, deduplicate, distinguish all from empty, return a full zero-filled unpatched port and reject unknown outputs. All retains logical preview fixtures. Select the logical roots in the model. Back-propagate required coordinates in the compiler. Conservatively retain the entire affected fixture for spatial reads and scans. Physical remapping cannot change the original index, fraction, count, position, extent or event identity. Compare full and partial output for a blur spanning the split point of one fixture, reversed routes and disabled inputs.

## Controller bytes

Initialize the output to zero. Missing channels become zero independently. Follow patch order and reversal. RGBW uses the minimum component for white and subtracts it from RGB. A grayscale custom channel uses peak RGB times its coefficient. For other channel colors take the minimum of 1 and the ratios of corresponding source components to strictly positive channel coefficients. Apply the channel permutation.

For v clamped to [0,1] use x=255v. Without correction the fixed point level is floor(256x). Otherwise linearly interpolate the 256 entries `round((j/255)^gamma × brightness × 255 × 256)` at x and truncate. Round to a byte by `(level + threshold) >> 8`. Threshold is 128 normally or the element of `[16,144,80,208,48,176,112,240]` indexed by `(frame + 5 × pixel) mod 8` for dithering. Preserve the original dither phase when projecting routes. FSEQ, network output and device evaluation use the same packing contract. Preview consumes the logical colors before packing.
