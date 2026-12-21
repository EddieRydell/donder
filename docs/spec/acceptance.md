# Observable behavior and acceptance

The mathematical rules define correctness. The prior build at `2117af8f6f650d7f5ee1e2cc3dcb344624dd2da1` supplies regression examples. The new formats, APIs, exact floating point intermediates and bytecode layout are independent. Seeded patterns, discrete choices, timing and addressing must agree on regression cases. Changes to those require review. Compare each component's presence separately. Initially flag any packed component difference above one byte level, a changed missing channel, or a logical component change exceeding `1/255 + 1e-5 × |reference|`. Report maximum and counts by show, tick, fixture and channel. These are proposed **review thresholds**, never an equality relation on terms. Pause for a significant visual discrepancy rather than refreshing goldens.

## Captured inputs and expected results

[Small portable cases](observations.json) use all outputs of the named examples, loaded without optional asset derivation. Order is fixture iteration then local pixel, and output iteration then byte. `shape` contains fixture count, total pixels, number of outputs and total output bytes. Each observation has a tick in microseconds, samples `[flat_pixel, r, g, b]` (null means missing) and `bytes` containing a flat output offset and the expected hex substring starting there. Sample the recorded indices, even when the brightest pixel moves.

For Starter `jam` initialize the always clips. Apply these keyboard events in this order before rendering at or after each tick. Press velocity is one and release is zero. No note number.

```text
100000 kick press       120000 kick release
170000 swell press      200000 boost press
200000 tap press        330000 swell release
390000 tap release      400000 boost release
480000 kick press       510000 kick release
```

The local, ignored `target/rewrite-oracle/` contains the prior Windows CLI for black-box invocation, a SHA-256 manifest and full `<show>.bin` observations. Read little-endian records to end of file. Each has u32 tick, fixture count, output count, one u32 pixel count per fixture, one u32 byte length per output, all fixture RGB triples as f32, then concatenated output bytes. Four sequences have 32 uniformly spaced ticks `floor(i × duration_us / 32)` followed by `duration_us−1, 0, 123456, 1000000, 1000001, 0`. Jam has 16 records. The final microsecond pair deliberately exposes a prior same-frame cache issue. Check the new player against fresh evaluation at each time. Do not preserve stale cached results. The CLI's render command selects an authored frame explicitly and CLI asset derivation differs from these direct observations.

Do not require ignored files in CI. Use temporary copies for mutation tests. A newly generated asset or missing external media must be identified in comparisons. Keep the small cases independent of the implementation and the large captures local.

## Full recording comparison, 2026-12-20

These are maxima over the full local recordings in the workspace test profile, with all outputs selected and optional asset derivation disabled.
The tick and fixture identify a witness of each nonzero maximum. All component presence checks agree. Each local run writes counts and witnesses per tick, fixture and channel to `target/rebuild/<show>-local.tsv`.

| Show | Records | Maximum logical difference | Logical witness (microseconds) | Maximum byte difference | Packed witness (microseconds) |
| --- | ---: | ---: | --- | ---: | --- |
| `layer_test` | 38 | 0.000017405 | 1,000,001, output_09 blue | 0 | |
| `jam` | 16 | 0.0000000522 | 390,000, output_01 blue | 0 | |
| `hero` | 38 | 0.0000000596 | 72,294,605, desk_left red | 0 | |
| `ding_dong_2026` | 38 | 0.000581801 | 113,675,062, arch_tunnel_15 blue | 1 | 3,666,937, tree_lf byte 1 |
| `fireflies_2026` | 38 | 0.304065 | 64,222,312, stairs_01 red | 78 | 64,222,312, stairs_01 byte 0 |

## Reviewed observations

At 64,222,312 μs in `fireflies_2026`, the first six pixels of `stairs_01` are blue. The horizontal 29-pixel line is rotated 180°. Rounding that rotation and translation to binary32 before composing the layout gave the recorded line a vertical span of 0.36 μm. The clockwise `single_strand_951` chase normalized this drift into four different positions. The shared geometry calculation keeps the line level. All 29 pixels now reach the middle of the chase together. The blue pinwheel still contributes at this time.

The local regression reports the original 12 logical and 12 packed flags. It checks the six recorded triples `(0.304065, 0.15262873, 1)` and `(78, 39, 255)` and their current values `(0, 0, 1)` and `(0, 0, 255)` exactly, including routing. This review covers only that observation. The independent level-chase test checks the position, entry time and fade across the line.

In a separate 1,000-frame FSEQ comparison of Starter `layer_test` at 250 ms intervals, the reviewed `mark_wipe` starts at 4 s. The signed lookback before local zero finds no previous mark. The old CLI counted the mark at zero twice and lost the first wipe, affecting 4, 4.25, 4.5 and 4.75 s. At exactly 6 s the 180-degree projection lights all 113 pixels of `output_30` together. The recording lit only the final 32. The largest channel change is 255. These extra samples leave the five frozen workloads unchanged.

## Behavioral and architectural checks

1. Check primitive examples by hand. Probe signed extremes, missing per channel, zero chroma, singular arithmetic, signed zeros in seeds, mark boundaries, enum payloads, tuple ties, array endpoints, reversed ranges, deep syntax and diagnostics. Compare typed direct construction against elaborated source. Cover unused functions and invalid call obligations.
2. Generate small well-typed programs and contexts, including signal sharing, binder capture hazards, guards, scans and zero lengths. Compare the independent evaluator, individual rule sides and extracted plans. Verify preservation of sort, scope, event identity, explicit missingness and resource bounds. For small e-graphs compare bounded extraction with exhaustive feasible witnesses in test code. A more expensive answer is a quality observation. Selecting an illegal result is a failure.
3. Exercise skipped producers, tails of widths 1, 15, 16 and 17, shared output dependencies, branch joins, repeated clocks, two consumers, empty selection and unpatched output. Cross-check image and scratch sizes against actual extents. One final emission only. Decode valid images, reject corrupted ones. Count allocations during repeated event application and rendering.
4. Validate each project, canonical save, path moves, mutual imports, deferred loading, invalid text recovery and GUI undo, redo, repairs and cancellation. Test printed types against [schema](schema.md). Verify stale revision rejection, view navigation, clipboard, LSP, live inputs and device resynchronization. Compare selected ports with full frames, reversed and split routes, late join and equal-tick event replay.
5. Test desktop preview, PNG, MP4, FSEQ, controller packing, ordinary test patterns, xLights and Vixen import, audio, generated bindings and language reference. Use mocks or loopback and temporary files, never send real lighting traffic. Build the separate firmware and run host storage and protocol tests. Check admitted Stanford Room `hero` against 65,536 bytes. Do not impose that cap on arbitrary desktop shows. Report physical execution as unverified until equipment is available.
6. Reject forbidden normal and build dependency paths in isolated builds. The reference must compile without compiler or VM. Inventory public declarations, expression definitions, rule owners, duplicate schema and aggregate nonblank Rust source including moved responsibilities. The previous language + frontend + compiler measured 31,504 lines. Investigate growth and treat 15–20k as an aspiration for those responsibilities, never a reason to compress code or remove behavior.

Run focused checks for each rebuilt component. Final gates include `cargo fmt`, `pnpm check`, `pnpm firmware:build` and actual desktop interaction and playback checks. Regenerate bindings and schemas through tooling only. Keep Criterion results and captures under `target/`. Record cold/warm prepare, peak memory and playback time on the named workloads separately. Performance tuning follows architecture, behavior and resource acceptance. The release checks enforce resource limits independently of elapsed time.
