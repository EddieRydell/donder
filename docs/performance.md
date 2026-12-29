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

- Pin timing threads on hybrid CPUs. Both Criterion benches share
  `pin_benchmark_thread`. On Windows it pins the measuring thread to one
  logical CPU. The compiler uses this thread for all compilation work.
- Compare A and B in the same session, and rerun rather than cite an old result
  after code, toolchain, board or payload changes.
- The example shows change constantly and are not frozen workloads, so numbers
  measured on them are approximate and only comparable within one session.
- Keep captures, profiles and Criterion output under `target/`; commit only a
  short dated summary here.

## Compiler and playback, 2026-12-29 (2D Pareto removal, `oatlog` engine optimizations, and native `subst_best_term`)

Measured after removing 2D Pareto extraction from `oatlog` and Donder, and implementing six `oatlog` engine optimizations + native slotted `:best` DAG substitution in `donder-esat` / `donder-compiler`:
- **Removed 2D Pareto extraction** (`oatlog-runtime/src/pareto.rs`, `oatlog-core/src/codegen/extract.rs`, [`dag_extract.rs`](../crates/donder-compiler/src/optimize/dag_extract.rs), [`extract.rs`](../crates/donder-compiler/src/optimize/extract.rs), [`search.rs`](../crates/donder-compiler/src/optimize/search.rs)): restored single-objective cost extraction and dropped `pareto_overrides` / `extract_pareto_<sort>` overhead while keeping reachable-only DAG extraction and adaptive diminishing-returns tail stop (`rounds >= 5`, `<= 1` union, no structural/derive/validate progress).
- **Direct `O(1)` `:best` lookups, zero-alloc `sync_best`, and fast `best_enode_propagate`** (`oatlog-core/src/codegen/query.rs`, `codegen/mod.rs`, `codegen/slotted_relation.rs`): `:best` premises bound on output (+ optional primitive key columns) now read `best_<sort>` directly without materializing companion `best_<ctor>` tables (with per-ctor `best_log_<rel>` for incremental scans and reusable `#[serde(skip)]` scratch buffers); `best_enode_propagate` deduplicates uprooted roots before parent scans, skips leaf constructors during parent propagation, skips child-touching `child_parents` entries before HashMap probing in `for_each_live_enode_of_root`, and tracks `best_<sort>_needs_sync` on `resume_best_<sort>()`.
- **Active-relation bitmasks in `Delta` and `canonicalize_once()`** (`oatlog-core/src/codegen/mod.rs`, `slotted_relation.rs`, `table_relation.rs`): replaced linear scans over all relations with `[u64; W]` bitmask dispatch (`insert_mask`, `subsume_mask`, `delete_mask`, `populated_mask`, `needs_clear_mask`), skipping untouched/empty relations in `clear_new`, `apply_subsumes`, `update_begin`, `update`, `apply_deletes`, `update_finalize`, and `has_new`.
- **Flat allocation-free `SlotMapArena` & `NonFd` secondary-index deduplication** (`oatlog-runtime/src/slotted.rs`, `oatlog-core/src/index_selection.rs`, `query_planning.rs`, `codegen/query.rs`): replaced per-entry `Box<[(Slot, Slot)]>` heap allocations with flat `data: Vec<(Slot, Slot)>` + `ranges: Vec<(u32, u32)>` + `hashbrown::HashTable<SlotMapId>`, and subsumed primitive-tagged `NonFd` secondary indexes onto narrower e-class-keyed indexes with inline primitive filtering.
- **Native slotted `:best` DAG substitution (`subst_best_<sort>`)** (`oatlog-core/src/codegen/mod.rs`, [`engine.rs`](../crates/donder-esat/src/engine.rs), [`search.rs`](../crates/donder-compiler/src/optimize/search.rs)): added `subst_best_<sort>(root, subs)` (memoized, binder-safe, zero-allocation on unchanged subtrees) and replaced `spec_dep` / `spec_need` / `spec_eval` + `VecChild` / `dep` / `SpecNeed` / `SpecChild` / `spec-val` in `donder-esat` with direct `theory.subst_best_term(...)`, eliminating all 15 materialized `best_<ctor>` tables and keeping `:best` paused across `explore`/`derive` rounds unless structural passes (`loops`/`black_scans`/`fuse`) or culling run.

