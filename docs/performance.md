# Performance

## Playback storage, 2026-12-20

Windows x64, workspace test profile, no optional asset derivation. These
are admitted machine extents from the playback tests. Host memory during
compilation and the time needed to render a frame are separate measurements.

| Program | Target and selection | Image (bytes) | Workspace (bytes) | Total (bytes) |
| --- | --- | ---: | ---: | ---: |
| Starter layer_test | Desktop, all | 477,372 | 134,068 | 611,440 |
| Starter jam | Desktop, all | 31,040 | 57,236 | 88,276 |
| Stanford Room hero | Desktop, all | 72,648 | 14,964 | 87,612 |
| Stanford Room hero | Classic ESP32, dig_quad port 0 | 44,840 | 14,388 | 59,228 |
| Rydell House ding_dong_2026 | Desktop, all | 41,446,820 | 809,896 | 42,256,716 |
| Rydell House fireflies_2026 | Desktop, all | 63,918,268 | 1,167,932 | 65,086,200 |

The physical Stanford Room selection has 6,308 bytes free in the 65,536-byte
region. The host test compares its packed bytes to the corresponding port
in the full desktop show at all 38 recorded times. Hardware timing remains
unverified. The house images are much larger than the historical measurements
below. Geometry accounts for 35,291,544 and 43,107,792 bytes respectively,
and instructions for 6,011,984 and 20,500,020 bytes. The recording tests write
per-rule and per-source breakdowns under `target/rebuild/`.

## Host measurements, 2026-12-20

Windows x64, Core i9-13980HX (32 logical CPUs), rustc 1.99.1, optimized
Cargo bench profile, Criterion 0.8.2 quick mode. The process ran on logical
CPU 0 throughout. Desktop builds and workspace checks shared the host.
Some long operations yielded just one timed sample. Treat the central
estimates as a starting point for tuning. The earlier workloads below used
different inputs and timing boundaries.

