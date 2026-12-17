# Performance

The target is representative playback on the classic ESP32 at 100 fps,
evaluated on one 240 MHz core. The firmware drives four outputs of up to 200
pixels each (`OUTPUT_PIXELS` in `firmware/esp32/src/bin/loader.rs`), which
leaves about 3,000 cycles per output pixel at full load. Frame deadlines, memory
and real shows decide whether a change is worthwhile; microbenchmarks only help
find work.

Effects stay portable bytecode. Speed comes from what the compiler and
preparation can prove, and from the interpreter design, never from native code
generation. The pipeline and the interpreter are described in
[effect compiler](effect_compiler.md).

## Measuring

Measure device timing by uploading a representative show, such as
`examples/stanford_room`, and timing its frames through `POST /frame` (see the
[firmware README](../firmware/esp32/README.md#uploading-and-measuring)). Report
preparation, evaluation, output packing, DMA completion and physical LED
validation separately.

Host benchmarks use Criterion; the commands and workloads are in
[testing](testing.md#benchmarks):

```bash
pnpm bench:effect-vm:quick     # smoke pass
pnpm bench:effect-vm:save      # baseline before optimization work
pnpm bench:effect-vm:compare   # compare against that baseline
pnpm bench:effect-vm           # full set
```

The `*_large_show*` cases in `render_bench` run Ding Dong from
`examples/rydell_house` and need its uncommitted `audio/dingdong.mp3`.

- Pin timing threads. On hybrid CPUs an unpinned thread drifts to efficiency
  cores and runs 3ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Å“4x slower; the benchmarks pin themselves
  (`pin_benchmark_thread`), and ad hoc harnesses must do the same.
- Compare A and B in the same session, and rerun rather than cite an old result
  after code, toolchain, board or payload changes.
- The example shows change constantly and are not frozen workloads, so numbers
  measured on them are approximate and only comparable within one session.
- Keep captures, profiles and Criterion output under `target/`; commit only a
  short dated summary here.

## Recent results

| Date | Workload and conditions | Result |
| --- | --- | --- |
| 2026-12-16 | Exploratory Criterion study of 398 effect and 88 operator declarations across the examples. Windows x64 release, i9-13980HX pinned to CPU 2, 16 times per prepared clip, defaults with synthetic inputs. Grid results below use 512 pixels and paired medians in both orders. | Starter Spirograph took 13.13 ms per frame. A hand-scheduled ordered search with the VM evaluating batches of points took 0.494 ms (+2,560 B workspace). Reusing the minimum's index in ShaderRoots reduced 4.69 to 3.07 ms. All 311 comparisons across grid and line matched the sampled output hashes. Experimental schedules only. Device and whole-show gains remain unmeasured. |
| 2026-12-15 | Rydell House on Windows x64, unpinned release with mimalloc, 253 documents and 201 sequences. One fresh CLI invocation per version, `render take_you_down --at 80.55s --target mega_tree`, redirected to a file. | 36.79 s to 5.99 s, identical output. The targeted loader initially deferred 196 large shows, then resolved the selected one. It skipped unrelated asset derivations. Full validation remains available through `check`. |
| 2026-12-15 | Same project, release editor libraries, working source texts already in memory. Median of three changes to a clip color alternating with three changes to the effect script. Excludes playback preparation. | Sequence recheck 1.69 s to 0.78 s, script recheck 1.73 s to 0.84 s. Unchanged scripts reuse compiled definitions. Measurements taken during development on an unpinned machine. |
| 2026-12-15 | Rydell House on Windows x64, i9-13980HX, unpinned release with mimalloc. Median of three fresh processes per project, alternating the two snapshots, warm filesystem cache, no builds running. Parallel source capture plus cold desktop check with the Project page active. Working set sampled every 80 ms. | The 200-show project took 2.06 s and held 0.96 GB after checking. Five small shows loaded immediately (358 clips), with 195 deferred. The 338-show snapshot took 2.49 s and held 1.39 GB, with seven small shows loaded (487 clips) and 331 deferred. First loading the 9,240 clips of `ding_dong_2026` took 0.92 s and 0.96 s respectively. Checking an already loaded body took 0.01 ms. Times exclude window creation, GUI projection, playback preparation and frontend rendering. |
| 2026-12-15 | Rydell House on Windows x64, i9-13980HX, unpinned release build with mimalloc. One run per project after the builds and tests finished. Source capture and a cold editor check with every sequence loaded. Process working set sampled at 100 ms intervals. | The 338-show snapshot (1,833,375 clips) took 1.80 s to read and 19.15 s to check. The process peaked at 15.27 GB and held 5.73 GB after the check. The 200-show project (1,237,986 clips) took 1.23 s to read and 14.44 s to check, peaked at 10.44 GB and held 3.79 GB. These times exclude window creation, playback preparation and frontend rendering. |
| 2026-12-15 | Same release build, first clip of the 9,240-clip `ding_dong_2026` on the full 338-show snapshot. Median of three Rust editor calls with a 1,191-byte selection and a fresh candidate for each paste. | Copy took 2.75 ms. Resolving and applying paste took 21.19 ms. Printing the edited file took 41.05 ms cold and 7.69â€“7.82 ms warm. Projecting the paste for the GUI took another 7.60â€“7.87 ms. OS clipboard, IPC and frontend time are excluded. |
| 2026-12-06 | Rydell House's densest frames, each evaluated alone 15 times (best), Windows x64 release on the i9-13980HX, pinned to CPU 2, holding `PowerGuard::no_throttling`; culling off and on in one session (format 92), all 19 frames byte-identical | Strip culling of guarded reductions with guarded iterations and table reads where used: `dangerzone` frame 7281 (xLights Shape, 91 stars, plus Shockwave and Ripple on 28,099 pixels) 94.2 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 22.3 ms, frame 7240 65.9 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 16.4 ms, frame 7200 (Shape alone) 34.2 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 8.8 ms; `effects_tour` frame 3382 (Snowflakes, 100 flakes) 21.6 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 13.3 ms; a Ripple frame with little to cull 6.3 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 6.6 ms; frames without particle effects within Ãƒâ€šÃ‚Â±3%. Snowflakes' remaining cost is per-iteration scalar dispatch (about 25 ns an instruction on this host) |
| 2026-12-06 | The 20 sequences of the Rydell House example, `donder export-fseq --step-ms 25` release on an Apple M5 Max (6 super + 12 performance cores), unpinned; each file compared with the one written alone | One command for each sequence, one after another: 103 s. One command with the 20 sequences: 15.4 s; the project loads once and the exports run side by side, as many at a time as the machine has cores. The files are identical but for the unique id in the FSEQ header. Peak memory 1.9 GB, against 0.57 GB for one sequence |
| 2026-12-05 | Rydell House `most_wonderful_time_2026` FSEQ export (182 loaded documents, 117,492 channels, 6,146 frames at 25 ms), `donder export-fseq` release on an Apple M5 Max (6 super + 12 performance cores), unpinned, frames compared with the previous export | 101 s ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 4.5 s, frames identical. Admission scanned every clip of a sequence for each clip's automation (quadratic; 101 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 39 s, now indexed once per sequence); FSEQ blocks render and compress on all cores (ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 30.5 s); sequences admit on all cores (ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 13.7 s); the CLI applies audio derivations in one admission instead of one per derivation (ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 6.7 s); the check reads every data document ahead of the loader on all cores (ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 4.5 s, `donder check` 3.6 s). Christmas Unicorn (12 min) 7.7 s, Mega Mix 9.2 s, Fireflies 34 s, all frame-identical. Peak memory unchanged at 5.8 GB |
| 2026-12-05 | Rydell House `fireflies_2026` (an xLights import whose shaders run 2.1 billion `floor` and 1.8 billion `sin` in 160 frames), `donder render` of 60ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Å“64 s at 25 ms on one thread, release on an Apple M5 Max, unpinned, alternating best of 3, net of loading, output compared | 9.5 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 5.0 s; 7.4 s with the rounding loops alone. Costly unary math is one call per pixel through `unary`: on hosts `floor`, `ceil`, `trunc`, `sin` and `cos` now have row loops over forms that inline (`sampling::row`), which the compiler vectorizes; a one-instruction NEON `floor` behind the per-pixel call gained 3%. Output identical on arm64 and on x86-64 (under Rosetta); each row form is bit-identical to `float_unary` (libm 0.2.16, micromath 2.1.0) over all 2^32 values. The firmware should be unchanged: the loops are `not(iram)`, and `donder-runtime`'s `.rwtext` built for thumbv7em-none-eabihf with the firmware's features, a stand-in for the ESP32 build, is the same 89,038 B. The ESP32 image itself was not built |
| 2026-11-28 | Starter effects with their defaults on a 128-pixel row (`effect-cost` scratch harness), Windows x64 release on the i9-13980HX, pinned to CPU 2, best of 3; enum `match` as one `Switch` (format 91) | Shapes (Square) 55.0 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 45.5 Ãƒâ€šÃ‚Âµs a frame and Snowflakes 45.7 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 36.4 Ãƒâ€šÃ‚Âµs with `shape_distance`, `flake_point` and `flake_reach` matching on `Shape` and `Flake` instead of int-coded `if` chains; Shapes with Random 46.4 ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 47.2 Ãƒâ€šÃ‚Âµs (noise); output unchanged. `starter_effects_compute_each_pixel_of_a_strip_as_alone` 9.9 s ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ 9.5 s pinned. ESP32 `.rwtext` ends 4,288 B below the instruction RAM limit |
| 2026-11-23 | Rydell House `all_we_are` (25,519 pixels, 980 clips, 16,011 frames at 144 fps), every frame in order, Windows x64 release on the i9-13980HX, pinned to CPU 2 | 5.50 ms mean per frame before; 5.24 ms after removing `previous` and state buffers; 1.29 ms after range-aware folding and skipping black frames (median 0.36 ms, 0.37 ms on frames with no active clip). Before, the two Grit operators took 3.3 ms on every frame though their layers are lit for 4.6 s |
| 2026-11-21 | Rydell House `all_we_are` FSEQ export, 11,119 frames at 10 ms, 104,742 channels, `donder export-fseq` release on the i9-13980HX from a background shell, unpinned | 1 min 4 s holding `PowerGuard::no_throttling` (about 5.8 ms per frame), against 4 min 21 s without it, when Windows ran the render as background work on efficiency cores |
| 2026-11-16 | Dig-Quad in access-point mode, Stanford `main` (22.9 KB show) after splitting a clip | 2.6 KB delta applied in 26 ms, against 117ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Å“147 ms for the whole show; frames match a fresh upload |
| 2026-11-15 | Dig-Quad in access-point mode, one Windows 11 client, picoserve 0.21.0 (no flush between reply headers and body) | HTTP request round trip about 11 ms (60 ms with the flush, which waited for the client's delayed ACK); 22.9 KB show upload 85ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Å“100 ms; UDP clock exchange 3 ms |
| 2026-11-12 | Dig-Quad heap (129,024 B) in access-point mode, esp-alloc heap statistics, repeated 64 KB uploads with polling and clock bursts | Boot and network 43.0 KB idle, 50.9 KB peak; Stanford `main` playback 53.8 KB (show 22.9 KB, workspace 30.9 KB) |
| 2026-10-18 | Stanford `main` (150 pixels) on a QuinLED Dig-Quad, every frame from 64 s to 91 s through `POST /frame`, format 71 | 4.67 ms mean evaluation, matching checksums; `.rwtext` 74.4 KB |
| 2026-10-27 | `prepare_large_show_warm` / `prepare_large_show_cold`, same host, pinned | 15.7 ms warm |
| 2026-10-11 | `rydell_house` project check (30 documents, 36 MB), same host, pinned | 1.7 s cold, 1.5ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Å“2.2 s after an edit |
| 2026-10-06 | Whole Stanford show (150 pixels, 41,520 frames at 120 Hz) with continuous I2S output | 908 Ãƒâ€šÃ‚Âµs mean evaluation, slowest frame 5.6 ms, one missed deadline at start, no evaluation allocations |

## ESP32 memory placement

The ESP32 runs code from flash through a small cache, so the strip interpreter
and graph evaluation live in instruction RAM; the rule and its build check are
in [development](development.md#firmware-runtime-constraints). Placing the
interpreter halves active evaluation. Instruction RAM is nearly full, so code
size, not speed, decides what the interpreter may specialize: check `.rwtext` in
the linker output after growing it. Large math such as `powf`, `expf`, `logf`
and `tanf` stays behind out-of-line wrappers in flash.

Controller and release images use opt-level 3, fat LTO, one codegen unit and
abort on panic. `debug = 2` keeps symbols without affecting optimization.

## macOS

On macOS the risk is wake-up timing, not evaluation. Under background
throttling, which App Nap applies to apps that are hidden and silent, a
144 fps frame loop woke 50 to 100 ms late and missed most frames whatever the
thread's QoS. `Info.plist` therefore sets `NSAppSleepDisabled`; the Preview host
runs from the same bundle executable.