Conditions: Windows x64, single compiler thread (`workers=1`, pinned via `pin_benchmark_thread`), release `compiler_search` Criterion harness (`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local media.

| Show | `checked_fresh` | `checked_unchanged` | `checked_incremental` | `uniform_64_frames` | `dense_60_frames` | Image bytes | Workspace bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 7.12 ms | 1.08 ms | 1.08 ms | 1.48 ms | 1.59 ms | 51,696 | 142,720 |
| Hero (`stanford_room`) | 12.36 ms | 594.0 µs | 606.9 µs | 261.2 µs | 90.4 µs | 26,472 | 24,876 |
| FE!N (`rydell_house`) | 51.49 ms | 17.99 ms | 17.83 ms | 70.51 ms | 71.50 ms | 1,309,460 | 1,182,468 |
| Diamond Mine (`rydell_house`) | 151.31 ms | 15.02 ms | 15.11 ms | 105.50 ms | 58.02 ms | 1,189,652 | 1,546,936 |
| Ding Dong (`rydell_house`) | 68.48 ms | 37.16 ms | 37.49 ms | 23.71 ms | 20.27 ms | 807,024 | 471,564 |
| Most Wonderful Time (`rydell_house`) | 125.96 ms | 34.42 ms | 34.52 ms | 73.66 ms | 49.86 ms | 857,080 | 1,189,436 |

Relative to the previous 2026-12-29 measurement (`812b6785`, matched host clock within ~1–2% on unchanged playback) and the pre-unordered-saturation `e2dbeb9d` baseline (host clock ~3% faster here):
- **6-show total `checked_fresh`**: `512.76 → 416.71 ms` (**-18.7%** vs `812b6785`, and **-4.3%** raw / ~-1.5% clock-adjusted vs `e2dbeb9d`'s `435.63 ms`). Per show vs `812b6785`: `diamond_mine` **-29.0%** (`213.06 → 151.31 ms`), `hero` **-15.9%** (`14.70 → 12.36 ms`), `most_wonderful_time_2026` **-14.6%** (`147.53 → 125.96 ms`), `fein` **-9.2%** (`56.72 → 51.49 ms`), `layer_test` **-7.4%** (`7.69 → 7.12 ms`), `ding_dong_2026` **-6.3%** (`73.06 → 68.48 ms`). Per show vs `e2dbeb9d`: `most_wonderful_time_2026` -10.4%, `ding_dong_2026` -4.1%, `diamond_mine` -2.1%, `hero` -1.4%, `fein` +3.3%, `layer_test` +3.8%.
- **Emitted image & workspace bytes**: vs `812b6785`, `layer_test` -212 B (`51,696 B`), `most_wonderful_time_2026` -128 B (`857,080 B`), `diamond_mine` -8 B (`1,189,652 B`, -192 B vs `e2dbeb9d`), `hero` / `ding_dong_2026` 0 B, `fein` +1,384 B (restored to `1,309,460 B` after removing 2D Pareto); `workspace_bytes` unchanged on all 6 shows.
- **`checked_unchanged` / `checked_incremental` / playback**: within -0.3% to +4.9% of `812b6785` (matched host clock).

## Compiler and playback, 2026-12-29 (unordered unified saturation, `oatlog` `:best` premises, 2D Pareto extraction, undo-log checkpoints, and whole-show exposure pooling)

Measured after adding 4 new engine features to `oatlog` and unifying all e-sat optimization passes in `donder-esat` and `donder-compiler` into ONE unordered saturation loop:
- **`oatlog` engine upgrades** (forked `oatlog`):
  - **2D Pareto extraction (`oatlog-runtime/src/pareto.rs`, `codegen/extract.rs`)**: `ParetoCost2D`, `ParetoChoice`, `ParetoFrontier<T, K>`, progressive zero-alloc `combine_pareto_children_with_scratch`, `same_sort_children`, `has_dangling_slot` filtering, and `extract_pareto_<sort>`.
  - **Extended aggregates**: multi-column output keys (`((pat i64) (width i64))`), composite `:by (exposure width)` tie-breaking, `:bottom-k`, and runtime `set_limit_<agg>(k)` / `set_min_score_<agg>(Option<i64>)`.
  - **Incremental `(best-enode ...)` & `:best` premises**: O(deg) incremental per-class best-enode tracking with companion `best_<ctor>` relations (`apply_best_diff` skipping redundant same-sort scans), `set_track_best_<sort>(bool)` toggle (disabled inside `TermStore` where `:best` is unused), and `:best` rule premise desugaring.
  - **Undo-log `checkpoint()` / `commit_checkpoint()` / `rollback()` & lightweight match caps**: `O(Δ)` undo logs across `UnionFind`, `SlottedUnionFind`, `SlotMapArena`, `IndexedSortedList`, `StringIntern`, `HashMapFd`/`HashMapRel`, and lazy-COW table snapshots, plus zero-`Instant::now()` `step_<ruleset>_capped(max_matches)`.
- **Unordered unified saturation, 2D Pareto witnesses & whole-show aggregates** in [`engine.rs`](../crates/donder-esat/src/engine.rs), [`affine.rs`](../crates/donder-esat/src/affine.rs), [`loops.rs`](../crates/donder-esat/src/loops.rs), [`cull.rs`](../crates/donder-compiler/src/optimize/cull.rs), [`dag_extract.rs`](../crates/donder-compiler/src/optimize/dag_extract.rs), [`search.rs`](../crates/donder-compiler/src/optimize/search.rs), [`compose/show.rs`](../crates/donder-compiler/src/compose/show.rs), and [`compose/specialize.rs`](../crates/donder-compiler/src/compose/specialize.rs):
  - Replaced ordered pre-explore / post-explore phases and the 3-pass signal fusion loop with ONE unified unordered `saturate_roots` loop where loop tightening, black-scan elimination, non-subsuming `Signal` fusion (`step_fuse`), `:best`-gated stage-1 specialization (`SpecChild`-factored `spec_need` + per-round guard deduplication), incremental affine distribution, capped `explore`/`derive`/`validate`, and incremental `best_term`-driven culling (`Tap`/`GuardedFold`/`PackedFold`) all fire incrementally inside one loop.
  - Added flat-CSR 2D Pareto extraction over `(runtime_cost, bytecode_bytes + workspace_bytes)` in `dag_extract.rs` emitting strictly smaller-memory Pareto trade-off witnesses alongside DAG-refined runtime-optimal, guarded, and packed witnesses.
  - Wired `ClipExposure -> BodyExposure -> HotBody` exposure pooling during generic whole-show saturation and `PatternUse -> PatternExposure -> HotPattern` (`:top-k` over `(exposure, width)`) via `TermStore` undo-log checkpoints when identity patterns exceed `SHORTLIST_WIDTH`.

Conditions: Windows x64, single compiler thread (`workers=1`, pinned via `pin_benchmark_thread`), release `compiler_search` Criterion harness (`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local media.

| Show | `checked_fresh` | `checked_unchanged` | `checked_incremental` | `uniform_64_frames` | `dense_60_frames` | Image bytes | Workspace bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 7.69 ms | 1.03 ms | 1.06 ms | 1.41 ms | 1.53 ms | 51,908 | 142,720 |
| Hero (`stanford_room`) | 14.70 ms | 578.7 µs | 582.6 µs | 253.7 µs | 90.6 µs | 26,472 | 24,876 |
| FE!N (`rydell_house`) | 56.72 ms | 17.65 ms | 17.65 ms | 68.59 ms | 69.73 ms | 1,308,076 | 1,182,468 |
| Diamond Mine (`rydell_house`) | 213.06 ms | 15.07 ms | 14.92 ms | 98.53 ms | 56.55 ms | 1,189,660 | 1,546,936 |
| Ding Dong (`rydell_house`) | 73.06 ms | 36.58 ms | 36.93 ms | 23.21 ms | 19.99 ms | 807,024 | 471,564 |
| Most Wonderful Time (`rydell_house`) | 147.53 ms | 34.19 ms | 33.63 ms | 73.20 ms | 49.53 ms | 857,208 | 1,189,436 |

Relative to the previous 2026-12-28 measurement (slotted e-graphs & `ir::Arena` retirement):
- **Emitted image & workspace bytes**: 2D Pareto extraction reduced `image_bytes` on FE!N (`-1,384 B`, -0.11%) and Diamond Mine (`-184 B`, -0.02%), with small increases on Starter (`+212 B`, +0.41%), Ding Dong (`+120 B`, +0.01%), and Most Wonderful Time (`+332 B`, +0.04%), and Hero unchanged (`0 B`); `workspace_bytes` is unchanged on 4 shows and `+4 B` / `+8 B` on the other 2.
- **`checked_fresh`**: +2.3% (`ding_dong_2026`), +5.0% (`most_wonderful_time_2026`), +12.2% (`layer_test`), +13.8% (`fein`), +17.3% (`hero`), +37.9% (`diamond_mine`, 6-show total `435.63 → 512.76 ms`, +17.7%) reflecting live incremental `best-enode` maintenance during saturation and 2D Pareto frontier computation across all multi-choice e-classes.
- **`checked_unchanged` / `checked_incremental` / playback**: improved across all 6 shows (`checked_unchanged` -2.7% to -5.1%, `checked_incremental` -1.2% to -4.6%, playback -3.9% to -6.0%, consistent with the ~5% host clock shift from the previous session).

## Compiler and playback, 2026-12-28 (slotted e-graphs, incremental `oatlog` canonicalization, and full `ir::Arena` retirement)

Measured after adding non-poisoning subsumption, opt-in `:slotted` e-graphs, incremental aggregates, and `O(Δ)` incremental `canonicalize()` maintenance to `oatlog`, adopting `:slotted` `Term`/`TermList` in `donder-esat`, and retiring `crates/donder-compiler/src/ir/` completely in favor of `TermStore` (persistent `donder_esat::engine::Theory`):
- **`oatlog` engine upgrades** (forked `oatlog`):
  - **Live-wins non-poisoning subsumption**: raw pre-uproot subsumes and cross-key collision revival so subsuming an older term never poisons a live equivalent colliding into the same canonical key.
  - **Opt-in `:slotted` e-graphs**: `Slot`/`SlotMapId`/`Applied<T>`/`SlottedUnionFind` with alpha-equivalent canonical shapes, redundant-slot shrinkage, symmetry groups, bound-slot (`:bound`) handling, and `SlottedPrimaryKind` table codegen (`UnarySlottedFd`, `HashMapFd`, `UnarySlottedRel`, `HashMapRel`).
  - **Incremental grouped aggregates**: `(aggregate ...)` with `:top-k` / `:group-by` and incremental `sync_aggregate_rows`.
  - **`O(Δ)` incremental `canonicalize()` & enode sync**: `uprooted_log` / `tick_uprooted()` / `uprooted_since()`, `for_each_<sort>_enode_since()`, `child_parents` reverse adjacency index on `HashMapFd` (used for `O(deg)` `fast_uproot_scan`, analysis propagation, and confluent hook propagation), `dirty_since_ts` tail-only zero-sort `update_finalize`, and `IndexedSortedList::remove` incremental secondary-index diffing (cutting `diamond_mine` `TermStore` `canonicalize()` from `163.45 ms` to `~15–25 ms` and `sync_enodes()` from `73.91 ms` to `0.60 ms`).
- **Full retirement of `ir::Arena`** in [`store/mod.rs`](../crates/donder-compiler/src/store/mod.rs), [`store/bind/`](../crates/donder-compiler/src/store/bind/mod.rs), [`store/eval.rs`](../crates/donder-compiler/src/store/eval.rs), [`store/shapes.rs`](../crates/donder-compiler/src/store/shapes.rs), [`database.rs`](../crates/donder-compiler/src/database.rs), [`optimize/search.rs`](../crates/donder-compiler/src/optimize/search.rs), and [`vm/registers.rs`](../crates/donder-compiler/src/vm/registers.rs): deleted `crates/donder-compiler/src/ir/` and `Slots::assign(&Arena, ...)` completely; checked definitions, binding, freezing, capture packaging, and optimization now live natively on `:slotted` `Applied<Term>` inside `TermStore`, with byte-for-byte identical `image_bytes` and `workspace_bytes` vs Phase 4 (slotted `oatlog` before `ir::Arena` removal) across all 6 shows.

Conditions: Windows x64, single compiler thread (`workers=1`, pinned via `pin_benchmark_thread`), release `compiler_search` Criterion harness (`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local media.

| Show | `checked_fresh` | `checked_unchanged` | `checked_incremental` | `uniform_64_frames` | `dense_60_frames` | Image bytes | Workspace bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 6.86 ms | 1.09 ms | 1.07 ms | 1.47 ms | 1.62 ms | 51,696 | 142,720 |
| Hero (`stanford_room`) | 12.53 ms | 595.1 µs | 598.5 µs | 268.5 µs | 94.3 µs | 26,472 | 24,876 |
| FE!N (`rydell_house`) | 49.85 ms | 18.35 ms | 18.29 ms | 72.55 ms | 74.20 ms | 1,309,460 | 1,182,468 |
| Diamond Mine (`rydell_house`) | 154.49 ms | 15.49 ms | 15.35 ms | 104.39 ms | 59.37 ms | 1,189,844 | 1,546,928 |
| Ding Dong (`rydell_house`) | 71.40 ms | 37.95 ms | 38.05 ms | 24.55 ms | 21.01 ms | 806,904 | 471,564 |
| Most Wonderful Time (`rydell_house`) | 140.50 ms | 35.16 ms | 35.26 ms | 76.33 ms | 52.23 ms | 856,876 | 1,189,432 |

Relative to the previous 2026-12-28 measurement (pre-slotted `ir::Arena`):
- **6-show total `checked_fresh`**: `509.30 → 435.63 ms` (-14.5%), led by `diamond_mine` `249.29 → 154.49 ms` (-38.0%; also -5.5% faster than Phase 4's `163.49 ms` with `ir::Arena`). Smaller shows and `ding_dong_2026` are higher (`layer_test` +24.5%, `hero` +27.3%, `fein` +6.1%, `ding_dong_2026` +13.2%, `most_wonderful_time_2026` +4.4%) due to per-compile slotted `Theory` overhead on smaller term graphs and a ~+5% session clock shift visible on unchanged playback.
- **`checked_unchanged` / `checked_incremental`**: +1.5% to +6.9% across the 6 shows (within the same ~+5% session clock shift).
- **Playback & emitted bytes**: `image_bytes` and `workspace_bytes` are 100% byte-identical to Phase 4 (`ir::Arena` + slotted `oatlog`) on all 6 shows; vs pre-slotted, `fein` `workspace_bytes` -640 B, `diamond_mine` `image_bytes` +3,488 B / `workspace_bytes` +2,828 B, and `hero`/`fein`/`ding_dong_2026`/`most_wonderful_time_2026` `image_bytes` +8 B to +64 B; playback timings reflect a uniform +2.8% to +6.6% host clock shift across all 6 shows.

## Compiler and playback, 2026-12-28 (in-e-graph resource shapes & scalar baking, canonical DFS param compaction, confluent `Clamp` & `OwnCurve` reciprocal folding)

Measured after moving remaining pre-e-sat resource-shape and scalar-baking passes into `donder-esat`, compacting VM parameter slots in canonical DFS order for cross-effect program unification, and cleaning up `ir/bind/link.rs`:
- **In-e-graph resource-shape rewrites & inline unit coefficients** in [`engine.rs`](../crates/donder-esat/src/engine.rs), [`confluent.rs`](../crates/donder-esat/src/confluent.rs), [`ir/mod.rs`](../crates/donder-compiler/src/ir/mod.rs), [`normalize.rs`](../crates/donder-compiler/src/ir/normalize.rs), [`package.rs`](../crates/donder-compiler/src/ir/bind/package.rs), and [`search.rs`](../crates/donder-compiler/src/optimize/search.rs): moved `CurveEmpty`, `CurveFlat`, `CurveSegment`, `CurveCrossing`, `GradFlat`, and `GradLinear` rewrites out of `NormalizeCtx` (leaving only curve-parameter automation windows in `ir/bind`) into `:ruleset simplify` in `donder-esat`, passing unit float coefficients (`-1`, `0`, `1`) inline via `CoeffRef` and emitting 2-point curve segment/crossing coefficients only when `CapturePlan` observes those queries; added confluent `Ternary::Clamp` elimination in `donder_esat::confluent::simplify_ternary_term` and fixed `OwnCurve` automation in [`bind/mod.rs`](../crates/donder-compiler/src/ir/bind/mod.rs) to fold clip duration into a precomputed reciprocal instead of per-frame division.
- **In-e-graph scalar specialization baking** in [`database.rs`](../crates/donder-compiler/src/database.rs), [`search.rs`](../crates/donder-compiler/src/optimize/search.rs), [`specialize.rs`](../crates/donder-compiler/src/compose/specialize.rs), and [`candidates.rs`](../crates/donder-compiler/src/vm/candidates.rs): passed baked `(slot, Constant)` overrides directly into `donder-esat` export (`CompileBodyJob::bake`), removing `normalize::substitute` from production compilation and scoping `shortlist_patterns` strictly to live generic parameters.
- **Canonical DFS parameter compaction & cross-effect unification** in [`registers.rs`](../crates/donder-compiler/src/vm/registers.rs), [`specialize.rs`](../crates/donder-compiler/src/compose/specialize.rs), and [`dag_extract.rs`](../crates/donder-compiler/src/optimize/dag_extract.rs): compacted `Param`/`Integral` slot indices to `0..k` in canonical DFS first-seen order when `!keep_all` (dropping `Slots::bindings` and `Slots::set_bindings`), projected per-offer argument lists with `(ArgListId, exec_id)` caching across targets, and added a `dag_extract` preference for lifted short-circuit `Choose`/`ValueOr` forms (unifying distinct effects such as `Pulse` with a 1-stop gradient + curve and `SetLevel` with `Own` curve automation into a single shared VM program).
- **`ir/bind/link.rs` cleanup** in [`compose/show.rs`](../crates/donder-compiler/src/compose/show.rs), [`search.rs`](../crates/donder-compiler/src/optimize/search.rs), and [`ir/bind/mod.rs`](../crates/donder-compiler/src/ir/bind/mod.rs): removed `bind::connect`/`bind::response` from production and gated `ir/bind/link.rs` and `normalize::substitute` behind `#[cfg(any(test, feature = "tooling"))]`.

Conditions: Windows x64, Performance power mode, single compiler thread (`workers=1`, pinned via `pin_benchmark_thread`), release `compiler_search` Criterion harness (`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local media.

| Show | `checked_fresh` | `checked_unchanged` | `checked_incremental` | `uniform_64_frames` | `dense_60_frames` | Image bytes | Workspace bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 5.51 ms | 1.02 ms | 1.03 ms | 1.43 ms | 1.52 ms | 51,696 | 142,720 |
| Hero (`stanford_room`) | 9.84 ms | 580.5 µs | 588.7 µs | 258.3 µs | 90.2 µs | 26,464 | 24,876 |
| FE!N (`rydell_house`) | 46.97 ms | 18.07 ms | 17.69 ms | 68.58 ms | 69.83 ms | 1,309,436 | 1,183,108 |
| Diamond Mine (`rydell_house`) | 249.29 ms | 14.64 ms | 14.63 ms | 98.06 ms | 56.48 ms | 1,186,356 | 1,544,100 |
| Ding Dong (`rydell_house`) | 63.07 ms | 37.20 ms | 37.13 ms | 23.34 ms | 19.97 ms | 806,840 | 471,564 |
| Most Wonderful Time (`rydell_house`) | 134.62 ms | 33.84 ms | 33.72 ms | 73.85 ms | 49.79 ms | 856,812 | 1,189,432 |

Relative to the previous 2026-12-28 measurement (`f9de68d1`):
- **Playback speed**: improved across all 6 shows — `layer_test` -2.1% / -2.9%, `hero` -1.6% / -3.5%, `fein` -4.4% / -4.2%, `diamond_mine` -2.3% / -1.0% (`lane_ops` 80.30M), `ding_dong_2026` -6.8% / -6.8%, `most_wonderful_time_2026` -2.4% / -3.9%.
- **Image & workspace bytes**: `image_bytes` dropped on all 6 shows (`layer_test` -76 B, `hero` -52 B, `fein` -48 B, `diamond_mine` -3,676 B and `workspace_bytes` -2,828 B, `ding_dong_2026` -676 B, `most_wonderful_time_2026` -144 B); `fein` `workspace_bytes` +640 B (+0.05%).
- **Compile speed**: `checked_fresh` improved on 5 of 6 shows (`layer_test` -8.9%, `hero` -8.4%, `fein` -1.8%, `ding_dong_2026` -12.2%, `most_wonderful_time_2026` -16.8%) and regressed on `diamond_mine` (+21.0%, 205.98 → 249.29 ms) due to moving curve-crossing/segment expansion and non-subsuming `Choose`/`ValueOr` simplification into e-sat; `checked_unchanged` / `checked_incremental` improved on `layer_test` (-4.4% / -6.2%) and `hero` (-3.5% / -1.5%) and were +2.0% to +6.0% higher on the four `rydell_house` shows from per-offer canonical argument projection.

## Compiler and playback, 2026-12-28 (zero-round-trip `Theory -> Slots`, unified `Signal`+`Term` `ReadSig` fusion, Sethi-Ullman signal scheduling)

Measured after eliminating the `donder-esat -> ir::Arena -> vm::Slots` round-trip and moving operator/mix fusion inside the unified `Signal`+`Term` e-graph:
- **Direct `Theory -> Slots` extraction & zero-round-trip black-port probing** in [`registers.rs`](../crates/donder-compiler/src/vm/registers.rs), [`search.rs`](../crates/donder-compiler/src/optimize/search.rs), [`candidates.rs`](../crates/donder-compiler/src/vm/candidates.rs), [`ir/facts.rs`](../crates/donder-compiler/src/ir/facts.rs), and [`ir/mod.rs`](../crates/donder-compiler/src/ir/mod.rs): added `Slots::assign_from_theory` / `Slots::assign_from_signal_theory` and `probe_slots_black_ports`, removing `ReconstructCtx`, `Database::selected`, `Database::optimize_bodies`, `Op::Tap` from `ir::Arena`, and ~337 lines of dead Arena-based facts.
- **Unified `Signal` + `Term` e-sat with in-e-graph `ReadSig` fusion & `signal_cache`** in [`engine.rs`](../crates/donder-esat/src/engine.rs), [`cull.rs`](../crates/donder-compiler/src/optimize/cull.rs), [`dag_extract.rs`](../crates/donder-compiler/src/optimize/dag_extract.rs), [`compose/show.rs`](../crates/donder-compiler/src/compose/show.rs), and [`database.rs`](../crates/donder-compiler/src/database.rs): replaced the outer Rust fusion loop (`bind::fuse`/`bind::fuse_mix`) with `(ReadSig Signal Name Term)` / `(ScanSig ...)` / `(TapSig ...)`, simplified `(SigOp i64 Term)`, and two-stage non-subsuming `FuseTarget` `fuse` rules (`Op(Op)` first, then `Op(Mix)`) inside one unified `Theory`, retaining both unfused and fused witnesses and memoizing settled operator graphs in `Database::signal_cache`.
- **Sethi-Ullman signal child scheduling** in [`show.rs`](../crates/donder-compiler/src/show.rs): ordered children in `Compiler::uses` by descending buffer demand so commutative mixes and fused multi-port operators always achieve minimum peak live frame buffers.

Conditions: Windows x64, Performance power mode, single compiler thread (`workers=1`, pinned via `pin_benchmark_thread`), release `compiler_search` Criterion harness (`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local media.

| Show | `checked_fresh` | `checked_unchanged` | `checked_incremental` | `uniform_64_frames` | `dense_60_frames` | Image bytes | Workspace bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 6.05 ms | 1.07 ms | 1.10 ms | 1.46 ms | 1.57 ms | 51,772 | 142,720 |
| Hero (`stanford_room`) | 10.74 ms | 601.6 µs | 597.7 µs | 262.6 µs | 93.4 µs | 26,516 | 24,876 |
| FE!N (`rydell_house`) | 47.82 ms | 17.05 ms | 17.27 ms | 71.70 ms | 72.91 ms | 1,309,484 | 1,182,468 |
| Diamond Mine (`rydell_house`) | 205.98 ms | 14.24 ms | 14.23 ms | 100.33 ms | 57.04 ms | 1,190,032 | 1,546,928 |
| Ding Dong (`rydell_house`) | 71.84 ms | 35.96 ms | 36.38 ms | 25.05 ms | 21.43 ms | 807,516 | 471,564 |
| Most Wonderful Time (`rydell_house`) | 161.76 ms | 32.78 ms | 32.82 ms | 75.70 ms | 51.83 ms | 856,956 | 1,189,436 |

Relative to the previous 2026-12-28 measurement (`a9e6b0fd`):
- **Hero (`stanford_room`)**: `checked_unchanged` `1.23 ms → 601.6 µs` (-51.1%, 2.04×), `checked_incremental` `1.21 ms → 597.7 µs` (-50.6%, 2.02×), `image_bytes` -604 B (`27,120 → 26,516`), `workspace_bytes` -3,608 B (-12.7%, `28,484 → 24,876`).
- **Diamond Mine (`rydell_house`)**: `checked_fresh` `216.35 → 205.98 ms` (-4.8%), `checked_unchanged` `16.40 → 14.24 ms` (-13.2%), `checked_incremental` `16.82 → 14.23 ms` (-15.4%), `dense_60_frames` `58.56 → 57.04 ms` (-2.6%), `image_bytes` -88 B, `workspace_bytes` -8 B.
- **Starter (`layer_test`), FE!N, Ding Dong, Most Wonderful Time**: exact `image_bytes` and `workspace_bytes` parity with `a9e6b0fd`.

## Compiler and playback, 2026-12-28 (in-e-graph affine & loop passes, stripped pre-e-sat normalization, `O(N)` `BlackWindow`)

Measured after moving remaining pre-e-sat IR optimizations into `donder-esat` and removing redundant pre-e-sat normalization:
- **In-e-graph affine distribution** in [`affine.rs`](../crates/donder-esat/src/affine.rs): moved maximal single-use linear float region discovery out of `donder-compiler/src/optimize/affine.rs` (deleted) to run directly on `Theory` across both original and stage-1 specialized roots with per-root usage counts.
- **In-e-graph loop tightening & single-iteration collapse** in [`loops.rs`](../crates/donder-esat/src/loops.rs), [`freeze.rs`](../crates/donder-compiler/src/ir/bind/freeze.rs), and [`search.rs`](../crates/donder-compiler/src/optimize/search.rs): moved `Fold` upper-bound tightening, strip-shared index marking, and `width <= 1` scalar fold collapse out of `donder-compiler/src/ir/bind/loops.rs` (deleted) into `donder-esat::loops::tighten_loops`, running before stage-1 specialization (exposing guards from collapsed loops), after specialization, and after `explore`, while keeping only closed bound/guard selector freezing in `ir/bind/freeze.rs`.
- **Expanded confluent `donder-esat` rules & stripped pre-e-sat `normalize`** in [`engine.rs`](../crates/donder-esat/src/engine.rs), [`normalize.rs`](../crates/donder-compiler/src/ir/normalize.rs), [`package.rs`](../crates/donder-compiler/src/ir/bind/package.rs), [`specialize.rs`](../crates/donder-compiler/src/compose/specialize.rs), [`candidates.rs`](../crates/donder-compiler/src/vm/candidates.rs), and [`show.rs`](../crates/donder-compiler/src/compose/show.rs): added `ValueOr`-over-`Choose`, full `Fold` identity/invariant collapse (including `Color`/`Int` `Min`/`Max`), curve/gradient `Choose` push-through, and native `NonEmptyFold`/`TermMeta::is_invariant_in` (eliminating `FoldInvariant`), routed operator `dark` fallback probing through `Database::probe_black_ports` (proving `dark = Some(BLACK)` for automated `HueShift`/`SoundCheck`), and removed redundant pre-e-sat `normalize(..., true)` calls and duplicated rules from `ir/normalize.rs`.
- **`O(N)` sliding-window black-strip tracking** in [`evaluation.rs`](../crates/donder-runtime/src/evaluation.rs): replaced per-strip `[start - radius .. start + chunk + radius]` rescanning with `BlackWindow` so per-strip `black_fill` and `black_ports` checks inspect each input pixel at most once per operator pass even for large bounded `read_radius` (such as `Grit`'s `tear_shift <= 256` inside `SoundCheck`).

Conditions: Windows x64, Performance power mode, single compiler thread (`workers=1`, pinned via `pin_benchmark_thread`), release `compiler_search` Criterion harness (`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local media.

| Show | `checked_fresh` | `checked_unchanged` | `checked_incremental` | `uniform_64_frames` | `dense_60_frames` | Image bytes | Workspace bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 5.65 ms | 1.11 ms | 1.09 ms | 1.41 ms | 1.47 ms | 51,772 | 142,720 |
| Hero (`stanford_room`) | 10.70 ms | 1.23 ms | 1.21 ms | 260.9 µs | 86.6 µs | 27,120 | 28,484 |
| FE!N (`rydell_house`) | 46.89 ms | 16.40 ms | 16.87 ms | 67.59 ms | 70.17 ms | 1,309,484 | 1,182,468 |
| Diamond Mine (`rydell_house`) | 216.35 ms | 16.40 ms | 16.82 ms | 100.59 ms | 58.56 ms | 1,190,120 | 1,546,936 |
| Ding Dong (`rydell_house`) | 70.07 ms | 34.43 ms | 34.33 ms | 23.52 ms | 20.44 ms | 807,516 | 471,564 |
| Most Wonderful Time (`rydell_house`) | 154.87 ms | 32.60 ms | 31.95 ms | 75.07 ms | 50.20 ms | 856,956 | 1,189,436 |

Relative to the previous 2026-12-28 measurement:
- **Hero (`stanford_room`)**: playback `469.9 → 260.9 µs` (-44.5% uniform) and `273.6 → 86.6 µs` (-68.4%, 3.16× faster dense), `image_bytes` -1,764 B, `checked_unchanged` / `checked_incremental` -14%.
- **Starter (`layer_test`)**: `image_bytes` -440 B, `workspace_bytes` -4,896 B, `checked_unchanged` / `checked_incremental` -11%.
- **Diamond Mine (`rydell_house`)**: `checked_unchanged` / `checked_incremental` `20.2 → 16.4 / 16.8 ms` (-18.8% / -16.9%), `image_bytes` -160 B, `workspace_bytes` -3,104 B, `uniform_64_frames` `102.2 → 100.6 ms` (-1.6%), `dense_60_frames` at parity (`58.6 ms` vs `58.3 ms`) with `BlackWindow` eliminating the `read_radius = 256` rescan cost.

## Compiler and playback, 2026-12-28 (unified `Signal` e-sat, in-e-graph stage-1 specialization, `oatlog` incremental indexes & reclamation)

Measured after adding:
- **Unified `Signal` + `Term` equality saturation** in [`engine.rs`](../crates/donder-esat/src/engine.rs) and [`compose/show.rs`](../crates/donder-compiler/src/compose/show.rs): imported the show's `Signal` DAG (`SigBlack`, `SigLayer`, `SigMix`, `SigOp`, `SigPort`) into `donder-esat`, added eager `META_DEFINED` / `META_NONNEG` lattice facts (`SigNonneg`) and scoped `SigParamVal` bindings so identity operators (`HueShift(x, 0)`, `Dim(x, 1)`, `Saturate(x, 0)`) collapse natively inside `oatlog`'s `canonicalize()`.
- **Pre-explore in-e-graph stage-1 conditional specialization** in [`engine.rs`](../crates/donder-esat/src/engine.rs) and [`search.rs`](../crates/donder-compiler/src/optimize/search.rs): added `spec_cands`/`spec_dep`/`spec_need`/`spec_eval` rulesets (strictly upward `dep` with exact `VecChild` edges, monotone `spec-val` join, and early `(clear ...)` reclamation before `spec_eval` and before `explore`) to specialize stage-4 color roots under stage-1 float controllers (`g == 0.0` / `g == 1.0`) directly inside `oatlog` while keeping whole-show `Term` e-sat unbatched (unlocking `SoundCheck` skipping `Grit` on ~85% of frames in `diamond_mine` and dark-clip/identity bypasses across shows).
- **`oatlog` memory, incremental secondary index, and phase-reclamation upgrades** (forked `oatlog`):
  - Eliminated the duplicate `by_ts` table copy across every relation (serving `iter_all`/`iter_since` directly from timestamp-ordered `all`).
  - Replaced `IndexedSortedList`'s full-clone-and-sort rebuilds with an append-only chained hash multi-map (`HashMap<Key, u32>` + `Vec<(Value, u32)>`) using per-index `synced_len` tracking for `O(Δ)` incremental appends on non-uproot ticks and `O(n)` single-pass rebuilds with zero `all.clone()` or sorting.
  - Added `UnionFind::min_uprooted` + per-table `max_sym_*_plus1` tracking to skip `retain()` in `O(1)` whenever only newly allocated IDs were uprooted.
  - Added `(clear <rel>+)` schedule actions and `Theory::release_<rel>()` to drop backing heap allocations of phase-scoped scratch relations (`spec_*`, `explore`, and `ranges`).
- **Target-extent reciprocal hoisting & affine collapse** in [`engine.rs`](../crates/donder-esat/src/engine.rs) and [`affine.rs`](../crates/donder-compiler/src/optimize/affine.rs): lifted reciprocal hoisting `(x / d -> x * (1 / d))` and `LinkKind::DivRight` to any lower-stage float divisor (cutting `fein` divisions by -86.5%).
- **Zero-cost runtime bypasses & per-port black skipping** in [`format.rs`](../crates/donder-runtime/src/format.rs), [`builder.rs`](../crates/donder-runtime/src/host/builder.rs), [`strip.rs`](../crates/donder-runtime/src/dsl/vm/strip.rs), and [`evaluation.rs`](../crates/donder-runtime/src/evaluation.rs): added build-time `PROGRAM_QUERY_BYPASS` + `Strip::probe_query` (skipping dark clips and pass-through operators before strip setup), per-port `node_black_ports` (`PortBlack::Black | PassThrough`), batched/cached `black_ports` probing (`Database::probe_black_ports`), and `NODE_MIX` black-input skipping / first-input `memcpy`.
- **Peak & retained compiler memory trimming** in [`database.rs`](../crates/donder-compiler/src/database.rs), [`compose/show.rs`](../crates/donder-compiler/src/compose/show.rs), and [`pipeline.rs`](../crates/donder-compiler/src/vm/pipeline.rs): `signal_state` is dropped right after `saturate()` before whole-show `Term` e-sat, and `Database::release_scratch()` drops scratch `oatlog` states while retaining memoized `selected`/`placed`/`arena`.

Conditions: Windows x64, Performance power mode, single compiler thread (`workers=1`, pinned via `pin_benchmark_thread`), release `compiler_search` Criterion harness (`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local media. Compiler-only peak (`Compiler::compile` excluding `checked(false)` clone), total peak, and retained compiler heap measured in release with a counting wrapper over `mimalloc`.

| Show | `checked_fresh` | `checked_unchanged` | `checked_incremental` | `uniform_64_frames` | `dense_60_frames` | Image bytes | Workspace bytes | Compile Peak / Total Peak / Retained MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 5.49 ms | 1.24 ms | 1.22 ms | 1.43 ms | 1.47 ms | 52,212 | 147,616 | 2.73 / 4.08 / 1.38 |
| Hero (`stanford_room`) | 10.22 ms | 1.44 ms | 1.40 ms | 469.9 µs | 273.6 µs | 28,884 | 27,844 | 3.06 / 3.13 / 2.24 |
| FE!N (`rydell_house`) | 47.40 ms | 16.86 ms | 17.07 ms | 67.03 ms | 68.43 ms | 1,309,484 | 1,182,128 | 27.47 / 40.68 / 7.26 |
| Diamond Mine (`rydell_house`) | 203.31 ms | 20.19 ms | 20.25 ms | 102.19 ms | 58.28 ms | 1,190,280 | 1,550,040 | 47.94 / 56.68 / 33.06 |
| Ding Dong (`rydell_house`) | 68.65 ms | 33.75 ms | 34.65 ms | 22.78 ms | 19.78 ms | 807,516 | 471,564 | 28.32 / 38.57 / 5.55 |
| Most Wonderful Time (`rydell_house`) | 145.03 ms | 32.22 ms | 31.50 ms | 76.72 ms | 47.95 ms | 856,996 | 1,189,308 | 40.73 / 54.35 / 16.20 |

Relative to the 2026-12-27 baseline:
- **Playback speed**: every show is ~11%–70% faster — `layer_test` -7% / -24%, `hero` -11% / -15%, `fein` -29% / -30% (`divisions` 3.70M → 498K, -86.5%), `ding_dong_2026` -36% / -40% (`signal_reads` 831K → 0, `workspace_bytes` -43.0% / -355 KB), `most_wonderful_time_2026` -15% / -28% (`signal_reads` 2.67M → 1,984, -99.93%, `lane_ops` -18.8%), and `diamond_mine` -53% (2.13×) / -70% (3.28×) (`lane_ops` 183.5M → 92.6M, `composed` 3.24M → 1.26M).
- **Compiler peak heap (unbatched)**: matches or beats the 2026-12-27 batched (`BATCH_SIZE = 8`) baseline across all 6 shows (`layer_test` 3.28 → 2.73 MiB, `hero` 3.06 → 3.06 MiB, `fein` 27.27 → 27.47 MiB, `most_wonderful_time_2026` 39.53 → 40.73 MiB, `diamond_mine` 48.52 → 47.94 MiB; total peak on `diamond_mine` dropped 70.58 → 56.68 MiB, -19.7%).
- **Compile speed**: recovered -17% on `fein` (57.10 → 47.40 ms) and -19% on `diamond_mine` (251.15 → 203.31 ms) relative to the initial unified `Signal`/in-e-graph-spec pass; incremental/unchanged compile remains faster than 2026-12-27 on `fein`, `ding_dong_2026`, and `most_wonderful_time_2026`.

## Compiler and playback, 2026-12-27 (oatlog eager analyses, dirty-table skipping, and bind memoization)

Measured after adding:
- **`oatlog` engine upgrades** (forked `oatlog`):
  - Per-table `last_modified: TimeStamp` tracking (exact even after subsumes/deletes), ruleset-level and per-branch dirty-table early skip, and per-branch lazy deferred secondary-index rebuilds.
  - Native eager `(analysis ...)` support (`UnarySymbolicFd` populated on insert and union inside `canonicalize()`, preserving semi-naive `new`/`by_ts`/`last_modified` tracking).
  - Native eager `(confluent ...)` rewrite hooks (settled inside `canonicalize()` before `update_finalize()` with zero Datalog joins or extra secondary indexes), `(ruleset <name> :confluent)` auto-settling rulesets with automatic `:subsume`, and `:commutative` canonical constructor ordering.
- **Eager `TermMeta` analysis, confluent simplification & search tuning** in [`engine.rs`](../crates/donder-esat/src/engine.rs), [`bounds.rs`](../crates/donder-esat/src/bounds.rs), [`search.rs`](../crates/donder-compiler/src/optimize/search.rs), and [`dag_extract.rs`](../crates/donder-compiler/src/optimize/dag_extract.rs):
  - Replaced 13 Datalog tables (`ty`, `min-stage`, `bounds`, `FloatLiteral`, `FloatTerm`, `ColorTerm`, `RealTerm`, `Numeric`, `Scalar`, `param-*`) and the `types` ruleset with a single eager `(analysis term-meta ...)` (`TermMeta` including `const_datum`) plus `SearchInterner` parameter metadata, and removed `$none` sentinel rows from `under`/`Compute`.
  - Replaced the 42-rule `simplify` Datalog ruleset with eager `(confluent Term :analysis term-meta ...)` single-pass Rust hooks (covering constant folding, identities, annihilators, integer bounds clamps, range-decided comparisons, and point-interval folding) plus 11 structural 2-level rules in `(ruleset simplify :confluent)`. On `diamond_mine`, eager confluent mid-search simplification further cut bytecode by `-3,584 B` (`1,181,908` → `1,178,324 B`), `lane_ops` by `-2,865` (`filter_lanes` `-43,040`), peak heap `48.52 → 48.28 MiB`, and fresh allocations `408.5k → 403.8k` (`-4.4 MiB` total allocated) with bit-exact RGB8 output (`max_delta = 0`) across all 6 shows.
  - Added cycle guards on `Product` and `StageShift` explore rules, constrained float `Product` reassociation to lower-stage constants, and lowered `BATCH_SIZE` from `32` to `8`.
- **In-e-graph culling, stencils & shared confluent helpers** in [`confluent.rs`](../crates/donder-esat/src/confluent.rs), [`engine.rs`](../crates/donder-esat/src/engine.rs), [`cull.rs`](../crates/donder-compiler/src/optimize/cull.rs), [`dag_extract.rs`](../crates/donder-compiler/src/optimize/dag_extract.rs), and [`search.rs`](../crates/donder-compiler/src/optimize/search.rs):
  - Consolidated confluent algebraic/comparison/point-interval simplifications into `donder_esat::confluent`, shared between `donder-esat`'s eager `(confluent ...)` hooks and `ir::normalize`.
  - Moved neighborhood stencil recognition (`Op::Tap`), vanishing-tail support guards (`find_tails` + exact 16-hypothesis `safe_when`), strip-extent guards (`may_pass`/`endpoints` -> `GuardedFold`), and prefix-packed fold compaction (`PackedFold`) into the equality-saturation loop with multi-witness DAG extraction (`[guarded?, base, packed?]`), deleting `ir/strip.rs` and `ir/bind/stencil.rs`.
  - Verified bit-exact RGB8 output (`changed=0, max_delta=0`) and identical `image_bytes`, `workspace_bytes`, `lane_ops`, and `signal_reads` across all 6 shows, with slightly fewer allocations on `diamond_mine` (`403.8k → 398.4k`, `-0.6 MiB`) and `ding_dong_2026` (`272.0k → 270.5k`).
- **`import_bind` & `package_effect` memoization** in [`bind/mod.rs`](../crates/donder-compiler/src/ir/bind/mod.rs), [`bind/freeze.rs`](../crates/donder-compiler/src/ir/bind/freeze.rs), [`bind/package.rs`](../crates/donder-compiler/src/ir/bind/package.rs), [`database.rs`](../crates/donder-compiler/src/database.rs), [`ir/mod.rs`](../crates/donder-compiler/src/ir/mod.rs), [`ir/normalize.rs`](../crates/donder-compiler/src/ir/normalize.rs), and [`show.rs`](../crates/donder-compiler/src/show.rs):
  - Whole-call `package_effect` memoization (`CachedEffectCall`) with `Arc<[Constant]>` shared argument packs, zero-allocation `Equivalent`-based lookups for `intern_env_interface`, `inst_norm`, `freeze_step`, and `package_proj`, `Arc<CapturePlan>` sharing, and skipping `drivers` allocation when `automation.is_empty()`.

Conditions: Windows x64, single compiler thread (`workers=1`, pinned via `pin_benchmark_thread`), release `compiler_search` Criterion harness (`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local media. Peak heap and allocation counts measured in release with a counting wrapper over `mimalloc`.

| Show | `checked_fresh` | `checked_unchanged` | `checked_incremental` | `uniform_64_frames` | `dense_60_frames` | Image bytes | Workspace bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 4.90 ms | 1.24 ms | 1.24 ms | 1.54 ms | 1.94 ms | 52,188 | 147,612 |
| Hero (`stanford_room`) | 8.59 ms | 1.13 ms | 1.10 ms | 526.9 µs | 321.9 µs | 28,760 | 27,844 |
| FE!N (`rydell_house`) | 41.45 ms | 17.70 ms | 18.41 ms | 93.88 ms | 97.08 ms | 1,307,772 | 1,182,128 |
| Diamond Mine (`rydell_house`) | 151.42 ms | 18.52 ms | 18.95 ms | 217.34 ms | 191.13 ms | 1,181,908 | 1,544,864 |
| Ding Dong (`rydell_house`) | 70.37 ms | 36.20 ms | 36.51 ms | 35.75 ms | 33.23 ms | 807,336 | 826,856 |
| Most Wonderful Time (`rydell_house`) | 133.11 ms | 33.58 ms | 33.67 ms | 89.97 ms | 66.76 ms | 856,468 | 1,189,308 |

Relative to the pre-pass baseline (same-session pinned release profile and `work-trace` over 64 frames; exact `lane_ops` parity on all 6 shows):
- **Starter (`layer_test`)**: `checked_fresh` 6.2 ms → 4.90 ms (-21%), `checked_unchanged` 1.5 ms → 1.24 ms (-17%), peak heap 3.7 → 3.28 MiB.
- **Hero (`stanford_room`)**: `checked_fresh` 9.6 ms → 8.59 ms (-11%), `checked_unchanged` 2.3 ms → 1.13 ms (-51%), peak heap 5.2 → 3.06 MiB (-41%).
- **FE!N (`rydell_house`)**: `checked_fresh` 52.0 ms → 41.45 ms (-20%), `checked_unchanged` 25.5 ms → 17.70 ms (-31%), peak heap 29.9 → 27.27 MiB, `workspace_bytes` -1,876 B.
- **Diamond Mine (`rydell_house`)**: `checked_fresh` 194.7 ms → 151.42 ms (-22%), `checked_unchanged` 25.7 ms → 18.52 ms (-28%), peak heap 54.7 → 48.52 MiB (-11%).
- **Ding Dong (`rydell_house`)**: `checked_fresh` 121.2 ms → 70.37 ms (-42%, 1.72×), `checked_unchanged` 106.5 ms → 36.20 ms (-66%, 2.94×), fresh allocations 651k (277 MiB) → 272k (130.9 MiB, -58% allocs / -53% bytes).
- **Most Wonderful Time (`rydell_house`)**: `checked_fresh` 169.5 ms → 133.11 ms (-21%), `checked_unchanged` 105.9 ms → 33.58 ms (-68%, 3.15×), fresh allocations 717k (293 MiB) → 487k (200.9 MiB, -32% allocs / -31% bytes), peak heap 43.6 → 39.53 MiB.

## Compiler and playback, 2026-12-26 (e-sat spatial culling, stencils, and sparse operators)

Measured after adding:
- **E-sat spatial & algebraic rewrites** in [`engine.rs`](../crates/donder-esat/src/engine.rs), [`bounds.rs`](../crates/donder-esat/src/bounds.rs), [`search.rs`](../crates/donder-compiler/src/optimize/search.rs), and [`strip.rs`](../crates/donder-compiler/src/ir/strip.rs):
  - `sqrt(u) <op> r -> u <op> r * r` order-comparison squaring, unary negation distribution `(-a) * b -> -(a * b)`, relaxed `sqrt(x) * sqrt(x) -> x` (nonnegative only), and `Band::hsv` nonnegative color bounds.
  - Pure boolean ring-to-squared-disk rewrites `abs(sqrt(u) - c) <=/< w -> (u <=/< (c + w)^2) && (u >=/> (c - w)^2)` (eliminating `sqrt`/`abs`/`subtract` and exposing `I::Disk`).
  - Swapped-coordinate symmetry and 2D box-to-disk outer bounds on `Sum`/`Min`/`Max`/`First`/`Last` folds (unlocking `I::Disk` for `Snowflakes`).
  - Unconditional `Choose(c, a, #000000)` lifting out of `Sum`/`Max` folds into fold filters, descending `smoothstep(r, 0, d)` / `exp(-d^2 * k)` tail extraction, and `NonEmptyFold` loop-invariant divisor factoring out of `Sum` folds (unlocking `I::Stencil` for `Blur`).
  - Stencil & disk fusion credits in e-sat DAG extraction, `Type::Color` field tabulation in [`fields.rs`](../crates/donder-compiler/src/vm/fields.rs), and proportional acceleration credit in [`Choice::simple_score`](../crates/donder-compiler/src/vm/function.rs).
- **Trailing-filter & early-exit `I::Disk`** in [`spatial.rs`](../crates/donder-compiler/src/vm/spatial.rs), [`schedule.rs`](../crates/donder-compiler/src/vm/schedule.rs), [`structured.rs`](../crates/donder-compiler/src/vm/fold/structured.rs), [`infer.rs`](../crates/donder-compiler/src/vm/cost/infer.rs), and [`strip.rs`](../crates/donder-runtime/src/dsl/vm/strip.rs): supports `First`/`Last` reductions, compound `disk_test && trailing_filter` predicates, unconsuming field lookups needed by `I::Disk`, and sinking non-disk-input loop ops behind `I::Disk`.
- **Bounded neighborhood sparsity, fast stencils, scan dark-chunk skipping, and 32-bit `exp()`** in [`emit.rs`](../crates/donder-compiler/src/vm/emit.rs), [`evaluation.rs`](../crates/donder-runtime/src/evaluation.rs), [`strip.rs`](../crates/donder-runtime/src/dsl/vm/strip.rs), [`scan.rs`](../crates/donder-runtime/src/scan.rs), and [`sampling.rs`](../crates/donder-language/src/sampling.rs): 12-bit `read_radius` (`0..=4094`) in `format::Program::flags` enables neighborhood black-strip skipping for shifted reads and stencils (`Grit`, `Blur`, box/exp blurs); register-accumulated, lit-span-clamped bit-exact `I::Stencil` fast path; dark-chunk skipping in `scan_frame` (`Bloom`/`Trail`); and branch-free 32-bit `< 1 ULP` polynomial `exp()`.

Conditions: Windows x64, release build, same-session comparison against pre-pass baseline (`869b3508`) with pixel-equivalence verified across all 30 workloads (`max_diff <= 1` in 8-bit RGB, 27/30 bit-exact `max_diff == 0`). Starter effects and naive particle scripts ran on 32×32 (1,024 px, 24 frames); operators ran on 64×32 (2,048 px, 25% lit / 75% dark, 24 frames).

| Workload | Before (µs/frame) | After (µs/frame) | Speedup | Lane ops / notes |
| --- | ---: | ---: | ---: | --- |
| `Blur` (`radius = 12`) | 476.2 | 63.8 | 7.46× | 10,531k → 470k lops (22.4×), `I::Stencil` + `read_radius` |
| Naive exponential blur (`-24..=24`) | 387.7 | 84.9 | 4.57× | Fast `I::Stencil` + `read_radius` |
| Naive ring particles (64×) | 469.0 | 118.0 | 3.97× | 14,303k → 4,936k lops, trailing-filter `I::Disk`, no `sqrt` |
| Naive smoothstep particles (80×) | 402.5 | 101.5 | 3.97× | 17,769k → 6,273k lops, 98.96% pairs culled via `I::Disk` |
| Naive box blur (`-16..=16`) | 261.7 | 68.5 | 3.82× | Fast `I::Stencil` + `read_radius` |
| Naive disk particles (80×) | 337.4 | 109.7 | 3.08× | 13,929k → 8,076k lops, 98.97% pairs culled via `I::Disk` |
| `Snowflakes` (starter) | 108.0 | 47.1 | 2.29× | 4,140k → 1,399k lops, 99.90% pairs culled via `I::Disk` |
| `Grit` (`tear = 0.3, tear_shift = 8`) | 71.0 | 40.1 | 1.77× | 1,656k → 914k lops via `read_radius = 8` |
| `Wave` (starter) | 24.6 | 14.6 | 1.68× | Real-arithmetic simplification |
| `Grit` (`tear = 0.0`) | 48.2 | 32.3 | 1.49× | 1,204k → 688k lops |
| `Bloom` (starter) | 151.3 | 109.0 | 1.39× | 958k → 713k lops via `scan_frame` dark-chunk skipping |
| `Meteors` / `Fireworks` (starter) | 110.1 / 43.0 | 85.7 / 34.9 | 1.28× / 1.23× | Host `sqrt` & algebraic cleanup |

## Compiler and playback, 2026-12-26

Measured after adding:
- **Per-strip black skipping** in [`donder-runtime`](../crates/donder-runtime/src/evaluation.rs) (`PROGRAM_LOCAL_READS` flag in [`format.rs`](../crates/donder-runtime/src/format.rs), set in [`host/builder.rs`](../crates/donder-runtime/src/host/builder.rs)): operators whose signal reads are all `SignalPixel::Current` (no scans or stencils) and whose all-black output is a compiler-proven constant fill all-black strips directly without invoking `fill_run`/`fill_strip`/`strip.run`.
- **VM-primitive-aware DAG extraction & top-level `ScaledSum`** in [`dag_extract.rs`](../crates/donder-compiler/src/optimize/dag_extract.rs), [`registers.rs`](../crates/donder-compiler/src/vm/registers.rs), [`strip.rs`](../crates/donder-runtime/src/dsl/vm/strip.rs), and [`engine.rs`](../crates/donder-esat/src/engine.rs): unlocked `Kernel::ScaledSum` (`I::Pair`) for all per-pixel float expressions, added a scalar-offset `map1` fast path in `I::Pair`, added a guarded scalar-divisor reciprocal fast path (`d.is_finite() && d.abs() >= f32::MIN_POSITIVE`) in `FloatBinary::Divide` and `FloatTable::Divide`, unified SSOT op/stage weights (`donder-esat`) with per-root fusion-credited DAG extraction (`Pair`/`square_distance`, `ScaledSum`, `Gradient`, `Recolor`, broadcast `Mix`), extended `collect_affine_candidates` to distribute `(x ± a) * k` with finite scales/offsets, dropped the redundant `is-finite` guard on `away_from_zero` float reciprocal hoisting, and added RGB-space HSV identity/intensity/desaturation rewrites.

Conditions: Windows x64, single compiler thread (`workers=1`, pinned via
`pin_benchmark_thread`), release `compiler_search` Criterion harness
(`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local
media. `work-trace` profiler metrics (`lane_ops`, estimated ESP32 cycles)
measured over 64 evenly spread frames in release.

| Show | `checked_fresh` | `uniform_64_frames` | `dense_60_frames` | Image bytes | Workspace bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 7.27 ms | 1.47 ms | 1.87 ms | 52,188 | 147,612 |
| Hero (`stanford_room`) | 11.17 ms | 503.9 µs | 307.3 µs | 28,808 | 27,844 |
| FE!N (`rydell_house`) | 56.67 ms | 91.04 ms | 92.94 ms | 1,307,772 | 1,184,004 |
| Diamond Mine (`rydell_house`) | 234.64 ms | 204.08 ms | 181.99 ms | 1,178,316 | 1,544,864 |
| Ding Dong (`rydell_house`) | 117.25 ms | 34.39 ms | 31.79 ms | 807,336 | 826,856 |

Relative to the 2026-12-25 `oatlog` baseline:
- **Starter (`layer_test`)**: `uniform_64_frames` 1.62 ms → 1.47 ms (-9.4%), `dense_60_frames` 2.06 ms → 1.87 ms (-9.3%).
- **Hero (`stanford_room`)**: `uniform_64_frames` 532.9 µs → 503.9 µs (-5.4%), `dense_60_frames` 338.6 µs → 307.3 µs (-9.3%).
- **FE!N (`rydell_house`)**: `uniform_64_frames` 100.2 ms → 91.0 ms (-9.1%), `dense_60_frames` 104.6 ms → 92.9 ms (-11.1%), `lane_ops` 85.2M → 73.7M (-13.5%).
- **Diamond Mine (`rydell_house`)**: `uniform_64_frames` 222.4 ms → 204.1 ms (-8.2%), `dense_60_frames` 195.3 ms → 182.0 ms (-6.8%), `lane_ops` 175.1M → 159.4M (-9.0%), `image_bytes` -8,144 B.
- **Ding Dong (`rydell_house`)**: `work-trace` strips 36,231 → 21,027 (-42%), `Recolor` dispatches 28,096 → 12,892 (-54%), `uniform_64_frames` 34.39 ms, `dense_60_frames` 31.79 ms.

## Compiler and playback, 2026-12-25

Measured after replacing runtime-interpreted `egglog 3.0` completely with
AOT-compiled [`oatlog`](../crates/donder-esat/src/engine.rs)
for per-body equality saturation (`extern-sort` `Copy` lattice values,
named rulesets with semi-naive timestamp watermarks, native `:subsume`,
per-ruleset lazy secondary index rebuilds, and static constant seeding)
and a pure-Rust hash-consed whole-show DAG and congruence closure in
[`show.rs`](../crates/donder-compiler/src/show.rs), on top of the
hash-consed [`ir::Arena`](../crates/donder-compiler/src/ir/mod.rs)
with immediate effect-clip packaging, cached plain-bind/capture plans,
lazy `NormalizeCtx` materialization, and stack-computed curve/gradient
coefficients.

Conditions: Windows x64, single compiler thread (`workers=1`, pinned via
`pin_benchmark_thread`), release `compiler_search` Criterion harness
(`--sample-size 10 --warm-up-time 1 --measurement-time 2`), without local
media. `checked_*` isolates `Compiler::compile` on a fresh `CheckedShow`
per iteration (including dropping the `PreparedShow`).

| Show | `checked_fresh` | `checked_unchanged` | `checked_incremental` | Image bytes | Workspace bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 5.81 ms | 1.59 ms | 1.59 ms | 52,204 | 147,612 |
| Hero (`stanford_room`) | 10.04 ms | 2.47 ms | 2.55 ms | 28,824 | 27,808 |
| FE!N (`rydell_house`) | 51.68 ms | 25.98 ms | 26.46 ms | 1,309,300 | 1,182,992 |
| Diamond Mine (`rydell_house`) | 180.20 ms | 26.89 ms | 26.97 ms | 1,190,856 | 1,544,884 |
| Ding Dong (`rydell_house`) | 123.06 ms | 111.76 ms | 110.87 ms | 807,400 | 826,856 |
| Most Wonderful Time (`rydell_house`) | 162.44 ms | 111.40 ms | 109.71 ms | 856,604 | 1,189,304 |

Relative to the previous `egglog 3.0` build (25.6 ms Starter, 25.4 ms
Hero, 162.2 ms FE!N, 329.5 ms Diamond Mine; and historical `main`
250.8 ms Ding Dong, 471.2 ms Most Wonderful Time), fresh compile time
improved by 4.4× on Starter, 2.5× on Hero, 3.1× on FE!N, 1.83× on
Diamond Mine, 2.04× on Ding Dong, and 2.90× on Most Wonderful Time.
Relative to the pre-egglog `additive` (`egg`) baseline on all four
Rydell House shows (129.4 ms FE!N, 191.3 ms Diamond Mine, 188.1 ms Ding
Dong, 346.0 ms Most Wonderful Time), AOT `oatlog` is 1.06×–2.50× faster
on fresh compilation while running full relational e-saturation on one
thread.

A separate release run counted allocation and reallocation requests via
a counting wrapper around `mimalloc::MiMalloc` (same methodology as
[Compiler allocations](#compiler-allocations) below). Peak is maximum
additional live payload during first compilation, in MiB above the
loaded project.

| Show | Requests, thousands | Peak MiB | Compiler retained MiB | After drop MiB |
| --- | ---: | ---: | ---: | ---: |
| Starter (`layer_test`) | 22.6 | 4.06 | 1.36 | 0.01 |
| Hero (`stanford_room`) | 35.3 | 3.75 | 2.18 | 0.01 |
| FE!N (`rydell_house`) | 180.1 | 38.24 | 4.40 | 0.03 |
| Diamond Mine (`rydell_house`) | 391.9 | 51.33 | 28.15 | 0.08 |
| Ding Dong (`rydell_house`) | 683.7 | 37.33 | 3.56 | 0.01 |
| Most Wonderful Time (`rydell_house`) | 745.3 | 48.95 | 12.54 | 0.01 |

Compared to the pre-egglog `additive` baseline (34k–2,881k requests),
first compilation now issues 34%–83% fewer allocation requests on every
show (5.7× fewer on FE!N, 3.6× fewer on Diamond Mine, 2.3× fewer on Ding
Dong, 3.9× fewer on Most Wonderful Time), beats `additive`'s peak heap
on FE!N (38.2 vs 38.4 MiB), Ding Dong (37.3 vs 45.0 MiB), and Most
Wonderful Time (49.0 vs 58.9 MiB), and drops to 0.01–0.08 MiB after
dropping `Compiler` (versus 19.9 MiB permanently retained by `egglog`).

## Compiler and playback, 2026-12-24

These historical measurements predate the [single-threaded native IR
pipeline](effect_compiler.md#ir). They describe an intermediate design
with worker pools and separate binding and template caches. They do
not measure the compiler described in the current guide.

All three measured compilers ran with **one compiler worker**. Each
timing or storage cell reads **additive / main / native terms**.
Additive is `cc65e299` (`egg` with real arithmetic), main is `72dea5a5` (the
merged egglog compiler), and native terms denotes the intermediate build.
We linked one [Criterion harness](testing.md#compiler-and-playback-comparisons)
to each revision's release library. All three used the examples at `72dea5a5`,
without local media. Project checks reported 0, 4 and 205 nonblocking
diagnostics in Starter, Stanford Room and Rydell House respectively.
All runs used Windows x64, Core i9-13980HX, Rust 1.99.1, mimalloc 0.1.52
and one compiler thread pinned to logical CPU 2. The harness created a
one-thread Rayon pool. The additive optimizer runs serially.

A separate Windows CPU check over 12 fresh Diamond Mine compiles attributed
all process CPU time to the caller in each one-worker build. With four
workers on native terms the caller accounted for 28%. That build
could distribute independent applications and bodies across workers.

Each of three passes rotated compiler order and started a new process
per compiler and show. Times in milliseconds are medians of three
first-use observations or three Criterion `--quick` central estimates.
Small differences can fall within the variation between runs.

### First use

Launch estimates process and Criterion startup from the time to the first
setup report less the reported setup time. It includes scheduling and pipe
latency. Setup covers pinning, loading, checking, sequence lookup and pool
creation. Project I/O uses its normal global pool. The first compile covers
selection, lazy initialization and compilation in the dedicated pool.

| Show | Launch | Setup | First compile |
| --- | ---: | ---: | ---: |
| Starter | 32.4 / 37.4 / 47.4 | 37.3 / 35.3 / 37.7 | 205.1 / 34.3 / 34.1 |
| Hero | 34.9 / 24.8 / 32.9 | 30.7 / 27.7 / 29.1 | 207.2 / 42.2 / 35.5 |
| Diamond Mine | 46.9 / 42.7 / 41.1 | 12464.3 / 12585.1 / 12082.4 | 409.3 / 329.2 / 196.9 |
| Most Wonderful Time | 51.0 / 47.6 / 38.0 | 12756.2 / 13203.9 / 12840.7 | 565.1 / 510.9 / 161.0 |
| Ding Dong | 50.4 / 49.2 / 49.9 | 12343.8 / 12516.3 / 12537.3 | 403.4 / 277.4 / 107.0 |
| FE!N | 39.8 / 44.8 / 54.2 | 12557.6 / 12290.7 / 12452.2 | 347.0 / 204.9 / 96.1 |

First-use costs varied across launches. The three additive Diamond Mine
compiles took 409.3, 1,049.7 and 401.9 ms, for a median of 409.3 ms.

The additive implementation uses `quanta` for its search clock. Calling
`quanta::Instant::now()` once before compiling in three separate diagnostic
processes took 200.01 ms each. The subsequent first compile took 4.77–5.08 ms
on Starter and 7.58 ms on Hero. The comparison above leaves that clock
initialization and egglog's first-use costs in the respective measurements.

### Compilation after initialization

Fresh creates an empty `Compiler`. Only process state such as compiled
rules and answers to operator shape queries can persist. Unchanged reuses
a `Compiler` with the original show. Edit alternates the original with a
version that shortens the first eligible fixed clip by 1 ms, validating
the edited show. All three include selection and exclude project loading.

| Show | Fresh | Unchanged | Edit |
| --- | ---: | ---: | ---: |
| Starter | 3.90 / 12.4 / 5.20 | 1.89 / 2.18 / 2.18 | 2.25 / 3.69 / 2.85 |
| Hero | 6.42 / 18.1 / 6.31 | 1.15 / 1.61 / 1.59 | 1.22 / 1.68 / 1.63 |
| Diamond Mine | 209.6 / 315.9 / 165.7 | 29.5 / 28.4 / 26.8 | 27.4 / 29.5 / 27.1 |
| Most Wonderful Time | 356.8 / 487.8 / 128.4 | 78.8 / 73.5 / 58.8 | 77.9 / 74.5 / 60.5 |
| Ding Dong | 197.7 / 265.3 / 77.7 | 72.2 / 66.1 / 54.8 | 71.6 / 66.9 / 54.7 |
| FE!N | 143.2 / 182.7 / 70.5 | 40.5 / 39.5 / 36.0 | 41.1 / 38.8 / 37.1 |

Here Criterion prepares one checked input per sample outside the timer,
isolating `Compiler::compile` with the same cache conditions. Both sets of
measurements include dropping the resulting program.

| Show | Fresh | Unchanged | Edit |
| --- | ---: | ---: | ---: |
| Starter | 3.11 / 11.6 / 4.51 | 1.14 / 1.42 / 1.38 | 1.49 / 2.89 / 2.02 |
| Hero | 6.34 / 18.6 / 6.38 | 1.11 / 1.56 / 1.52 | 1.17 / 1.63 / 1.59 |
| Diamond Mine | 191.3 / 298.7 / 160.5 | 17.6 / 18.4 / 17.8 | 17.5 / 18.8 / 17.0 |
| Most Wonderful Time | 346.0 / 471.2 / 115.8 | 65.9 / 60.5 / 46.6 | 65.7 / 59.6 / 44.7 |
| Ding Dong | 188.1 / 250.8 / 68.0 | 59.8 / 54.5 / 43.1 | 62.8 / 54.7 / 44.9 |
| FE!N | 129.4 / 170.0 / 56.5 | 27.3 / 25.3 / 21.3 | 26.2 / 25.3 / 23.7 |

Fresh compilation including selection took 48–74% less time than main.
The four Rydell House shows took 21–64% less time than additive. Hero
was effectively tied. Its three fresh estimates spanned 6.29–6.49 ms for
additive and 6.30–6.48 ms for native terms. Starter was consistently
slower than additive at 5.16–5.24 ms versus 3.89–3.95 ms.

On the two small shows, both unchanged and edited builds still cost more
than additive. The edit added 0.60 ms on Starter and 0.41 ms on Hero
relative to additive. Diamond Mine edits took about the same time.
Edits on the other three house shows took 10–24% less time than additive.

### Search cost

In the measured native-terms build a batch shared the rule engine
across independent bodies. Each round matched classes, derived
guard facts and constructed normalized alternatives. All three
revisions allow up to 20 rounds, 64 explicit unions and a growth threshold
of 512 new terms per body. Main charged speculative terms when they were
built. The intermediate build charged a term when it entered equality search.
The specialization width of eight, demand budget and four-fusion limit
are unchanged.
See [implementation selection](effect_compiler.md#bounded-equality-saturation).

These are separate instrumented one-worker runs. The two counts in each
cell are main / native terms. A body is a scoped search, including any
candidate prepared before admission. A batch is one solver invocation.

| Show | Bodies | Explicit unions | Batches |
| --- | ---: | ---: | ---: |
| Starter | 19 / 21 | 26 / 30 | 19 / 1 |
| Hero | 29 / 29 | 18 / 18 | 29 / 1 |
| Diamond Mine | 224 / 224 | 315 / 315 | 224 / 8 |
| Most Wonderful Time | 98 / 98 | 73 / 73 | 98 / 4 |
| Ding Dong | 74 / 74 | 53 / 53 | 74 / 4 |
| FE!N | 54 / 54 | 23 / 24 | 54 / 2 |

The profile separates the cost of optimizing bodies from the cost of
binding calls. Body time sums scoped search, additive extraction,
preparing the selected terms and generating VM schedules. Binding covers
the substitution of checked arguments and automation. Each entry is a
median over three fresh compiles in ms, in additive / main / native order.
These timers add overhead. Use the Criterion results for end-to-end speed.

| Show | Bodies through VM scheduling | Binding |
| --- | ---: | ---: |
| Starter | 0.91 / 8.96 / 1.92 | 0.20 / 0.24 / 0.22 |
| Hero | 1.65 / 12.1 / 2.73 | 1.19 / 1.48 / 0.54 |
| Diamond Mine | 29.1 / 122.7 / 55.9 | 93.2 / 108.1 / 50.6 |

Optimizing and scheduling bodies still takes longer than with additive.
Starter has only nine calls to bind. Diamond Mine has 432. Calls with
matching control observations and resource shapes share substitutions
while keeping their own arguments. On Diamond Mine those savings exceed
the extra time spent optimizing bodies.

Of Diamond Mine's 45.7 ms in scoped search and extraction, 12.1 ms went to
publishing terms and accepting unions, 12.6 ms to deriving guard and
shape facts, 9.8 ms to the main rules and 3.1 ms to choosing witnesses.

### Compiler allocations

A separate run counted allocation and reallocation requests at Rust's
global allocator. Peak is the maximum additional live payload during
first compilation, in MiB above the loaded project. These counters
exclude allocator overhead and process memory outside that allocator.
The speed measurements use uninstrumented binaries.

| Show | Requests, thousands | Peak MiB |
| --- | ---: | ---: |
| Starter | 34 / 479 / 497 | 3.3 / 11.1 / 12.8 |
| Hero | 69 / 555 / 542 | 1.8 / 10.0 / 12.0 |
| Diamond Mine | 1,392 / 2,548 / 1,514 | 46.2 / 56.5 / 55.7 |
| Most Wonderful Time | 2,881 / 3,566 / 1,418 | 58.9 / 60.1 / 56.3 |
| Ding Dong | 1,582 / 2,058 / 1,046 | 45.0 / 46.6 / 41.6 |
| FE!N | 1,031 / 1,414 / 865 | 38.4 / 45.9 / 45.1 |

On the four house shows, first compilation made 39–60% fewer allocation
requests than main. Starter and Hero paid for a larger rule database.
Their peaks exceeded main by 1.7–2.0 MiB and additive by 9.5–10.2 MiB.

Over 544 alternating edits of Most Wonderful Time, additional live
storage measured 26.7 MiB at each checkpoint from edit 16 through 384,
22.3 MiB at edit 511 and 29.4 MiB at edit 544. Dropping the compiler
left 19.9 MiB in the process, including compiled rules and worker-local
tables. The images also remained stable throughout 1,088 alternating
edits each of Starter and Hero.

### Playback and target storage

Each case restarts the same prepared show. Spread samples 64 frame indices
throughout the show. Consecutive samples 60 frames at the midpoint, or from
frame 8,420 for Starter. These are total host evaluation times for the
frame set. They exclude output transport and do not measure ESP32 deadlines.

| Show | Spread | Consecutive |
| --- | ---: | ---: |
| Starter | 1.44 / 1.45 / 1.49 | 1.82 / 1.89 / 1.92 |
| Hero | 0.479 / 0.477 / 0.477 | 0.290 / 0.294 / 0.290 |
| Diamond Mine | 208.2 / 208.0 / 203.8 | 180.6 / 182.8 / 179.2 |
| Most Wonderful Time | 88.5 / 86.5 / 86.4 | 62.6 / 61.2 / 63.1 |
| Ding Dong | 37.4 / 38.2 / 37.5 | 33.9 / 35.4 / 34.3 |
| FE!N | 89.0 / 89.1 / 92.8 | 91.6 / 93.6 / 92.6 |

Image is the encoded program in bytes. Workspace is the VM's required
playback memory in bytes. Each compiler applies its target constraints
before encoding. The six native-term programs matched main byte for byte.

| Show | Image | Workspace |
| --- | ---: | ---: |
| Starter | 51,716 / 51,716 / 51,716 | 142,720 / 142,720 / 142,720 |
| Hero | 27,128 / 27,128 / 27,128 | 27,972 / 27,972 / 27,972 |
| Diamond Mine | 1,196,376 / 1,196,472 / 1,196,472 | 1,543,996 / 1,543,996 / 1,543,996 |
| Most Wonderful Time | 854,840 / 854,840 / 854,840 | 1,188,796 / 1,188,796 / 1,188,796 |
| Ding Dong | 805,876 / 805,876 / 805,876 | 826,856 / 826,856 / 826,856 |
| FE!N | 1,309,076 / 1,309,108 / 1,309,108 | 1,182,472 / 1,182,476 / 1,182,476 |

### Whole-show correctness

The six workloads agreed with additive across 46,882,053 sampled RGB8
channels, including frames 14,510 through 14,526 of Most Wonderful Time.
In a separate check, edited images matched main on all six workloads.
Repeating, undoing and redoing each edit produced the same bytes as fresh
compilation on both one and four workers.

To check failure reporting, we replaced each of Grit, Dim and HueMap in
a temporary copy of Hero with an operator that reads a table indexed by
pixel. Main and the intermediate compiler admitted 16 entries, produced the
same image sizes and rejected 200 entries with the correct operator
name and 128-entry limit.

We also compiled all 217 checked-in sequences in Starter, Stanford Room
and Rydell House, covering 2,528,688 frames. Each native-term image was
identical across a debug build, a fresh release compiler with one worker
and a reused release compiler with four workers. Disabling reuse of bound
forms and their projections and starting every solver batch from an empty
schema also reproduced every image. For each baseline we compared all
frames of every different image with the same VM, including fixture
identities, pixel counts, timing and RGB8 values.

Against main, 215 images were identical. Of 2,762,155,458 channels across
the other 31,098 frames, nine changed by one level. Eight were in
Dangerzone and one in We Are Charlie Kirk. Only Dangerzone's image grew
(336 bytes). No sequence changed its workspace requirement. The scoped
rules now also match a nested scalar product when the inner product is
the right operand. Removing just this match in an isolated diagnostic
restored the original choices in both shows.

Against additive, 175 images were identical. The other 42 covered 493,394
frames and 43,823,748,474 channels. Of 15,450 changed channels, eight
differed by more than one level. All eight also occur
in main. VM traces located them at rounding boundaries in two effects.

- Diamond Mine had three changes of up to 25 levels. At frames 5,135,
  11,352 and 14,305, [Grit](../examples/rydell_house/operators/standard.donder)
  rounded to adjacent steps. The first pair was 0.49999285 and 0.50000113.
- Rainbow Glass had five changes of up to 75 levels. At frames 794,
  1,099 and 1,101, [Vault](../examples/rydell_house/effects/prism.donder)
  chose adjacent sectors or wrapped around the color wheel. A phase of
  1.0 versus 0.9999999 crossed the wrap boundary.

These results are consistent with the compiler's [real arithmetic
assumptions](effect_compiler.md#ir).

## Checked surface and compiler boundaries, 2026-12-19

Windows x64, default target, release builds. The comparison starts with
the result of the earlier [language and VM separation](#language-and-vm-separation-2026-12-19)
below. Using that run's saved images and checksums, the editor loader,
one sequence at a time, all outputs and no separate asset derivation,
all four images matched byte for byte. All 128 CRC32 samples matched
(32 evenly spaced frame times per sequence, RGB float bits followed by
controller bytes). The compiler checked its predicted image and workspace
sizes against each emitted show.

| Sequence | Image bytes, both | Workspace bytes, both | Frontier size, both |
| --- | ---: | ---: | ---: |
| Starter `layer_test` | 51,904 | 143,364 | 4 |
| Stanford Room `hero` | 27,312 | 27,972 | 2 |
| Rydell House `ding_dong_2026` | 806,276 | 826,860 | 1 |
| Rydell House `fireflies_2026` | 1,082,704 | 1,196,652 | 2 |

The classic ESP32 release image occupies 937,360 of 3,866,624 bytes,
48 bytes less than the earlier build. The placement check covered 56
interpreter functions. The width audit found no 64-bit or double-precision
routines. This comparison excludes physical device timing and missed deadlines.

### Source and dependencies

The inventory counts nonblank Rust lines excluding full-line `//` comments in
the listed crates' `src` trees. It excludes test files and test directories
but includes inline test and feature-gated code. The API columns count lines
beginning with `pub ` after indentation, including re-exports, fields and
methods. This source count includes gated development interfaces and counts
a grouped re-export once.

| Crate | Lines before | Lines after | Public lines before | Public lines after |
| --- | ---: | ---: | ---: | ---: |
| Language | 10,735 | 7,492 | 928 | 791 |
| Frontend | 0 | 8,741 | 0 | 226 |
| Compiler | 20,881 | 15,271 | 155 | 134 |
| Model | 9,344 | 10,254 | 580 | 565 |
| Project IO | 8,001 | 8,237 | 278 | 281 |
| Runtime | 8,773 | 8,717 | 207 | 178 |
| Language server | 2,502 | 2,501 | 26 | 26 |
| Editor | 9,456 | 9,459 | 738 | 738 |
| Device protocol | 453 | 453 | 78 | 78 |
| CLI | 892 | 906 | 5 | 5 |
| Total | 71,037 | 72,031 | 2,995 | 3,022 |

Public function and method declarations rose from 875 to 885 and public
field declarations from 1,182 to 1,214. Ordinary compiler consumers see
`Compiler`, `VmTarget` and the two error types. Listings, reference evaluation,
standalone compilation and cost inspection require tooling or tests.
The net 994 lines of growth (1.4%) include an independently validated
surface expression arena, checked show construction, source analysis and
a separate lowering traversal. Selection moved into the model and asset
derivation into project IO.

A separate release check reloaded a Starter copy after each of five
edits, with the same loader cache and compiler. A fresh compiler produced
the same bytes at every step. Changing the duration of `empty` left
`layer_test` unchanged. Changing Spin's revolutions, editing Pulse's body,
adding an automation binding and editing its curve each changed the image.

The default project IO dependency closure fell from 229 to 217 distinct
package/version pairs including the root using
`cargo tree -p donder-project-io -e normal,build`. It no longer includes the compiler, runtime or egg.
The language features enabled by this root exclude IR and VM.
An incremental release rebuild of both benchmark executables took 91 seconds alongside
workspace compilation. No equivalent clean Cargo build pair was measured.

### Preparation and playback

Criterion `--quick`, central estimates, Windows x64, benchmark thread
pinned by the harness. The first column is the baseline captured before
editing. After the workspace gate finished, the final release ran the
listed workloads, followed by the original benchmark executables on the
same host. Both preparation benchmarks include selecting the show.
Cold uses a fresh compiler and warm reuses a compiler.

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

Relative to the original executables rerun immediately afterwards,
preparation took 16.3% longer for Starter, 16.9% longer for cold Ding Dong
and 14.8% longer for warm Ding Dong. Playback central estimates differed
by at most 3.5% between these consecutive runs, including 0.24% more time
for Ding Dong output. The old executables also ran both prepared workloads
more slowly than in the initial baseline. Host timing varied across the
session. Criterion detected no significant changes against the initial
baseline at the 5% level in these quick samples. The preparation differences
warrant follow-up with longer runs.

## Language and VM separation, 2026-12-19

Windows x64 release builds, default cost policy and all outputs retained.
The four show comparisons used the editor loader and loaded each sequence
without a separate asset derivation pass. Each successful compilation checked
the predicted image and playback workspace against the actual sizes.

| Sequence | Image bytes before | Image bytes after | Workspace bytes in both | Frontier size before and after |
| --- | ---: | ---: | ---: | ---: |
| Starter `layer_test` | 51,904 | 51,904 | 143,364 | 4 to 4 |
| Stanford Room `hero` | 27,312 | 27,312 | 27,972 | 2 to 2 |
| Rydell House `ding_dong_2026` | 806,276 | 806,276 | 826,860 | 1 to 1 |
| Rydell House `fireflies_2026` | 1,084,264 | 1,082,704 | 1,196,652 | 3 to 2 |

All 32 evenly spaced samples per sequence matched the pre-change checksums
of the RGB float bits and controller bytes. Only the Fireflies image changed.
Decoding its old and new images with the same post-change runtime and
evaluating every one of its 22,835 frame times produced identical bits for
676,075,845 RGB triples and identical values for 2,224,288,845 output bytes.

Criterion `render_bench` used `--quick` on the same host before and after
the change. The table reports the central estimate for each run. The second
post-change run started after other builds and tests finished.

| Workload | Before | After | Repeat |
| --- | ---: | ---: | ---: |
| Prepare Starter | 6.992 ms | 7.019 ms | 6.820 ms |
| Render representative Starter frames | 135.99 µs | 153.12 µs | 145.50 µs |
| Prepare Ding Dong with a new compiler | 441.42 ms | 377.28 ms | 394.06 ms |
| Prepare Ding Dong with a reused compiler | 230.29 ms | 230.76 ms | 238.01 ms |
| Ding Dong controller output, 60 frames | 34.240 ms | 38.929 ms | 36.894 ms |

Both runs measured faster cold preparation of Ding Dong and slower playback.
The repeated central estimates imply 10.7% less cold preparation time, 3.4%
more warm preparation time, 7.0% more time for the Starter frames and 7.8%
more time for the Ding Dong frames. Criterion did not detect statistically
significant changes at the 5% level in either quick run. The identical
Ding Dong show images rule out a change in the emitted program for that
comparison.

The ESP32 release build used size optimization for the runtime to fit
instruction RAM. The application occupied 937,408 bytes. All 56 interpreter
functions passed placement checks and the width audit found no 64-bit or
double-precision routines. Device frame times and missed deadlines were
not measured in this comparison.

## Instruction fusion survey, 2026-12-19

A scratch host compiled all 406 effect and 88 operator declarations in the
three example projects, both open and prepared. Comparing emitted instruction
words within each kind left 347 distinct open and 346 distinct prepared
bodies. A case used 512 pixels in a row, defaults where available, synthetic
required parameters, a half-level audio track and a spatially varying RGB input for
operators. Each library sweep evaluated one frame per distinct body. The
sequence measurements used actual show bindings, including seven Rydell
House sequences, four Stanford Room sequences and Starter's layer test.

The search counted executed bytecode sites, preserving strip masks and
control boundaries. It mined adjacent pointwise float expressions of two
to seven operations with at most five external operands and one live result.
It ranked recurring patterns by removable lane passes and dispatches,
then selected nonoverlapping occurrences. The first four were
`(x-a)/b`, `x*a+b`, `clamp(b-abs(x)*a,lo,b)` and `(x-a)*b`, with uniform
coefficients. Generated Rust kernels used the existing VM arithmetic. A
scratch image marked each chosen span and skipped the remaining words.
No pattern matching ran during playback. This method preserves the
original image size and scratch allocation.

Windows release host, i9-13980HX, one playback thread on logical CPU 6,
`-C target-cpu=native`. Average of two Criterion estimates in opposite
orders. Ten times per library case and 24 across each Rydell sequence.
These are in-sample host results. Programs used in discovery also appear
in the timings. Differences of a few percent can change with run order or
executable layout.

| Short patterns enabled | Distinct prepared bodies with hits | Dispatches removed | Prepared sweep (ms) | Open sweep (ms) |
| --- | ---: | ---: | ---: | ---: |
| 0 | 0 | 0% | 17.27 | 43.72 |
| 4 | 282 | 5.9% | 17.17 | 43.56 |
| 12 | 301 | 11.5% | 17.15 | 43.67 |
| 32 | 306 | 15.9% | 16.92 | 43.14 |
| 96 | 310 | 19.8% | 16.70 | 42.21 |

The table isolates fusion inside one executable. The unchanged interpreter
took 17.14 and 42.38 ms respectively. With 96 patterns the benchmark
executable's code section grew by 96,528 bytes. Only nine of 29 distinct
operator programs executed these patterns. Their entire 29-program sweep
went from 0.801 to 0.795 ms. The combined Pulse, Chase and Wipe time was
within 1%. Across 12 nonempty sequence samples, nine executed at least one
short fusion. Clockmaker Chimes improved from 1.462 to 1.386 ms while
Fireflies went from 34.75 to 34.39 ms.

### Distance and comparison

Two patterns, `sqrt(x*x+y*y)` and `sqrt((x-a)^2+(y-b)^2)`, covered 85
distinct prepared bodies. A sweep of those bodies took 4.33 ms, 4.17 ms
with the existing square root specialized to a dense row loop, 4.06 ms
with just those two fusions, and 4.02 ms with all 96. BinaryStars and
Backstage each saved about 22% with just the two distance patterns.

Of 134 per-pixel square root sites in distinct prepared bodies, five
had only ordered comparisons as direct consumers. The existing
[squared comparison rule](../crates/donder-compiler/src/ir/normalize.rs)
established a nonnegative radicand in each case. Its bound on the threshold
did not guarantee a present, finite square. Scratch source variants used
squared comparisons with the thresholds' signs accounted for on these
inputs. Starter and Stanford Room Ball saved 28% and 32%, xLights Shape
24%, and the two Spirograph variants about 2 to 3%. All 100 sampled frames
matched bit for bit. Near a rounding boundary the two comparisons can
differ. A general rewrite also needs to handle missing inputs and overflow.

In a standalone probe the compiler reduced a distance compared with
2.5 to a squared distance compared with 6.25, in either operand order.
A comparison of distances to two different centers retained both square
roots. Comparing two nonnegative radicands is equivalent over real numbers.
In binary32, distinct radicands can round to the same square root, which
can change the outcome of strict comparisons.

### Larger kernels

A second experiment allowed indexed reads and longer arithmetic sequences
with several live outputs. The hot Swarm sequence gathers two coordinates
and a cutoff by one index, computes the squared distance and compares it
with the cutoff. Roots contains two versions of the same 11 operations with
different live outputs. They evaluate two random offsets and a squared
distance. Neither pattern needs a square root.

A small build with the specialized square root loop and these three
kernels added 8,400 bytes to the host benchmark code section. Times below
are milliseconds per frame. The middle column uses the scratch interpreter
with unchanged bytecode to expose effects of the dispatch change. The
right column enables the marked sites. Control and experiment ran in both
orders. The isolated shader rows retain the same mixing as the full show.

| Fireflies workload | Unchanged VM | Small build, disabled | Small build, enabled |
| --- | ---: | ---: | ---: |
| Fireflies pair at 70 s | 14.05 | 14.50 | 14.54 |
| Swarm at 70 s | 33.75 | 34.05 | 30.69 |
| Roots at 200 s | 83.11 | 83.38 | 73.63 |
| Full show, 70, 112 and 200 s windows | 64.17 | 65.80 | 60.56 |
| Full show, 24 evenly spaced frames | 34.04 | 34.90 | 31.39 |

Each window covers 100 ms at 10 ms increments. The Fireflies pair
executes none of these patterns. Its timing illustrates why small changes
need confirmation against the original executable. The smaller experiment
cut full-sequence sample time by 7.8% against that control.

The combined larger experiment also included 25 long blocks selected from
the three shaders, table loads and the short patterns. Its Fireflies
sequence average went from 35.49 to 31.03 ms within that executable. This
is a workload-specific experiment. Its largest block took 30 inputs.
Specializing every such block would consume substantial instruction space.
The short-pattern, larger-block and squared-comparison checks compared
raw float bits against the unmodified programs. These checks apply to
sampled inputs only. No firmware timings or changes to the shipping VM.

## Compiler-selected shader bytecode, 2026-12-19

Rydell House `fireflies_2026`, 8,302 clips and 29,607 retained pixels.
Used the sequence, layout and scripts from the example, with unrelated
sequences omitted from the project index. All columns ran the same strip
interpreter in a release host built with `-C target-cpu=native` on one
Windows thread pinned to logical CPU 6 of an i9-13980HX. Each entry is the
average of two Criterion point estimates in opposite orders, ten samples
per run. Playback advances through ten times spaced 10 ms apart. The
measurement includes mixing and excludes compilation, audio and display.
Isolated rows disable clips outside the indicated shader family. The hand
column uses manually assembled bytecode in a scratch image.

| Window | Previous compiler (ms) | Hand bytecode (ms) | New compiler (ms) | Time saved |
| --- | ---: | ---: | ---: | ---: |
| Fireflies pair at 70 s | 29.37 | 14.95 | 14.32 | 51.2% |
| Swarm at 70 s | 34.83 | 32.93 | 32.49 | 6.7% |
| Roots at 200 s | 86.89 | 82.40 | 82.06 | 5.6% |
| Full show at 70 s | 77.44 | | 59.66 | 23.0% |
| Full show at 112 s | 41.28 | | 38.73 | 6.2% |
| Full show at 200 s | 95.28 | | 90.38 | 5.1% |

The isolated improvements held in both orders. The full 112 s comparison
changed direction, so its gain is uncertain. The small differences between
manual and generated implementations are within the variation seen across
runs. These are measured schedules on a host CPU. They give no lower bound
on possible frame time or prediction of ESP32 performance.

- Fireflies uses an indicator prefix and `Partition` to preserve particle
  order and batch only the active fields. A direct `Disk` replaces two
  guards and a duplicate strip bounds calculation. With the new rules but
  the previous scheduling priority the pair took 29.51 ms and kept both
  guards. Restoring only the previous cost rules selected a version
  without `Disk` at 28.80 ms. Both controls missed compaction.
- Swarm still tiles offset neighborhoods. Three lookups move past the
  pixel filter, including a color lookup.
- Roots shares rotations between folds and uses `Pair` for scaled sums.
  The outer loop fell from 178 to 164 words. In a separate trial, replacing
  site arithmetic with two 32 by 32 tables using existing array indexing
  increased time from about 85 to 116 ms. The benefit of that technique
  in the fused host experiment below did not carry over to the VM.

The selected applications for all 406 shader clips map to two compact
Fireflies programs, one tiled Swarm program and four Roots programs with
the shorter loop. The two compiler outputs agreed bit for bit on 15,810,138
channels in 79 full-show and 99 isolated frames. All timed samples also
matched bit for bit, including the hand versions. Outside those windows
the manual Fireflies prototype differed by at most 9.4e-9 with no changed
8-bit channels. A separate comparison against baseline lowering covered
36 fixed-range and 36 time-varying guarded sums and extrema. All 111,024
sampled red channels matched, including empty selections, nonzero origins
and ranges on both sides of the prefix capacity.

The prepared image fell from 1,087,536 to 1,084,264 bytes. Playback
workspace stayed at 1,196,652 bytes. Local scratch rose by 92 words per
Fireflies program and 129 words in Roots, within the existing show peak.
Cold show compilation with a fresh compiler on the loaded project
(`Retain::All`, no listing, ten Criterion samples) measured 2.122 s before
and 2.130 s after. The confidence intervals overlapped.

## Single-core shader experiment, 2026-12-19

Rydell House `fireflies_2026` after the script changes below. One Windows
thread pinned to CPU 6 on an i9-13980HX. A scratch host built with
`-C target-cpu=native` switched between the strip interpreter and
hand-written Rust kernels for fixed instruction ranges in the same image.
Each value averages two Criterion estimates from runs in opposite orders,
10 samples per run, over 100 ms windows at 10 ms increments. Times include
frame evaluation and mixing. They exclude compilation, display and audio.

| Window | Interpreter (ms) | Fused (ms) |
| --- | ---: | ---: |
| Fireflies pair at 70 s | 30.01 | 6.73 |
| Swarm at 70 s | 36.12 | 8.92 |
| Roots at 200 s | 88.84 | 12.93 |
| Full show at 70 s | 80.49 | 19.52 |
| Full show at 112 s | 43.07 | 13.17 |
| Full show at 200 s | 101.54 | 20.69 |

The prototype built several particle fields together, evaluated Swarm
particles once per cached cell within a strip, and fused lookups, distance
tests, glow and accumulation. Roots processed eight pixels at a time with
AVX2, carrying the winning site through the minimum reduction. Two 32 by 32
tables (8 KiB total) stored Roots site offsets for integer coordinates
in [-16, 15] on each axis. Neighborhoods outside that domain used direct arithmetic.
In a separate comparison at 200 s, those tables cut the fused Roots time
from 16.98 ms to 11.30 and 12.59 ms in two runs. The Swarm scratch table alone held 256
keys and particle records (12 KiB). Full playback included fused noise
and Twinkle kernels, with no reuse of previous frames.

All 15,810,138 float channels matched the release player bit for bit
in 79 sampled full-show frames and 99 isolated frames.

These results measure attainable host performance for this workload.
The prototype relied on the exact input programs and their finite ranges.
The current bytecode cannot encode arbitrary fused loops like these.

## Rydell shader scripts, 2026-12-19

Script changes only in `examples/rydell_house/effects/xlights.donder`.
The `fireflies_2026` comparison uses the same release compiler and VM,
all 29,607 retained pixels and 8,302 clips. Windows x64, i9-13980HX,
logical CPU 6. Each entry averages two Criterion estimates with the
comparison order reversed, 10 samples per run, stepping by 10 ms over
each 100 ms window. Times cover playback evaluation in ms per frame.
Isolated cases disable the other clips.

| Window | Original | Revised | Less time |
| --- | ---: | ---: | ---: |
| Fireflies pair at 70 s | 43.20 | 27.23 | 37.0% |
| Swarm at 70 s | 44.21 | 35.94 | 18.7% |
| Roots at 200 s | 127.67 | 109.35 | 14.4% |
| Full show at 70 s | 107.91 | 81.35 | 24.6% |
| Full show at 112 s | 51.19 | 43.14 | 15.7% |
| Full show at 200 s | 140.43 | 121.25 | 13.7% |

Fireflies and Swarm truncate each Gaussian at 18 times its squared-distance
scale. This is an authored approximation. At 70 s it reduced exponential
evaluations from 202,994 to 33,871 for the Fireflies pair and from 196,709
to 99,777 for Swarm. Roots uses the nearest site's distance to reject
bisectors beyond the visible crack. At 200 s it still evaluates 9,624,120
random values. The prepared image grew by 548 bytes to 1,087,536 bytes
and workspace by 2,388 bytes to 1,196,652 bytes.

Across 79 full-show and 99 isolated frames, all channels agreed after
clamping and rounding to 8 bits. The largest absolute float difference was
1.79e-7. Roots alone was bit-identical on its 25 sampled frames.

## Cost profiles and offset tiling, 2026-12-18

Rydell House `fireflies_2026`, 8,302 clips, 29,607 retained pixels,
all outputs, unchanged scripts. These are Windows host observations.
Criterion release runs pinned to logical CPU 6 used 10 samples, advancing
in 10 ms increments within each window. Both columns use the same VM.
The earlier image used only unchanged opcodes. Its version byte was
changed from 99 to 100 in the temporary comparison. Playback times are
milliseconds per frame. Isolated figures disable other clips.

| Window | Earlier | Tiled build |
| --- | ---: | ---: |
| 70 s, all clips | 122.46 | 108.46 |
| 112 s, all clips | 71.85 | 47.63 |
| 200 s, all clips | 138.94 | 140.69 |
| 70 s, Swarm | 64.68 | 44.34 |
| 112 s, Swarm | 66.79 | 46.69 |
| 70 s, Fireflies pair | 43.21 | 43.15 |

The new cost model by itself initially selected the identical image.
The new egg rule gives Swarm a different schedule. At 70 s it packs
49,150 pairs into 634 tiles, evaluating 27,070 distinct rows across
those tiles. Dispatches fell from 993,772 to 272,316 and random operations
from 294,900 to 162,420. Both schedules evaluated 196,709 exponentials.
The Fireflies pair and Roots have no corresponding offset reuse.

To check ranking, raise the tile batch weight or the hash weight to
1,000,000 to select alternative whole programs, then rescore the raw
vectors under the default weights. The default score is a whole-show
prediction. The frame windows exercise only one part of the show.

| Swarm schedule | Default score / 10^15 | All clips at 70 s | All clips at 112 s |
| --- | ---: | ---: | ---: |
| Tiled | 10.51 | 108.46 | 47.63 |
| Per-offset projection | 11.31 | 131.37 | 75.26 |
| Direct | 14.59 | 145.97 | 91.76 |

For a separate check of the zero-phase assumption, integrate the
selected counters over 228,346,000 ticks and rescale to 240 evenly
spaced midpoint samples. Compare with a traced Swarm-only render, 83
active samples. The time-dependent translation changes cell boundaries.

| Counter | Predicted | Observed |
| --- | ---: | ---: |
| Producer rows | 1,947,286 | 1,961,821 |
| Producer batches | 49,819 | 50,083 |
| Hash operations | 6,281,350 | 6,276,617 |
| Probes | 6,684,070 | 6,737,105 |

The previous square-root cardinality assumption with no allowance for
cross-offset duplicates predicted 6,767,858 rows for the tiled schedule.
A separate trace of the full show sampled 60 frames with
`explain_work`. The decoded program bounds included all 2,748 observed
VM queries. Both endpoints agreed for 1,135 queries. This checks query
events, excluding the surrounding layer timeline and signal traversal.
For example, the dispatch bounds spanned 15,994,682 to 62,460,981
for 26,463,458 observed dispatches. The agreement above is workload-specific. Unknown masks, selectivity and
live inputs can still dominate the error.

Fresh compilation from an already checked project took 1.645 s before
and 2.101 s after (ten Criterion samples). The image grew from 1,086,948
to 1,086,988 bytes, with 1,194,264 bytes of playback workspace in both.
A separate run polling the entire Criterion process working set every
50 ms observed peaks of 538.9 and 540.0 MiB. These figures include
the project loader and benchmark harness and exclude the runtime device.
The new operation uses fixed strip scratch and the same 256-byte stack
probe table. All 1,421,136 sampled floating-point channel values from
16 times matched bit for bit. Separate temporary variations covered
a nonzero loop origin, sparse selection, round and ceil, direct use of
the index, only one distinct key and very fine keys. The fine-key case
selected direct computation. Its largest channel difference was
7.75e-7 and one 8-bit channel differed by one step. The other five
variations matched exactly.

The selected memory estimates also matched the emitted image and playback
workspace for all six sequences and three consoles in Starter and Stanford
Room. The Stanford Room sequences exercise shared operator activity,
overlapping clips and layer mixing. At 16 sampled frames per sequence,
the decoded bounds also covered all 67 observed queries in these six
sequences and 2,064 queries in the three alternate Fireflies builds
(per-offset projection, direct evaluation and a traffic-only objective).
These sparse checks test coverage of the bounds.

## Shared keys and indexed disks, 2026-12-18

Same Fireflies workload and Criterion release protocol as below. Both
columns use the new interpreter. The earlier image was compiled before
the shared-key, disk and guard changes and used only unchanged opcodes.
Only its format tag was changed from 98 to 99 in the scratch comparison.
The hashes and scripts are identical. Times are milliseconds per frame.

| Playhead | Earlier | New |
| --- | ---: | ---: |
| 70 s, all clips | 162.94 | 133.01 |
| 112 s, all clips | 91.34 | 74.07 |
| 200 s, all clips | 141.34 | 142.47 |
| 70 s, Fireflies pair alone | 59.31 | 44.90 |
| 70 s, Swarm alone | 82.41 | 67.11 |

The disk index initially wrote a full mask for a second pass to scan.
In a separate run this took 59.84 ms for the pair, against 57.57 ms
without it. Preserving loop-invariant conjunctions reduced that to
50.83 ms. The final version writes accepted ranges directly.

At exactly 70 s an instrumented build counted 211,425 individual
distance evaluations in the two Fireflies clips, down from 2,566,432.
This excludes the rectangle tests. Both builds accepted 202,994
contributions and evaluated that many exponentials. Dispatches fell
from 903,194 to 560,884. Swarm evaluated the two offset coordinates
for 49,150 keys across 11,225 batches instead of 775,850 individual
pixels across the same iterations. Its random evaluations fell from
2,917,677 to 294,900. Its dispatch count rose from 751,648 to 993,772.
Roots at 200 s still has no matching rewrite.

Fresh compilation from a checked project went from 1.640 s to 1.655 s
(ten Criterion samples). The image shrank from 1,087,012 to 1,086,948
bytes. Playback workspace remained 1,194,264 bytes. Key compaction
uses a fixed 256-byte temporary stack table. All 1,421,136 channel
values from 16 sampled frames matched bit for bit before output processing.
The same 16 times were checked in eight temporary variants. These covered
a combination of max, clamp and smoothstep ramps, explicit strict and
inclusive radii, both comparisons at an exactly representable boundary,
one key coordinate, finely quantized coordinates and a sparse selection.
Each matched its own earlier compilation bit for bit. Strict and inclusive
comparisons differed at the deliberately constructed boundary.

## Fireflies 2026, 2026-12-18

Rydell House, `fireflies_2026`, 8,302 clips, 29,607 pixels, all outputs.
Windows x64, i9-13980HX, Criterion on logical CPU 6, ten flat samples.
Each row measures milliseconds per warm CPU playback frame over ten
successive 10 ms timestamps starting just after the indicated time.
Some samples overlapped workspace tests. Preview drawing, GPU work,
project loading and output are excluded.

| Playhead | Dev before | Dev now | Release before | Release with old hashes | Release now |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 70 s, overlapping shaders | 1456.0 | 202.9 | 1069.5 | 187.8 | 156.4 |
| 112 s, Swarm | 304.7 | 112.0 | 172.8 | 106.8 | 88.2 |
| 200 s, Roots | 628.1 | 191.0 | 254.1 | 214.9 | 138.5 |

At 70 s the earlier hand-tuned experiment (manual distance guard,
full-fill check removed, shared exponential, VM cutoff) took 450.6 ms in dev and
224.9 ms in release. With the new bytecode and the former dev
optimization level, playback took 344 ms. The dev profile now builds
the VM at level 3, retaining debug assertions and overflow checks.
This trades a longer Rust rebuild of the VM for faster interactive playback.
A fresh release compiler starting with the checked project took 1613.4 ms
to compile the sequence without a listing. The prepared image grew from
1,083,688 to 1,087,012 bytes. Playback workspace went from 1,194,776 to
1,194,264 bytes. The new kernels use existing operand storage.

At exactly 70 s, a separate work trace counted 8,272,038 exponential
evaluations in the original bytecode, 393,908 after the compiler changes
and 399,703 with the new random field. The Fireflies pair accounts for
202,994 of these, down from 7,699,296. The compiler guards the uniform
weight, fuses squared distance and tests the inferred zero cutoff on the
surviving pixels. Bounding that cutoff separately for each strip raised
total dispatches from 1,850,012 to 2,493,448. The selected form reuses
the distance in the body. Swarm and Roots now use deterministic `rand`
for cell hashes. Fireflies retains its tabulated sine hash.

With the original scripts, 16 frames yielded one changed linear 8-bit
channel out of 1,421,136. Maximum absolute float difference was 7.16e-7.
With the new hashes 255,560 rounded channels differed and the largest
absolute change was 1.0. These are sample comparisons before device
processing. The new random fields deliberately change the artwork.

At 70 s, isolating the two Fireflies clips took 56.2 ms in release
and the three Swarms took 79.7 ms. The rest of the sequence with
all Shader effects disabled took 2.6 ms. At 200 s, Roots alone took
126.1 ms. Each case uses the same compiled image with unrelated clip
durations set to zero. Timings from separate runs need not add up.

## Executable specification, 2026-12-18

The [compiler specification](spec.md) bounds generation.
For each complete choice it counts the union of demanded resources.
Geometry, fixed declarations and the identity of each closed binding
can be reused across the search. This preserves all generated options.

Each timing pair gives **previous Pareto compiler / current compiler**
in ms. Both release executables ran sequentially on the same Windows x64
host after the workspace checks with a pinned Criterion thread and ten
samples. Show timings use all outputs, a 4 KiB net image allowance and
64 evenly spaced playback frames. Compilation excludes project loading.
Counts and sizes refer to the current compiler. Peak extra live heap in
decimal MB comes from separate counting allocator runs. No ESP32 timing
was collected.

| Show | Choices | Frontier | Image B | Workspace B | Peak cold MB | Cold ms | Warm ms | Playback ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| layer_test | 504 | 4 | 51,888 | 144,900 | 3.25 | 24.82 / 24.76 | 12.31 / 11.28 | 4.59 / 4.66 |
| hero | 1,024 | 2 | 27,344 | 27,972 | 2.12 | 76.33 / 48.11 | 20.79 / 18.62 | 1.53 / 1.56 |
| ding_dong_2026 | 32 | 1 | 803,212 | 826,860 | 46.94 | 1,633.50 / 1,240.50 | 1,111.20 / 643.32 | 116.23 / 118.92 |

Cold, warm and listed compilation agreed byte for byte. Every one of
the seven frontier points matched both predicted sizes and the default
sampled colors. All eight example consoles matched their listed images
and memory predictions. Against the previous compiler the first two
sequence samples matched exactly. Ding Dong changed 452 of 5,684,544
sampled channels, by at most 0.00000036. Warm compilation fell by
8 to 42 percent across the three shows. Playback took 1 to 3 percent
longer in these runs. The change improves compilation on these shows
without demonstrating a playback speedup.

The [independent exhaustive test](../crates/donder-compiler/src/exhaustive.rs)
covers 24 complete derivations of a small show with repeated clips, two
definitions and two composable operators. It checks every predicted
cost against per-event work and actual emitted sizes, all four frontier
points and the chosen minimum for four image allowances and a custom
loss. Only the test emits losing choices.

| 1,000 calls | Chosen image B | Smallest image B | Workspace B | Cold ms | Warm ms | Current playback ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Repeated | 37,148 | 37,148 | 9,792 | 10.06 / 10.89 | 5.88 / 6.27 | 11.86 |
| Shared | 99,036 | 77,824 | 8,804 | 229.42 / 394.20 | 69.00 / 108.52 | 11.82 |
| Unique | 100,620 | 93,244 | 9,792 | 231.87 / 377.60 | 66.73 / 102.47 | 12.55 |
| Zero or one | 66,544 | 66,544 | 8,800 | 238.64 / 474.09 | 77.81 / 214.29 | 12.38 |

For the synthetic workload described below, the zero-or-one image
shrank by 6,636 B with identical sampled colors. Shared and unique
weights use more default image bytes. The shared case spends 21,212 B
above its smallest image for 0.26% less modeled work. That difference
is too small to infer a playback improvement. Across all 4,000 queries
the largest absolute channel change was 0.00000227.

A separate pinned Criterion run timed the zero-or-one case by phase.
With 32 complete choices, generation cost 395.66 ms cold and 139.98 ms
warm. Cost inference plus selection took 64.55 and 60.00 ms. Placing
the winner and dropping the module took 18.85 and 17.45 ms. These
independently sampled intervals exclude input construction, final image
assembly and compiler cache housekeeping. Generation is the largest
measured cost in both modes.

Checking 45 libraries took 232.54 / 226.74 ms. Compiling their 486
instances at 512 pixels took 605.92 / 989.39 ms. Across 1,944
programs at 73, 128, 257 and 512 pixels there were zero heap calls
in 31,104 playback frames.

## Whole-show extraction, 2026-12-18

The [Pareto extractor](cost_semantics.md#whole-show-extraction) trades host
compilation time and memory for more choices of playback implementation.
These results compare the preceding IR compiler with the new compiler on
Windows x64, release, pinned Criterion, ten samples and a 4 KiB allowance.
Playback compares both images in the same runtime. Compile timings use
the previous run as baseline. Other builds and validation overlapped
parts of the new run. Small playback differences are weak evidence of
a speedup. No device measurements were taken.

| All outputs | Image bytes | Workspace bytes | Playback ms per 64 frames | Dispatches | Frontier points |
| --- | ---: | ---: | ---: | ---: | ---: |
| Starter layer_test | 51,812 → 51,620 | 144,256 → 144,256 | 4.63 → 4.51 | 1,498 → 1,347 | 2 |
| Stanford Room hero | 27,868 → 29,568 | 27,972 → 27,972 | 1.56 → 1.54 | 5,441 → 5,154 | 9 |
| Rydell House ding_dong_2026 | 804,920 → 800,976 | 826,856 → 826,848 | 118.11 → 116.92 | 237,091 → 236,028 | 5 |

| Compilation | Cold ms | Warm ms | Peak extra cold heap MB |
| --- | ---: | ---: | ---: |
| Starter, 38 clips | 14.08 → 24.95 | 5.98 → 12.40 | 2.56 → 5.01 |
| Hero, 43 clips | 40.03 → 74.92 | 4.98 → 21.00 | 1.82 → 4.92 |
| Ding Dong, 9,240 clips | 994 → 1,495 | 513 → 989 | 39.84 → 76.67 |

At allowances of 0, 4 and 64 KiB cold, warm and listed compilation
produced identical bytes within each case. All nine selected layouts
and all 16 individually reselected frontier points matched both memory
predictions and an independent calculation from the image sections.
Each point reproduced default playback at 64 evenly spaced frames to
within 0.00000036 per channel. Against prior images at 4 KiB, the first
two shows matched exactly. On Ding Dong, 452 of 5,684,544 sampled
channels changed by at most 0.00000036. No traced query exceeded its
bounds. The frontier covers the evaluated selections only.

The synthetic show uses 1,000 consecutive one-second calls to a sum of
ten weighted sines on a 128-pixel fixture. Replay samples each call at
357.1 ms. Repeated calls use 0.25 throughout. Shared calls have five
fixed-by-group and five varying weights. Unique calls vary every weight.
The last case uses 1,000 different ten-bit patterns.

| Weights | Image bytes | Workspace bytes | Cold ms | Warm ms | Playback ms per 1,000 calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| Repeated | 37,304 → 37,116 | 8,804 → 11,328 | 10.54 → 10.49 | 6.91 → 5.99 | 12.37 → 11.22 |
| Shared | 97,824 → 79,544 | 8,788 → 8,788 | 176.92 → 232.66 | 22.06 → 69.61 | 12.26 → 12.20 |
| Unique | 97,244 → 96,424 | 8,804 → 11,328 | 173.77 → 242.84 | 19.27 → 66.86 | 12.33 → 12.33 |
| Zero or one | 101,312 → 73,180 | 8,804 → 8,800 | 197.16 → 234.64 | 40.27 → 78.08 | 12.26 → 12.31 |

All 4,000 queries had exact work bounds. Maximum channel delta against
prior images was 0.00000227. Repeated calls needed zero parameter words
and 57,000 dispatches, down from 75,000.

For the 486 standalone definitions in 45 libraries, source checking took
231.88 → 230.96 ms and compiling instances at 512 pixels took
611.61 → 629.99 ms. There were zero heap calls across 31,104 frame
evaluations. At 26,244 points versus source evaluation the baseline
stayed within 0.0001. Optimized ShaderContinua retained its previous
0.000160 difference. Independently compiled Chase and MarkChase agreed
at all tested onsets and cutoffs with at most 0.00001056 intensity
error on lit pixels.

## Recent results

| Date | Workload and conditions | Result |
| --- | --- | --- |
| 2026-12-17 | [IR cost inference](cost_semantics.md) versus the preceding whole-show compiler on Windows x64, release, pinned Criterion, ten samples. 45 libraries with 398 effects and 88 operators. | After workspace checks, instrumented saturation 59.58 → 58.93 ms and extraction 434.94 → 360.99 ms (−17.0%). One application of each at 512 pixels, including emission, 661.44 → 611.61 ms (−7.5%). Source checking 230.98 → 231.88 ms. A separate run with the checks active gave −15.9% extraction and −5.8% application time. Compiler source and rule files including tests grew from 18,722 to 19,264 Rust lines. |
| 2026-12-17 | Same change. Baseline and optimized open definitions, plus 1,944 bound programs at 73, 128, 257 and 512 pixels. | IR estimates with the same range evidence matched estimates from physical bytecode on four full strips and a 73-lane tail. Predicted sizes and arena extents matched. All bound raw samples and metadata matched the starting compiler. No heap calls in 31,104 playback frames. Among 39,744 traced queries including controls, 21,760 exact intervals and none outside bounds. Against source evaluation at 26,244 points, only the existing optimized ShaderContinua difference of 0.000160 at 128 exceeded 0.0001. |
| 2026-12-17 | Same change. Starter layer_test, Stanford Room hero and Rydell House ding_dong_2026, in that order. All outputs at 0, 4 and 64 KiB. 64 frame indices per image. | All nine images byte-identical to the starting compiler. No differences in 19,092,672 sampled channels or traced work. All 13,155 show queries within inferred bounds. At 4 KiB playback workspace unchanged at 144,256 / 27,972 / 826,856 B. Incremental peak live compiler heap, excluding project load, cold 2.53 → 2.56 / 1.71 → 1.82 / 39.44 → 39.84 MB, warm 2.23 → 2.23 / 0.44 → 0.44 / 32.75 → 32.77 MB. |
| 2026-12-17 | Same shows and order, 4 KiB. Criterion estimates in ms, loaded projects, fresh compiler / unchanged recompile / playback of 64 frames. Some timings overlapped workspace checks. | Starter 13.68 → 14.08 / 5.91 → 5.98 / 4.58 → 4.57. Stanford 41.87 → 40.03 / 5.78 → 4.98 / 1.56 → 1.57. Ding Dong 1,001 → 994 / 531 → 513 / 118.27 → 118.01. Playback uses identical images and runtime code. Small timing differences are noise. No device measurements. |
| 2026-12-17 | [Bounded specialization](cost_semantics.md#diagnostic-work-estimates-and-extraction). One script summing ten sine terms with float weights. One thousand consecutive one-second clips, one 128-pixel target, 4 KiB. Whole-show IR construction through emission, pinned Criterion ten samples, cold / warm ms. | All weights 0.25 took 10.62 → 10.54 / 6.72 → 6.91. Five shared and five varying took 179.30 → 176.92 / 23.21 → 22.06. All varying took 173.47 → 173.77 / 19.17 → 19.27. A thousand distinct ten-bit zero/one vectors took 565.92 → 197.16 / 237.96 → 40.27. All sampled colors matched generic playback at 357.1 ms into each clip. |
| 2026-12-17 | Same synthetic inputs. Each distinct bit vector used the low ten bits of the zero-based clip index. | Eligible identity-case variants fell from 1,008 to 16. Installed extras 4,024 → 4,068 B. Traced primary work over 1,000 queries 27,788,870 → 27,795,070 (+0.022%). Dispatches 74,851 → 74,175. The other three workloads had unchanged primary work and image sizes. The cap trades some possible savings for bounded candidate derivation. |
| 2026-12-17 | [Open definitions and whole-show applications](effect_compiler.md) versus the preceding cost-semantics compiler. Windows x64 release, pinned Criterion, 10 samples. 45 libraries with 398 effects and 88 operators. | Source admission 490.13 → 232.33 ms after deferring generic VM checks. One use of each at 512 pixels 657.24 → 656.67 ms. Sum of separate estimates 1,147 → 889 ms (−22.5%). Instrumented body saturation 58.90 → 58.50 ms and extraction including dry layouts 443.05 → 436.12 ms. Compiler, rules and language Rust sources including tests grew from 25,510 to 26,287 lines. |
| 2026-12-17 | Same change. Default or synthetic arguments at 73, 128, 257 and 512 pixels, 16 times per case. | All 1,944 standalone cases matched previous raw channel bytes. Zero heap calls in 31,104 frame evaluations. Of 39,744 queries including controls, 21,760 had exact bounds and none fell outside. Baseline versus source evaluation at 26,244 points exceeded 0.0001 in zero cases. Optimized execution retained the previous ShaderContinua difference of 0.000160 at 128. |
| 2026-12-17 | Same change. Starter layer_test, Stanford Room hero and Rydell House ding_dong_2026, in that order. All outputs, 64 uniformly spaced frame indices per show at 0, 4 and 64 KiB. | Cold and warm images matched at each budget. Listings preserved default images. Of 19,092,672 channel samples, only 11 changed, all on Ding Dong at 64 KiB, by at most 5.97 × 10⁻⁸. At 4 KiB selected extra code was 2,432 / 3,792 / 4,028 B. One 540 B Wipe program served 137 Ding Dong applications with 24 distinct residual value packs. Observed primary work was unchanged / down 2 / down 86,641 (−0.32% on Ding Dong). |
| 2026-12-17 | Same shows and order, 4 KiB. Pinned Criterion estimates in ms, loaded projects, fresh compiler / unchanged recompile / playback of 64 frames. Workspace excludes the encoded image. | Starter 13.36 → 13.68 / 6.37 → 5.91 / 4.35 → 4.58. Stanford 30.96 → 41.87 / 8.31 → 5.78 / 1.55 → 1.56. Ding Dong 858 → 1,001 / 436 → 531 / 118.96 → 118.27. Some final timings overlapped workspace checks. Host timings do not establish device speedups. |
| 2026-12-17 | Same shows and order, 4 KiB. Allocator high-water marks measure incremental live Rust heap during compilation, excluding project loading. | Encoded images 51,812 unchanged / 27,360 → 27,868 / 805,512 → 804,920 B. Playback workspace unchanged at 144,256 / 27,972 / 826,856 B. Cold peaks 2.43 → 2.53 / 2.01 → 1.71 / 35.12 → 39.44 MB. Unchanged recompile peaks 2.23 → 2.23 / 1.19 → 0.44 / 30.21 → 32.75 MB. |
| 2026-12-17 | [Cost semantics](cost_semantics.md) versus the preceding whole-show IR compiler, both format 97. Windows x64, 45 libraries, 398 effects and 88 operators. | Cartesian enumeration of 1,224 assignments across 137 generic graphs with alternatives found the same minimum as demand-driven extraction in all 137. Of 486 bound graphs, 348 had no alternatives and one exceeded the 256-product threshold (85,899,345,920 combinations before reachability). Checked symbolic versus encoded storage and containment of symbolic bounds in decoded bounds for all 486 results. |
| 2026-12-17 | Same comparison. Default or synthetic arguments at 73, 128, 257 and 512 pixels, 16 times per case. | 1,925 of 1,944 generic cases bitwise equal. Largest raw channel change 0.00000283 (Streamer). All 32 specialized common cases matched. Direct evaluation at 128 and 512 gave zero baseline discrepancies at 26,244 points. Optimized evaluation retained the prior ShaderContinua delta of 0.000160 at 128, the only declaration above 0.0001. |
| 2026-12-17 | Release event traces at the four widths including input programs and controls. | 39,744 queries, 21,760 exact bounds, zero outside. At 128 and 512, observed dispatches 4,017,758 → 4,014,886, lane ops 260,502,413 → 258,972,377, transcendentals 12,526,834 → 12,526,994. Applying the new primary loss to both observed vectors gives 520,394,416 → 518,604,788 (−0.34%). Both traces use the same primitive accounting rules. |
| 2026-12-17 | Point estimates on the 19,872 queries at 128 and 512, replaying recorded strips with compiler range and predicate annotations and unknown parameters. | 11,211 exact work vectors. Weighted estimate within 2× of observed loss for 17,415 queries. Median ratio 1, 95th percentile 3.39. Summed estimate 831,277,456 versus observed 518,604,788. Four Meteors definitions with nested guarded reductions account for much of the overestimate. These are logical events, with no fitted timings. |
| 2026-12-17 | 972 generic cases at 128 and 512. | 36 changed instruction listings. Code sum 680,864 → 682,480 B, workspace sum 14,657,064 → 14,656,528 B, peak 36,924 B unchanged. No heap calls over 15,552 frame evaluations. Cost annotations remain in the compiler. |
| 2026-12-17 | Starter layer_test, Stanford Room hero and Rydell House ding_dong_2026. Retain all, specialization budgets 0, 4096 and 65536 B, 64 evenly spaced frames each. | All 19,092,672 sampled channels matched bitwise. Warm and listed images matched cold compilations. Default-budget images 51,812 B and 27,360 B unchanged, Ding Dong 805,624 → 805,512 B with 826,856 B workspace unchanged. All 4,385 default-budget queries fell within bounds. Peak live Rust heap for Ding Dong cold 35,114,300 → 35,119,256 B and warm 30,211,704 → 30,211,756 B. |
| 2026-12-17 | Same 45 libraries, release allocator and compiler counters. | Source admission peak live heap 23,952,115 → 22,896,704 B. Generic binding and lowering peak 1,005,258 → 1,025,812 B. The 486 declarations each passed the first feasibility check. Binding considered 1,042 → 1,511 DAGs and performed 901 → 2,463 dry layouts. Compiler and rule sources together shrank by 36 Rust lines. |
| 2026-12-17 | Same compiler comparison, pinned Windows x64 release Criterion, original then revised, medians of 20 samples per stage. | Source compilation including target admission 997.61 → 489.32 ms (−51.0%). Bind and lower 486 generic instances at 512 pixels 451.74 → 648.52 ms (+43.6%). Sum of stage medians −21.5%. Admission checks feasibility. Binding searches alternatives. |
| 2026-12-17 | Same comparison. 32 specialized cases at 512 pixels (18 samples) and 36 generic cases selected by changed instruction listing at 128 or 512 (24 samples). Each iteration evaluates 16 times. | Common sum of frame medians 470.77 → 458.50 µs (−2.6%), median paired ratio 0.987. Starter linear Pulse 2.74 → 2.74 µs, Chase 11.32 → 10.35 µs and Wipe 12.51 → 11.94 µs. Changed generic sum 4.115 → 4.075 ms (−1.0%). Galaxy 512 regained strip guards and improved 152.49 → 105.42 µs. Two identical SnowStorm 512 implementations moved in opposite directions (−4% and +7%). Small changes are sensitive to noise. |
| 2026-12-17 | Same comparison, render_bench, pinned Windows x64 release Criterion, 12 samples, original first. | Starter preparation 4.26 → 4.57 ms and dense playback 0.990 → 0.985 ms per 60 frames. Ding Dong preparation cold 289.58 → 293.98 ms, warm 152.55 → 152.30 ms. Controller output 35.59 → 35.24 ms per 60 frames. No device timing. |
| 2026-12-17 | [Whole-show IR](effect_compiler.md) versus the preceding format 97 compiler. Windows x64 release, 45 libraries, 398 effects and 88 operators, default or synthetic arguments. | At 73, 128, 257 and 512 pixels, 1,886 of 1,944 generic cases matched raw channels bitwise over 16 times. Largest absolute channel change 0.0000155 (Lace). All 32 specialized common cases matched. Against direct evaluation at 128 and 512 the baseline passed 26,244 sampled points. Optimized code retained the previous ShaderContinua difference of 0.000160 at 128, the sole declaration exceeding 0.0001. |
| 2026-12-17 | Same compiler comparison, 972 independent cases at 128 and 512. | Instruction words totaled 685,008 → 680,864 B. 64 programs shrank and none grew. Workspace sum 14,695,576 → 14,657,064 B, 56 shrank, 20 grew, peak unchanged at 36,924 B. Playback made zero heap calls over 15,552 frame evaluations. Firmware 953,552 B with placement and width checks passing. No device timings. |
| 2026-12-17 | Show extraction on Starter layer_test, Stanford Room hero and Rydell House ding_dong_2026. Retain all, budgets 0, 4096 and 65536 B, 64 evenly spaced frame indices per configuration. | All 19,092,672 sampled RGB channel values matched bitwise. Warm compilation and optional listings preserved cold images. Workspace unchanged at each budget. Default-budget encoded bytes 51,820 → 51,812, 27,360 → 27,360 and 805,624 → 805,624. |
| 2026-12-17 | Same shows, 4096 B budget. Peak live Rust heap above the start of compilation, excluding project loading. | Cold peaks 2,252,064 → 2,429,768 B, 590,316 → 2,011,204 B and 24,053,672 → 35,114,300 B. Warm Rydell House 19,663,192 → 30,211,704 B. The host maintains scoped terms, e-classes and residual alternatives. None is serialized into the playback workspace. |
| 2026-12-17 | Same 45 libraries, release allocator instrumentation. Source admission then 486 generic instantiations. | Peak live heap 22,692,769 → 23,952,115 B and 1,113,852 → 1,005,258 B. Allocation calls 1,613,895 → 2,275,830 and 607,535 → 910,282. Rebuilding and pricing candidate bodies increases temporary allocation volume. |
| 2026-12-17 | Rust under language, compiler, runtime, runtime types and shared rules, excluding tests/ and tests.rs. | 105 → 109 files. Physical lines 38,911 → 39,523, excluding blanks and line comments 33,896 → 34,484. Largest file 2,757 lines in both. Lexical control-flow count 2,436 → 2,472 using the same rough metric as the preceding comparison. |
| 2026-12-17 | Same comparison, pinned Windows x64 release Criterion, old then new, medians. 20 samples for compilation and 18 for the 32 common cases at 512 pixels. | Source compilation 687.09 → 996.36 ms (+45.0%). Bind and lower 486 generic instances 310.81 → 452.11 ms (+45.5%). Summed common case medians 466.85 → 471.55 µs/frame (+1.0%), median paired ratio 1.003. Linear Starter Pulse 2.76 → 2.74 µs, Chase 10.49 → 11.39 µs, Wipe 12.25 → 12.41 µs. |
| 2026-12-17 | Same comparison, pinned render_bench, old then new, 12 samples, medians. | Starter layer_test preparation 3.19 → 4.37 ms, dense playback 0.968 → 0.978 ms/60 frames. Rydell House ding_dong_2026 cold preparation 243.55 → 275.82 ms (+13.2%), warm 108.27 → 131.95 ms (+21.9%), controller output 35.45 → 35.42 ms/60 frames. One paired run per workload. Small differences can include host noise and order effects. |
| 2026-12-17 | 78 cases selected by a word-count change before refining the conditional rate estimate. 24 samples per case, 16 times per iteration at 128 or 512 pixels. | Summed medians 11.236 → 10.595 ms, median paired ratio 0.962. The sample is biased and includes 14 cases whose original instruction counts were restored. At 512 pixels Ripple 57.88 → 32.41 µs and Galaxy 105.57 → 148.34 µs. Galaxy loses three guards and two strip square roots. Pricing math calls first can hide profitable strip rejection. ShaderSwarm measured 3.79 → 3.64 ms despite identical instructions, illustrating timing variation. |
| 2026-12-17 | [Rule directory](spec.md), format 96 → 97. Windows x64 release. 45 example libraries, 398 effects and 88 operators. Defaults or synthetic inputs, 16 times per configuration. | All 1,944 generic cases matched byte for byte at 73, 128, 257 and 512 pixels. At 128 and 512, zero heap calls in 15,552 frame evaluations. 864 of 972 independent workspaces shrank, none grew, sum 15,250,488 → 14,695,576 B, peak 36,924 B (Bloom) unchanged. Instruction words totaled 684,896 → 685,008 B. Firmware 955,536 → 953,552 B, placement and width checks passed. No board timings. |
| 2026-12-17 | Core vs baseline and optimized programs. Six positions at 128, twelve at 512, three times per declaration, per-channel absolute threshold 0.0001. | Baseline agreed at all 26,244 samples. Optimized retained one pre-existing ShaderContinua discrepancy (0.000160 at 128). The previous optimized build produced the same result. |
| 2026-12-17 | IR price diagnostic on 486 generic programs. One target, four full strips, unknown parameter words. Compare modeled visits with the bytecode analyzer interval, excluding final output writes. | 413 estimates fell inside the interval. Of 217 single-valued intervals, 169 matched exactly and 192 were within 5%. The separate transcendental count matched the upper endpoint in 475 cases. Structured instructions, especially scan cache work, can differ substantially. This checks the ranking estimate against a static model. |
| 2026-12-17 | Source footprint for language, compiler, runtime, runtime types and shared rules. Rust under src and crates/rules, excluding tests/ and tests.rs. | 98 → 105 files, 38,582 → 38,911 physical lines, 33,573 → 33,896 excluding blank lines and lines starting with // after trimming. Largest file 3,132 → 2,757 lines. Lexical control-flow count (if, match, while, for, loop, ignoring line comments, strings and impl headers) 2,431 → 2,436, a rough complexity proxy. |
| 2026-12-17 | Format 96 → 97, pinned Windows x64 release Criterion. 398 effects and 88 operators at 128 and 512 pixels, 16 times per iteration, 12 samples, baseline first. Operator totals include sources. | Summed median times 40.827 → 40.836 ms across 972 cases (+0.02%). Median paired ratio 1.007. At 512 pixels the effect sum was 31.002 → 30.998 ms and operator sum 2.246 → 2.261 ms. These are equally weighted isolated cases. |
| 2026-12-17 | 12 selected cases repeated at 512 pixels in reverse build order with 24 samples, including both programs with changed word counts and large apparent timing changes. | ShaderSwarm 3.992 → 3.819 ms, ShaderRoots 3.422 → 3.423 ms, Starter Blur 80.45 → 78.64 µs. Galaxy 104.15 → 102.02 µs and ShaderFireflies 765.30 → 776.31 µs. Spirograph's 29% rise in the short sweep shrank to 0.3% and LevelMeter's 135% rise to 0.2%. |
| 2026-12-17 | Same 96 → 97 builds. Pinned Criterion old/new/new/old, mean of medians, 20 samples. 45 libraries, then binding and lowering 486 generic instances at 512 pixels. | Source compilation 630.22 → 683.87 ms (+8.5%). Instances 284.84 → 311.10 ms (+9.2%). Peak live Rust heap above stage start 22,668,640 → 22,692,769 B and 1,099,292 → 1,113,852 B. Allocation calls 1,345,607 → 1,613,894 and 449,599 → 607,535. |
| 2026-12-17 | Same builds and order. 32 specialized common cases at 512 pixels on a 32 × 16 grid. 18 samples per run, 16 times per iteration. | Raw colors matched. Sum of mean medians 461.93 → 465.42 µs/frame (+0.8%). Median paired ratio 1.005. Linear Starter Pulse 2.98 → 2.73 µs, Chase 10.40 → 10.47 µs, Wipe 12.14 → 12.19 µs. Grouped Chase row bytes per lane 25 → 21, MarkChase 50 → 38. |
| 2026-12-17 | Same builds, pinned Criterion render_bench, one run each in baseline-first order, 12 samples, medians. Starter layer_test and Rydell House ding_dong_2026, all outputs. | Starter preparation 2.74 → 3.13 ms and dense logical playback 0.999 → 0.994 ms/60 frames. Rydell House cold preparation 245.91 → 235.92 ms, warm 106.93 → 94.88 ms and controller output 36.16 → 35.00 ms/60 frames. These single comparisons can include host and run-order effects. |
| 2026-12-17 | Shared Core and format 96 versus the preceding optional-number compiler. Windows x64 release Criterion, pinned thread, old/new/new/old, mean of the two medians per build, 20 samples per run. | Checking and compiling 45 libraries 635.08 → 602.47 ms (−5.1%). Binding and lowering 486 generic instances at 512 pixels 275.97 → 275.65 ms. Peak live Rust heap above each stage start 23,225,536 → 22,668,640 B and 1,083,876 → 1,099,292 B respectively. |
| 2026-12-17 | Same pair and order. 32 specialized Starter and Rydell House variants, 18 samples per run, 512 pixels. Divide the measured time per 16-frame iteration by 16 for the per-frame figures here. | Sum of case medians 460.10 → 452.35 µs. By order 460.13 → 460.04 and 460.06 → 444.65 µs, so no clear general speedup. Median case ratio 0.996. Starter linear Pulse 2.81 → 2.99 µs, Chase 10.13 → 10.29 µs, Wipe 11.96 → 11.18 µs. Four Chase cases changed bits, largest absolute channel difference 0.00000817. In linear Chase the two index scale factors multiply in a different order and one multiply moved into the pixel body. |
| 2026-12-17 | Shared Core and format 96 versus the preceding optional-number compiler. Windows x64 release. Same 45 libraries, 398 effects and 88 operators, generic bindings at 128 and 512 pixels. | All 972 output hashes matched across 16 times per configuration. Zero heap calls in 15,552 frame evaluations. Sum of independent workspaces 15,279,584 → 15,250,488 B. Largest workspace (Bloom) 35,892 → 36,924 B. Largest individual increase 2,560 B (ShaderContinua). Summed bytecode 683,968 → 684,896 B. ESP32 image 955,488 → 955,536 B with placement and width checks passing. No board timing. |
| 2026-12-17 | Direct Core evaluation versus baseline and optimized generic playback. Default or synthetic parameters, three times, six pixels of 128 and twelve of 512 including strip edges. Compare effects after black-layer composition, operators directly. | All 26,244 baseline samples within 0.0001 absolute error per channel. All observations available. Optimized execution exceeded tolerance for ShaderContinua on the 128-pixel grid (maximum 0.000159651), as in the earlier build. This is a sampled comparison with shared primitive math. |
| 2026-12-17 | Generic baseline → specialized candidate from the same build, Starter at 512 pixels and eight seconds. Linear chase and wipe positions, falling linear pulse, three-stop linear RGB gradient, default band and group settings. | Pulse 35 reachable terms, 41 → 9 instructions and 13 → 0 row bytes per lane. Chase 138 terms, 157 → 19 instructions and 43 → 21 B. Wipe 146 terms, 164 → 40 instructions and 29 → 25 B. These are static counts. The baseline retains parameter slots and choices. The candidate exploits known bindings. |
| 2026-12-17 | Optional numbers versus the preceding audit build. Same source inputs on both builds. Windows x64 release Criterion, baseline first and last, mean of two run medians per build. Compare only within this run. | 20 samples per order. Compiling 45 libraries 800.51 → 643.51 ms (−19.6%). Binding and lowering 486 generic instances at 512 pixels 366.85 → 274.64 ms (−25.1%). Peak live Rust heap above each stage start 23,813,808 → 23,225,536 B and 1,092,624 → 1,083,876 B respectively. |
| 2026-12-17 | Same build pair, 32 common specialized cases from Starter and Rydell House. 18 samples per order, 16 frames of 512 pixels per iteration, same aggregation. | Median per-case playback ratio 1.067. Sum of case medians 6,547 → 7,356 µs (+12.4%). Starter linear Pulse 43.51 → 44.79 µs, Chase 142.93 → 161.66 µs, Wipe 159.62 → 188.67 µs. Solid Wipe 153.71 → 296.64 µs. Its specialized candidate had a lower work estimate but needed five float rows versus four in the generic version, so the existing storage limit excluded it. These fixed cases do not estimate whole-show or board timing. |
| 2026-12-17 | Optional numbers versus the preceding audit build, both reading the same 45 libraries with explicit defaults. Windows x64 release, 486 generic definitions, 128 and 512 pixels, 16 sample times each. | Summed bytecode 706,640 → 683,968 B. Summed isolated playback workspace 15,196,920 → 15,279,584 B, maximum unchanged at 35,892 B. The workspaces are independent. Zero heap calls across 15,552 frame evaluations. ESP32 image 952,224 → 955,488 B. Placement and width checks passed. No device timing. |
| 2026-12-17 | Optional numbers, same inputs. Compared raw channels between builds, then evaluated the new source semantics at every pixel and time whose absolute change exceeded 0.0001. | 388 of 972 series changed bits. 14 series crossed the threshold at 10,314 samples, including 9,881 in ShaderSwarm. At those samples ShaderSwarm's maximum deviation from direct evaluation fell from 0.999997 to 0.000023. 36 samples still exceeded tolerance against the interpreter, 35 in ShaderContinua (maximum 0.006336) and one in Cathedral (0.000104). 16 deviations grew by more than 0.0001. On the independent 8,748-sample grid only ShaderContinua exceeded tolerance (0.000160). Both comparisons used synthetic inputs. |
| 2026-12-17 | Effect calculus and compiler audit, compared with the preceding format 95 VM. Windows x64 release, i9-13980HX. Raw reference versus optimized playback at six pixels of 128, three times per declaration, defaults and synthetic inputs. | All 486 declarations returned values at all 8,748 samples. After layer composition for effects, two declarations exceeded 0.0001 maximum absolute channel error. ShaderContinua reached 0.000160 and ShaderSwarm 0.20692. The latter uses a sine hash sensitive to arithmetic reassociation. These are differences from direct interpretation, separate from changes between compiler builds. |
| 2026-12-17 | Same 398 effects and 88 operators, generic and identity variants, 73, 128, 257 and 512 pixels, 16 times each. Before versus after the audit. | Of 3,888 raw color series, 3,844 matched bit for bit. The remaining 44 involved six names, maximum channel difference 4.77 × 10⁻⁷. All 79,488 measured queries stayed within inferred bounds, 44,288 exact. All 68,224 layout checks agreed. No heap calls during 15,552 generic playback evaluations. |
| 2026-12-17 | Storage, before → after. Host peak live Rust heap above each stage start, 486 definitions retained, instances lowered separately. ESP32 release build. | Compiling sources 23,559,908 → 23,812,832 B. Additional lowering peak 969,476 → 1,092,624 B. Summed across 972 generic programs at 128 and 512 pixels, code 705,952 → 706,544 B and workspace 15,152,304 → 15,196,920 B. These isolated workspaces are never needed together. Firmware image 951,552 → 952,224 B. The placement and width checks passed. No board timing. |
| 2026-12-17 | Eleven shows at 4 KiB specialization allowance, 32 evenly spaced frames each. Traced VM work. | Dispatches 29,430,865 → 31,569,804 and lane operations 1,792,852,069 → 1,851,011,467. All 16,782 final queries were within bounds, 9,789 exact. Fireflies accounted for 59,090,516 extra lane operations. Without the loop input proofs, a stricter intermediate build ran 148,127,283 transcendental calls on Fireflies. The final build matched the original 103,653,963, with extra work to check the conditions. |
| 2026-12-17 | The eleven shows, nine also at zero and 64 KiB. 192 evenly spaced frames per configuration. | 25 of 29 raw color hashes matched. The three Blues Traveler budgets and Fireflies differed on 1,765 of 68,214,528 channels in those four runs, maximum absolute difference 2.98 × 10⁻⁸, no change in missing channels. Workspace rose by 1,536 B on Starter layer_test at all three budgets and 4 B on Fireflies, unchanged elsewhere. Summed default images 9,660,520 → 9,661,504 B. All cold and warm encodings agreed. |
| 2026-12-17 | Audit timings versus preceding format 95, uninstrumented Windows x64 release Criterion. Baseline first and last, speed throttling disabled, medians pooled across orders. 20 samples per order for compilation. | Checking and compiling 45 libraries 245.13 → 263.30 ms (+7.4%). Binding and lowering all 486 generic instances at 512 pixels 107.68 → 120.56 ms (+12.0%). Both stages grew in both orders. The reference interpreter only ran in separate checks. |
| 2026-12-17 | Same paired builds, eleven shows at 4 KiB. 12 samples per order, 32 evenly spaced frames per iteration, eight for Fireflies. | In ms/frame, Fireflies 50.012 → 52.406 (+4.2% and +4.8% by order), Smashing Christmas 0.586 → 0.608, Ding Dong 0.617 → 0.577 and Christmas Unicorn 3.129 → 3.072. Four changed direction between orders, Blues Traveler 1.395 → 1.436, Effects Tour 1.852 → 1.878, Rydell Hero 0.3005 → 0.3007 and Surprise1 0.8213 → 0.8212. In µs/frame, Stanford Room Hero 4.59 → 12.40, sequence_2 2.11 → 7.23 and Starter layer_test 24.53 → 25.56. Stanford Room now executes additional reads and multiplies. |
| 2026-12-17 | Same builds, generic programs at 512 pixels, 24 samples per order of 16 frames. Operators include their synthetic input layers. | In µs/frame, Pulse 0.856 → 0.863, Chase 6.68 → 6.54, Wipe 7.76 → 8.02, ShaderFireflies 217 → 255 and ShaderSwarm 884 → 1,035. Multiply 4.84 → 4.81, Dim 2.78 → 2.76, HueShift 6.82 → 7.26, Blur 14.28 → 14.54, Bloom 13.48 → 13.73, Grit 12.05 → 12.54 and ProportionalMix 6.67 → 6.72. Dim, Blur and Bloom changed direction. The two isolated shaders regressed in both orders. |
| 2026-12-17 | Format 95 VM vs 94 with bounded saturation, Windows x64 release on i9-13980HX. 398 effects and 88 operators from 45 libraries. Generic and identity selection at 73, 128, 257 and 512 pixels, 16 sample times. | All 3,888 raw color series hashes matched (62,208 evaluations per build). All 79,488 query traces stayed within bounds, 44,288 exact. All 68,224 layout checks agreed. Zero heap calls in 15,552 generic playback evaluations at 128 and 512 pixels. |
| 2026-12-17 | Same corpus, generic at 128 and 512 pixels. Storage figures sum the 972 separate cases. | Code fell from 708,736 to 705,952 B, strip body instructions from 39,654 to 39,358 and policy visits from 286,113,213 to 283,846,172. Workspace fell 29,672 B overall. 42 cases saved up to 1,536 B and four Colorwash cases grew 8 B each. No case needed more row bytes per lane. At 512 pixels, 99 declarations emitted fractional part and five emitted direct float table operands. None of the 88 operators changed code size or workspace. |
| 2026-12-17 | Eleven shows at 4 KiB specialization allowance, nine also at zero and 64 KiB. 192 evenly spaced frames per configuration. | All 29 raw color hashes and workspace sizes matched format 94. Default-cap image sizes summed to 9,661,208 → 9,660,520 B. Cold and warm compilations agreed. Replacing the fusion compiler's hash-based slot allocator with dense intervals preserved all 29 encoded images byte for byte. |
| 2026-12-17 | Same eleven shows, 32 evenly spaced frames each at 4 KiB. Static work and host traces share per-instruction accounting. | Dispatches 30,939,078 → 29,430,865, lane operations 1,830,664,861 → 1,792,852,069, logical row reads plus writes 4,324,520,434 → 4,211,107,534. The VM executed 859,410 direct float table operands and 649,885 fractional parts. Fireflies accounted for 1,504,109 of 1,508,213 net dispatches saved. Surprise1 saved 4,040, Blues Traveler 64. Eight shows had unchanged dispatch counts. All 16,690 queries fit the inferred bounds, 9,748 exactly. |
| 2026-12-17 | Compiler storage and firmware. Host peak live Rust heap bytes above each stage start, 486 definitions retained and instances lowered individually. ESP32 release build. | Source peak 23,594,428 → 23,559,908 B. Additional lowering peak 966,700 → 969,476 B (991,636 B with hash maps and both fusion candidates). Omitting the comparison of physical layouts added 10,232 B across 12 isolated cases. ESP32 image 950,784 → 951,552 B. 49 interpreter functions in instruction RAM, runtime width check passed. No device timing. |
| 2026-12-17 | Format 94 → 95, uninstrumented Windows release Criterion, i9-13980HX, execution speed throttling disabled. Median of 20 samples per order, both orders. | Compiling all 45 library sources 273.46 → 255.05 ms (−6.7%). Lowering the 486 generic instances at 512 pixels 123.37 → 111.72 ms (−9.4%). The first version comparing both fusion schedules with slot hash maps took 297.09 and 133.73 ms against 280.90 and 127.96 ms in its own paired run. |
| 2026-12-17 | Same builds, eleven shows at 4 KiB, logical CPU 6. Median of 12 sample times per order divided by 32 evenly spaced frames, eight for Fireflies. Both orders pooled. | Milliseconds per sampled frame fell on Fireflies 54.02 → 51.76 (−2.6% and −5.8% separately), Blues Traveler 1.587 → 1.501, Smashing Christmas 0.675 → 0.611 and Surprise1 0.874 → 0.842. Four other shows changed direction between runs. Starter layer_test rose 25.38 → 25.87 µs and Stanford Room sequence_2 rose 2.15 → 2.20 µs. Small differences are inconclusive. Timings include the host loop changes. |
| 2026-12-17 | Same format 95 executable, Fireflies at 4 KiB. Disable both pair fusions, enable fractional part only, then enable both. Same sample scheme in both orders. | 52.320 → 51.792 → 51.929 ms per sampled frame. All three 192-frame hashes and workspace sizes matched. Adding direct table operands to fractional part saved 64 encoded bytes in this show but changed timing in opposite directions across the two orders. The dispatch savings alone do not establish a wall-time win. |
| 2026-12-17 | Format 94 → 95, Starter generic programs with defaults, 512 pixels in a 32 × 16 grid. Criterion, both orders, 24 samples each, 16 frames per iteration. Operator timings include synthetic input clips. | Median µs per frame for Pulse 0.909 → 0.906, Chase 7.61 → 6.84, Wipe 8.35 → 7.93. Multiply 5.03 → 4.83, Dim 2.88 → 2.82, HueShift 7.11 → 7.06, Blur 15.48 → 14.65, Bloom 15.42 → 14.13, Grit 14.43 → 12.33, ProportionalMix 7.13 → 6.86. Pulse still had no strip body. |
| 2026-12-17 | Bounded equality saturation compared with the preceding analytical compiler, same format 94 VM. Windows x64 release, i9-13980HX. All 398 effects and 88 operators from 45 libraries, defaults and synthetic required inputs, 16 times per case. | At 128 and 512 pixels, 332 generic cases used fewer policy visits, 630 tied and 10 used more. Visits fell from 299,999,782 to 286,113,213. Seven increases involved expanding powers into multiplies. Only four of 176 operator cases improved. Generic code totaled 711,040 → 708,736 B. Summed isolated workspaces fell 94,512 B, with 156 decreases and 56 increases of up to 1,536 B. No heap calls in 15,552 playback evaluations. |
| 2026-12-17 | Same declarations, generic and identity selection, at 73, 128, 257 and 512 pixels. Host event trace includes control and source clips. | Across 62,208 paired evaluations the largest absolute channel change was 5.37 × 10⁻⁶ rounded up. 165 of the original 972 generic frame-series hashes changed. All 79,488 traced queries stayed within inferred bounds, 44,288 exact vectors. 68,224 layout checks agreed. Tracing and inference use the same per-opcode accounting. |
| 2026-12-17 | Eleven shows at the 4 KiB variant cap, nine also at zero and 64 KiB. Cold and warm images and 192 evenly spaced frames per comparison. | Warm and cold encodings agreed. No workspace increases across 29 configurations. Default-cap images totaled 9,663,644 → 9,661,208 B and combined workspace fell 2,980 B. Peak absolute raw channel difference was 0.001000017 in Fireflies and below 0.000006 elsewhere. This sampled comparison allows floating-point reassociation. |
| 2026-12-17 | Same 11 shows, 32 evenly spaced frames per show at 4 KiB. Policy visits and VM counters are analytical measures. | Visits fell on all 11, from 2,768,531,490 to 2,021,458,169 in total. Fireflies alone fell from 2,531,832,483 to 1,786,906,753. The other ten together fell 0.91%. Total dispatches fell 38.77M → 30.94M, logical row reads and writes 5.86B → 4.32B, math calls 237.0M → 107.5M. Filter visits rose 35.3M → 60.7M. All 16,690 queries fit the bounds, 9,748 exactly. |
| 2026-12-17 | Host allocator probe, peak live requested Rust heap bytes above the start of each stage. Source text already loaded. Keep 486 definitions, then bind and lower one at a time at 512 pixels. | Source peak rose 23,003,348 → 23,594,428 B (+2.6%). Additional transient lowering peak rose 628,812 → 966,700 B (+54%). Cumulative requested bytes including full reallocations rose 290.6 → 299.1 MB and 133.1 → 141.7 MB respectively. These exclude stacks and allocator overhead. |
| 2026-12-17 | Windows release Criterion, preceding compiler vs bounded saturation. Same uninstrumented runtime executable playing both sets of 4 KiB images. Per-frame values are medians of sample times for 32 frames divided by 32. Twelve samples per order. All 11 shows once and five again in reverse order. | Fireflies 159.60 → 52.30 ms/frame (3.05×, 3.10× and 3.00× separately). The two particle shaders together executed 106,987,320 → 16,396,195 exponentials in the 32-frame trace. Other show medians ranged from 2.4% faster to 1.7% slower. Ding Dong was 0.748 → 0.740 ms. Small deltas are inconclusive. No board timing or deadline measurements. |
| 2026-12-17 | Same host, both orders, isolated 512-pixel grid, 16 frames per iteration. Starter single-use identity selection, 18 samples per order. | Linear Pulse kept a zero-length body, query 11 → 9 words, 1.04 → 1.00 µs/frame. Linear Chase body 15 → 9, 4.64 → 3.78 µs. Grouped Chase 16 → 10, 6.47 → 5.46 µs. Dwell Chase 46 → 35, 12.18 → 10.19 µs. Linear Wipe 22 → 16, 4.45 → 3.89 µs with four more row bytes per lane. Multi-point Wipe 24 → 17, 5.69 → 4.61 µs. Solid Wipe 25 → 16, 6.95 → 3.76 µs. Solid Chase 16 → 12 but rose from 4.81 to 5.51 µs because the identity variant exceeded the generic float row count. |
| 2026-12-17 | Isolated generic 512-pixel shaders, same host, 24 samples per order. | ShaderFireflies 1,547 → 291 µs/frame, ShaderSwarm 1,372 → 1,137 µs, ShaderRoots 1,069 → 1,080 µs. These compare the whole compiler change including interval facts, arithmetic extraction and masking. They do not isolate the effect of the e-graph library. |
| 2026-12-17 | Same host, uninstrumented Criterion medians. Both orders for source compilation including limit checks and separate default lowering. Three preparation runs in alternating order, 14 samples per run. Some runs overlapped project checks or other builds. | 45 libraries 269.71 → 300.26 ms (+11.3%). 486 instances 118.32 → 135.15 ms (+14.2%). Starter preparation 3.46 → 3.60 ms. Ding Dong cold 239.98 → 243.22 ms (+1.3%), warm 79.69 → 79.58 ms. Warm differences varied from −8.3% to +3.2% by run. No timing inputs enter selection. |
| 2026-12-17 | Follow-up on generic cases that gained visits, same 512-pixel probe. | Replacing powers with multiplication chains in StudioDrizzle, Epiphany and ShaderVortex coincided with 45%, 69% and 38% less host time. LiveFlash was mixed across orders. Counting every visit equally misses the difference between a power and a multiply. |
| 2026-12-17 | Separate scratch VM experiments on the optimized IR. The production VM and format remain unchanged. Both probes require one consumer in the same stage and region. Same 972 generic cases. | A unary floor-based fractional part shortened 212 cases and saved 2,912 B of instructions. A float row multiply with add or subtract, preserving intermediate rounding, shortened 728 cases including 22 operators and saved 34,144 B. Both matched every sampled hash. Summed isolated workspace fell by 19,440 and 38,912 B respectively, but increased in 16 and 106 cases by up to 1,536 B. |
| 2026-12-17 | Scratch replacements of the three Rydell shader hashes by `rand` of the original sine argument, same 512-pixel timing probe. | All three output hashes changed. ShaderSwarm took 11% less time and ShaderRoots 6% less. ShaderFireflies took 12% more. Changed distributions also change which work is masked. This is an authoring choice and does not measure the isolated cost of the random function. |
| 2026-12-17 | Same scratch kernels, 512 pixels. Each prototype compared with its own disabled selection in the same executable, 24 Criterion samples per order. | The fractional part kernel was marginal on ShaderRoots (−1.2%) and ShaderSwarm (−2.0%). ShaderFireflies changed direction across orders. With the three-input kernel Weather improved 7.4% and IntensityOverlay 4.3%, but Press regressed 5.7% and ShaderRoots 7.1%. Even Furnace, down 73 body instructions, took 2% longer. The generic three-input loop has different operand handling from the specialized two-input loops. Investigate row and broadcast shapes before adopting it. |
| 2026-12-17 | Search depth experiment. 486 generic declarations at 512 pixels with all other passes fixed. | One round vs three changed 35 listings. Three rounds removed 14 additional body instructions, saved 464 B of code and reduced summed isolated workspace by 6,672 B. Relative to disabling arithmetic search entirely, three rounds changed 342 listings and removed 1,436 body instructions but added 4,320 B across all stages. Disabling search also disables the new affine alternatives. |
| 2026-12-17 | Independent toggles for arithmetic search and zero-weight masks in a single scratch compiler. Same remaining passes and VM, both timing orders, generic 512-pixel inputs. Full settings reproduced all 486 production listings at this size. | In µs/frame for neither, search alone, mask alone and both, ShaderFireflies measured 1,543 / 646 / 699 / 283 and ShaderSwarm 1,389 / 968 / 1,363 / 1,092. Only those two listings changed with the mask toggle. Skipping dark lanes helped the former but hurt the latter after arithmetic optimization. Model how many lanes and runs survive the guard before broadening this rule. |
| 2026-12-16 | Analytical work inference, format 94. Windows x64 release compared with the immediately preceding calibrated template selector and strip traversal. 398 effects and 88 operators from 45 libraries at 128 and 512 pixels, 16 sample times, synthetic inputs and defaults. | All 972 generic output hashes matched. Combined code went from 709,904 to 711,040 B. Isolated workspace grew for 40 cases by at most 640 B and shrank for 50, down 20,480 B in sum. Zero heap calls during 15,552 playback evaluations with tracing disabled. |
| 2026-12-16 | Host event audit, same declarations plus source clips and controls. Generic and identity candidates at 128 and 512 pixels, candidates also at 73 and 257. Additional probes covered periodic and bounded masks, uniform, dense, gathered and repeated layouts under both scopes. | All 59,616 corpus queries fell inside the bounds with actual parameter words and with unknown words. With words provided, 33,024 matched a single exact vector and 33,984 had exact dispatch counts. Independent clip-layout predictions matched 51,168 traced uses. All 80 additional layouts and work vectors agreed with the predicted layouts and bounds, 74 with exact work. |
| 2026-12-16 | Same comparison on 11 shows at the default 4 KiB variant cap and nine also at 0 and 64 KiB. Warm versus cold encodings, and 192 evenly spaced frame comparisons for changed images. | All warm encodings matched cold. 17 of 29 images were byte-identical. Only Christmas Unicorn and Blues Traveler at 4 KiB changed sampled channel bits, by at most 1.08e-6. At 4 KiB the 11 images totaled 9,661,228 B before and 9,663,644 B after. Surprise1 workspace fell by 1,664 B at each cap. Other show workspaces were unchanged. Host compiler peak memory was not measured. |
| 2026-12-16 | Same 11 shows at 4 KiB, 32 evenly spaced frames each. The host trace checks control and frequencies given actual strip inputs. Static and observed counts share the logical per-opcode accounting. | All 16,690 queries fit the new bounds, 9,716 exactly. Across the samples the new programs removed 4,611 dispatches and 2,723,387 lane operations but added 2,020,280 filter visits. Total policy visits fell 0.027%, from 2,769,291,009 to 2,768,531,490. Five shows improved, five tied and Christmas Unicorn rose 0.64%. Fireflies alone contributed 91% of visits. These are structural counts, independent of timing. |
| 2026-12-16 | Same analytical selector comparison, Criterion with tracing disabled. Windows x64 release, i9-13980HX on CPU 2, both orders, pooled medians. 20 samples per order for the 45 libraries and 486 default instances, 14 for show compilation and rendering with 8 Rayon threads. | Library checking and compilation went from 250.18 to 254.70 ms, instance lowering from 112.00 to 110.33 ms. Starter preparation rose from 2.84 to 3.08 ms. Ding Dong cold compilation rose from 209.47 to 221.03 ms (+5.5%) and warm from 65.53 to 74.90 ms (+14.3%). The 60-frame Ding Dong controller output benchmark went from 38.30 to 38.07 ms. Its advantage ranged from 0.1% to 1.2% by order. This is weak evidence for a playback speedup. Dense playback went from 1.074 to 1.034 ms for 60 frames. |
| 2026-12-16 | Reference ESP32 release with analytical selection. | Firmware grew from 950,624 to 950,784 B. 49 interpreter functions placed in instruction RAM, no 64-bit or double-precision routines. No device timing run. |
| 2026-12-16 | Template selection and strip traversal against `7fa81eae`, format 94. Windows x64 release, i9-13980HX. All 45 libraries, 398 effects and 88 operators including copies, defaults with synthetic resources. 16 times on a 128-pixel line and a 32 × 16 grid. | Generic programs matched all 972 frame-series hashes. No heap calls during 15,552 evaluations. At each size generic instruction storage fell from 355,168 to 354,952 B. Taking every eligible single-use variant instead used 340,768 B. Of 486 declarations, 266 then used less code and 213 less workspace, with no increases. Of 972 specialized cases, 18 changed raw colors. Maximum absolute channel difference was 3.58 × 10⁻⁷. |
| 2026-12-16 | Same builds, 11 sequences retained in full across Starter, Stanford Room and Rydell House. Recompiled with a warm cache. Compared 192 evenly spaced observations per show, replaying the old image and new image on the new runtime. | Warm and cold encodings matched. With a 4 KiB variant allowance the combined images fell from 12,677,308 to 9,661,228 B (−23.8%). Binding records fell from 87,648 to 15,374, programs rose from 332 to 358. Ding Dong fell from 1,112,868 to 806,708 B and Christmas Unicorn from 4,357,920 to 2,748,548 B. Stanford Room sequence_2 grew from 14,312 to 15,788 B. Playback workspace changed by −16 to 0 B per show. Eight shows matched all channel bits, the largest difference on the other three was 2.03 × 10⁻⁶. Host peak compiler memory was not measured. |
| 2026-12-16 | Same runtime, 0, 4 and 64 KiB of variant program storage. Criterion on CPU 6, 12 samples of 96 frames per show, both orders. | Relative to zero, 4 KiB saved 0.9–1.0% on Blues Traveler and took 0.5–0.6% longer on Ding Dong and 0.5–0.8% longer on Surprise. Christmas Unicorn changed direction. Stanford Room sequence_2 varied from a large gain to essentially flat. At 64 KiB, Surprise saved 0.8–1.5% for 8,456 B more than zero. These small mixed differences give little evidence for raising the default. |
| 2026-12-16 | Timed clip instruction streams compared between zero and 4 KiB allowances on the same compiler. | Only 397 of 9,240 clips in Ding Dong and 191 of 47,528 in Christmas Unicorn changed instructions. A clip count ignores duration and area. A reduction in standalone cost cannot be extrapolated to an equal percentage of a whole show. |
| 2026-12-16 | Same builds. Criterion on CPU 2, 18 samples per run, 32 common cases on 512 pixels in a 32 × 16 grid, 16 times. Baseline and eligible variants in both orders. | Raw colors matched in all 32 cases. Starter Wipe went from 66 words to 64 generic and 43 specialized. Timings were 20.27–21.13, 7.01 and 4.20–4.24 µs/frame respectively. Chase went from 29 to 25 words and 9.08–9.39 to 4.40–4.51 µs/frame. Pulse still runs 11 query words with an empty pixel body, around 1 µs/frame. Pulse with bands went from 15.33–16.02 to 2.58–2.63 µs/frame. |
| 2026-12-16 | Same corpus, generic programs. Criterion on CPU 2, 12 samples per case. Concurrent builds and checks make this a screening measurement. Operator workloads include the source layers. | Median ratios of per-case frame times were 0.71 for effects and 0.75 for operators at 128 pixels, 0.72 and 0.70 at 512. Summed times at 512 fell by 13% and 25% respectively. The slowest 512-pixel effects were ShaderFireflies, ShaderSwarm and ShaderRoots. Bloom, Blur and ChromaKey led the operators. |
| 2026-12-16 | Longer focused repeats of the same generic 512-pixel cases, 24 samples in both orders after the checks. | The broad sweep suggested slowdowns in the three most expensive shaders. All three changed direction on reversal. ShaderFireflies took 1,435–1,537 to 1,408–1,441 µs/frame, ShaderSwarm 1,278–1,309 to 1,298–1,367 and ShaderRoots 1,046–1,052 to 992–1,091. Blur, Bloom and ChromaKey including sources improved in both orders. Two source layers alone fell from 9.19–9.23 to 5.12–5.46 µs/frame. |
| 2026-12-16 | Compilation against `7fa81eae`, Criterion on CPU 2 after the checks, 20 samples per run in both orders. | Median source compilation for the 45 libraries moved from 252.85–252.86 to 255.72–255.78 ms. Binding and lowering the 486 generic instances at 512 pixels took 111.25–112.55 to 110.91–111.97 ms. Explicit candidate inspection also prices a second lowering if there are fixed identities. |
| 2026-12-16 | `render_bench` against `7fa81eae`, 14 samples per run, Criterion on CPU 2 with 8 Rayon threads. First pair during checks, order reversed after checks. | Ding Dong cold compilation fell from 357–369 to 223–232 ms. Warm compilation took 79.7–81.8 to 73.1–78.5 ms. Controller output for 60 frames fell from 49.4–50.9 to 39.28–39.31 ms. Starter compilation rose from 2.42–2.44 to 3.01–3.02 ms. Dense cold playback rose 1–7% (1.07–1.10 to 1.11–1.14 ms for 60 frames). Dense warm playback, dense controller output and representative frames changed direction across runs. |
| 2026-12-16 | Reference ESP32 release build with the strip and sampler changes. | Firmware image 950,688 B. Instruction RAM placement passed for 49 interpreter functions. No wide or double-precision routines detected. No board connected for deadline or device frame measurements. |
| 2026-12-16 | Compiler crate split against 4bac3546, both format 94. Windows x64 release, i9-13980HX. Same 45 libraries and 486 instances in both orders, Criterion on CPU 2, 20 samples while workspace checks ran. Starter, two Stanford Room and eight Rydell House sequences with all outputs. | All 11 encoded shows matched byte for byte. All 972 cases at 128 and 512 pixels matched listings, workspace and raw color hashes, with zero frame allocations in 15,552 evaluations. Median library compilation took 247–257 ms before and 251–254 ms after. Binding and lowering at 512 pixels took 108–110 ms in both versions. Three stale Starter benchmark checksums at frames 8530, 9504 and 9650 were refreshed from the pre-split image. |
| 2026-12-16 | Format 94 prepared images with all clips retained. Grouped clip records by program index and exact encoded words and resource handles. Across Rydell House sequences, Pulse, Wipe and Chase account for 1,012,967 of 1,248,309 effect clips by declaration name. | In Christmas Unicorn 2026, 19,519 Pulses share 5 programs, 19,610 Wipes share 7 and 7,021 Chases share 4. The 47,528 clips reference 52 programs with 33,328 B of instructions and 7,126 distinct program and binding pairs. Repeated parameter records, words and handles within a program account for 1,607,096 B of the 4,357,920 B image. For Ding Dong 2026 the corresponding figure is 306,176 B of 1,112,868 B. These are gross duplicates before any indexing costs, excluding referenced payloads. |
| 2026-12-16 | Formats 92, 93 and 94, Windows x64 release on i9-13980HX CPU 2. Same Criterion harness in both orders, 20 samples per run. Median times for the DSL compiler. | In format order, 45 source libraries took 317–322, 248–254 and 245–247 ms. Binding and lowering 486 instances at 512 pixels took 152–161, 107–113 and 104–106 ms. The small 93 to 94 differences overlap run variation in other repeats. |
| 2026-12-16 | Format 94 isolated playback study, same host and core. Starter effects on a contiguous 32 × 16 grid, 8 s clips, linear motion and fade, three-stop linear RGB gradient. Criterion medians over 18 samples of 16 times. Compared stock playback, the same bytecode with sequential fixture traversal, then sequential traversal with a hand-fused pixel loop for varying effects. | In that order, µs/frame were 0.95 / 0.94 / 0.93 for uniform Pulse, 9.27 / 7.52 / 3.53 for Chase, 9.15 / 7.10 / 1.74 for Chase in groups of eight and 20.03 / 8.28 / 2.99 for horizontal Wipe. At 35° Wipe took 20.04 / 8.04 / 3.09. Sampled colors matched bitwise. The prototypes assume contiguous single-extent segments with no signal or structure dependencies. These are isolated opportunities on desktop, with no change to shipped playback. |
| 2026-12-16 | Format 94 against 93, Windows x64 release, i9-13980HX. All 45 example libraries, 398 effects and 88 operators including copies. Defaults where declared, synthetic resources and operator inputs, 16 observations on a 128-pixel line and a 512-pixel grid. | All 972 raw color hashes matched. Zero heap calls during 15,552 evaluations. At each size, bytecode totaled 363,360 B before and 355,168 B after. Workspace grew by 240 B for four Spirograph copies and by 512 B for two Shapes copies. ShaderRoots saved 1,536 B, ShaderFireflies saved 16 B. The largest isolated workspace stayed at 35,892 B. Stack and firmware code are separate. |
| 2026-12-16 | Format 94 against 93, short Criterion sweep after the builds finished, CPU 2 with execution-speed throttling disabled for each process, 12 samples. Operator times include input signals. | Summed effect medians fell 40.1% at 128 and 44.3% at 512. Removing all four Spirograph copies left 6.0% and 8.6% reductions. Median per-effect times improved 2.4% and 4.2%. Summed operator medians fell 3.3% and 3.2%. A 17% operator slowdown during a concurrent desktop build disappeared. The largest individual 512-pixel slowdowns in the quiet sweep also varied on reversal. Evensong went from 31.7 to 39.2 µs in the sweep but improved in both longer repeats. Bloom went from 20.3 to 23.5 µs and changed direction across the repeats. |
| 2026-12-16 | Same comparison, focused Criterion runs on CPU 2 with process execution-speed throttling disabled. 24 samples, both orders. Compilation used 20 samples per run. The repository checks were also running. | Spirograph took 654–692 to 29–31 µs per 128-pixel frame and 2,888–2,895 to 132–143 µs at 512. At 512, ShaderSwarm took 1,894–1,948 to 1,347–1,466 µs with no workspace growth, ShaderFireflies 1,680–1,738 to 1,442–1,583 µs and Snowflakes 46–47 to 38–39 µs. ChromaKey changed direction on reversal. Library compilation took 269–273 to 262–275 ms and lowering 486 instances at 512 pixels took 115–117 to 114–117 ms. |
| 2026-12-16 | Format 94 model on the same host, 48 Criterion measurements of four instruction classes, six selection shapes and two chain lengths. [Calibration procedure](effect_compiler.md#cost-and-storage). | Median absolute prediction error on eight held-out marginal costs was 8%, worst 53%. These estimates screen alternatives. They cannot predict a show's frame rate. Fragmentation and the execution target matter. |
| 2026-12-16 | Format 94 against 93. Four Stanford Room sequences, Starter layer_test and Rydell House ding_dong_2026, fireflies_2026 and effects_tour_2026. 192 evenly spaced observations per show. Criterion pairs on logical CPUs 6 and 8 with cores swapped for the first five. | All eight raw color hashes matched. fireflies_2026 saved 3,504 B encoded and 1,544 B workspace. effects_tour_2026 saved 2,008 B encoded. Other sizes were unchanged. Playback was mixed. Hero changed direction on core swap, layer_test was flat to 1.5% slower. In a separate copy of layer_test with a current-pixel identity and an unused Add branch, signal projection reduced workspace from 186,636 B to 145,444 B and encoded size from 53,092 B to 52,816 B with equal sampled output. |
| 2026-12-16 | Reference ESP32 release, format 94. | A 512 B read-only slot decoding table replaced repeated decoding branches. The firmware image grew from 946,288 B to 948,080 B. All 46 checked interpreter functions fit instruction RAM. The 32-bit check passed. No controller was accessible for device timings, stack high-water measurements or missed deadlines. |
| 2026-12-16 | Format 93 against 92, Windows x64 release on i9-13980HX, Criterion on CPU 2. All 45 example libraries (398 effects, 88 operators including copies), defaults and synthetic inputs, 16 times on a 128-pixel line and a 512-pixel grid. Operator times include source layers. | All 972 raw color hash comparisons matched. Zero heap calls in 15,552 new evaluations. At each size, 68 workloads used less workspace, none more. Total code fell from 369,688 to 363,360 B. Twelve programs grew by one word. Median compilation of the libraries fell from 926 to 711 ms, binding and lowering all declarations at 512 pixels from 437 to 309 ms. |
| 2026-12-16 | Same comparison, 512 pixels, short sweep of all declarations and longer focused Criterion runs. | Summing per-declaration median times gave 25% less time for effects and 10% less for operators. Median per-script change was under 1% in each group. Gains concentrate in repeated expensive programs. Focused frame medians in µs included Starter Spirograph 12,961 to 7,669, Ball 323 to 133, Grit 140 to 55, ChromaKey 76 to 61 and Rydell House ShaderRoots 4,560 to 2,961. Host power policy affected absolute times. The focused runs here use the process default. |
| 2026-12-16 | Format 92 to 93 repeats with Windows execution-speed throttling disabled for the benchmark processes. CPU 2 for isolated workloads. Concurrent Criterion show pairs on CPUs 2 and 4, then cores swapped. | Compilation of 45 libraries took 337 to 255 ms and lowering 160 to 115 ms. Frame medians in µs included Spirograph 4,625 to 2,777, ShaderRoots 1,667 to 1,033, Ball 120 to 48 and Grit 49 to 19. Regressions included SnowGlass 70 to 75, ShaderCosmos 90 to 97 and the stock four-effect suite 81 to 85. Stanford Room preparation improved in all four sequences on both pairings. Playback was mixed. Hero improved on both runs, while take_you_down and Starter layer_test changed direction with the core swap. |
| 2026-12-16 | Same builds, 192 evenly spaced observations each of the four Stanford Room shows, Starter layer_test and Rydell House ding_dong_2026, fireflies_2026 and effects_tour_2026. | All eight raw color hashes matched. Workspace saved 0 to 1,032 B per show. Encoded size grew by 516 B on take_you_down and 8 B on layer_test, otherwise unchanged or smaller. Reference ESP32 firmware passed IRAM and width checks. Device timing and deadlines were unmeasured. |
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