The [benchmark suite](testing.md#benchmarks) used the five portable recording
cases, all desktop outputs, and no optional asset derivation. The local
Rydell House `audio/fireflies.mp3` was missing. The 291 example `.donder`
files have manifest SHA-256
`68f7301ee87cc62f55aeaa4ba0e9d191e453d05d980389df0ed7e7e788cff685`.
Sort repository-relative paths with forward slashes in ordinal order.
Each UTF-8 manifest line contains the lowercase file SHA-256, two spaces,
the path and a line feed.

Cold preparation starts with the project opened and the show selected by
ID. The newly cloned session still has its deferred documents. Warm
preparation reuses a session with the show loaded and the same compiler.
Both timed paths build the checked program and compile it. The candidate
edit is timed separately without recompilation. The two largest shows took
tens of seconds or minutes to prepare even with a warm session.

| Show | Cold prepare | Warm prepare | Edit |
| --- | ---: | ---: | ---: |
| Starter layer_test | 441.63 ms | 433.25 ms | 2.35 ms |
| Starter jam | 124.78 ms | 109.85 ms | 1.44 ms |
| Stanford Room hero | 3.15 s | 2.95 s | 0.83 ms |
| Rydell House ding_dong_2026 | 55.06 s | 56.43 s | 129.43 ms |
| Rydell House fireflies_2026 | 248.60 s | 200.96 s | 142.86 ms |

The following peaks are increases in live Rust heap allocations during
separate untimed passes. They exclude the already-open session and count
requested sizes above the starting level. Windows reported a peak working
set of 7.80 GiB for the benchmark process, including the loaded projects
and retained images. The cold and warm images were byte-identical for every
show.

| Show | Cold peak (MiB) | Warm peak (MiB) | Edit peak (MiB) |
| --- | ---: | ---: | ---: |
| Starter layer_test | 26.94 | 26.93 | 0.46 |
| Starter jam | 12.15 | 12.15 | 0.46 |
| Stanford Room hero | 119.83 | 119.83 | 0.20 |
| Rydell House ding_dong_2026 | 2,023.48 | 2,011.90 | 6.95 |
| Rydell House fireflies_2026 | 6,074.96 | 6,042.25 | 7.01 |

Rendering evaluates logical colors. Packing applies the output routes to
the same rasters. Both stages agreed with ordinary playback at all 47
observations. The averages divide the batch estimate by the tick count.

| Show | Ticks | Render batch | Pack batch | Render per tick | Pack per tick |
| --- | ---: | ---: | ---: | ---: | ---: |
| Starter layer_test | 8 | 13.069 s | 2.048 ms | 1,633.57 ms | 256.02 µs |
| Starter jam | 10 | 243.47 ms | 2.875 ms | 24.35 ms | 287.52 µs |
| Stanford Room hero | 7 | 35.60 ms | 59.81 µs | 5.09 ms | 8.54 µs |
| Rydell House ding_dong_2026 | 11 | 1.934 s | 29.368 ms | 175.81 ms | 2,669.84 µs |
| Rydell House fireflies_2026 | 11 | 300.01 s | 25.477 ms | 27,273.49 ms | 2,316.10 µs |

Logical evaluation dominated packing. Only `hero` averaged less than its
authored frame interval on this run. The measurements cover isolated stages
at selected times. They cannot establish sustained playback or deadline
compliance. The largest tuning priorities are logical evaluation, especially
Fireflies, and preparation time and memory for both Rydell shows.

The sampled ticks are unevenly distributed. Six of eight `layer_test`
observations fall in the first three seconds of a 249.75 s sequence.
The opening [Wipe clip](../examples/starter/sequences/layer_test.data.donder)
covers all 3,390 pixels. The [script](../examples/starter/effects/standard.donder)
uses the default `Pass` mode, but computes two ordered 101-point peak searches
before choosing the mode. Those six observations alone represent
6 × 3,390 × 2 × 101 = 4,108,680 loop iterations at the source level.
This describes the workload. Assigning execution time to those searches
requires a profile.

## Reference for the rewrite, 2026-12-19

The Windows x64 release CLI was built with the locked dependencies at
`2117af8f6f650d7f5ee1e2cc3dcb344624dd2da1`. Measurements below are the
**pre-reset** compiler's results.
All outputs were selected. These sizes exclude optional asset derivation.

| Program | Rate (Hz) | Image (bytes) | Workspace (bytes) | Observations |
| --- | ---: | ---: | ---: | ---: |
| Starter layer_test | 144 | 51,904 | 143,364 | 38 |
| Starter jam | 100 | 5,884 | 61,956 | 16 |
| Stanford Room hero | 144 | 27,312 | 27,972 | 38 |
| Rydell House ding_dong_2026 | 144 | 806,276 | 826,860 | 38 |
| Rydell House fireflies_2026 | 100 | 1,082,704 | 1,196,652 | 38 |

See [acceptance](spec/acceptance.md) for sample times and the console event
trace. The previous host check loaded 13 Starter, 12 Stanford and 266 Rydell
documents. Rydell produced 138 missing audio warnings on this workstation.

## Host timing reference, 2026-12-19

Previously recorded Criterion quick central estimates on Windows x64 release,
thread pinned by the harness, before the reset. The redesign column is the
last architecture before the clean rewrite. The original executables ran
again immediately after that measurement. Cold and warm preparation include
show selection, first with a new compiler and then with a reused compiler.

| Workload | Original | Redesign | Original rerun |
| --- | ---: | ---: | ---: |
| Prepare Starter | 6.1624 ms | 8.0945 ms | 6.9609 ms |
| Representative Starter frames | 136.93 µs | 149.23 µs | 151.39 µs |
| Dense playback, 60 frames | 877.32 µs | 927.92 µs | 930.31 µs |
| Dense cold playback, 60 frames | 885.35 µs | 984.31 µs | 984.96 µs |
| Dense controller output, 60 frames | 1.7569 ms | 1.9025 ms | 1.9696 ms |
| Prepared effects, 4 × 512 pixels | 48.708 µs | 54.690 µs | 55.578 µs |
| Prepared 600 pixels, 4 layers, 3 operators | 59.533 µs | 65.638 µs | 67.622 µs |
| Prepare Ding Dong, cold | 356.35 ms | 426.60 ms | 365.03 ms |
| Prepare Ding Dong, warm | 225.32 ms | 239.00 ms | 208.20 ms |
| Ding Dong controller output, 60 frames | 35.351 ms | 36.781 ms | 36.693 ms |

Against the consecutive rerun, preparation was 16.3% slower for Starter,
16.9% slower for cold Ding Dong and 14.8% slower for warm Ding Dong.
Playback differed by up to 3.5%. These short samples have substantial run-to-run
variation and do not attribute a cause. No device timing was measured.

## Measuring

Use the [benchmark workflow](testing.md#benchmarks). Pin host threads, compare
on the same machine in the same session, and record the exact project revision,
resources, selected outputs, build and hardware. The recording workloads run
without local Rydell audio. Keep raw captures under `target/`. Compare cold
preparation, warm edits, memory, evaluation, packing, transport and frame
deadlines separately.
Report regressions for the tuning pass. Only behavior, architecture and hard
resource constraints gate reconstruction.

## ESP32 memory placement, 2026-12-20

Both classic ESP32 variants were linked in release mode on Windows x64
with the pinned SDK and the ESP Rust toolchain. The app partition has
3,866,624 bytes. The IRAM figure runs from the start of instruction RAM
to the end of the linked code placed there.

| Board | App bytes | IRAM bytes | Core 0 stack bytes | Instructions audited in runtime / machine / values |
| --- | ---: | ---: | ---: | ---: |
| Reference | 853,936 | 81,844 | 76,956 | 11,095 / 14,292 / 1,543 |
| Dig-Quad | 783,968 | 80,184 | 78,428 | 10,480 / 14,057 / 1,541 |

Both links placed four interpreter functions, instruction decoding, iteration
and the flash checkpoint in IRAM. No forbidden wide calls were found in the
audited code. Each board reserves 65,536 bytes for the show, 30,240 for DMA,
63,488 for the heap and 16,400 for render stack storage. The network buffers
use 7,141 of 8,192 bytes of RTC fast RAM.

The [host receiver check](../firmware/esp32/README.md) matched desktop
checksums at all 32 sampled times for the Stanford Room `hero` image.
Measure frame deadlines, network jitter, DMA completion and LED output on
the physical board before making a playback rate claim.
