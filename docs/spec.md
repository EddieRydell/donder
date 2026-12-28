# Donder executable specification

Each crate owns its implementation under `src/`. The three language definitions
live in [donder-language](../crates/donder-language/src/lib.rs).

| To inspect | Open |
| --- | --- |
| Surface syntax | [Data](../crates/donder-frontend/src/data/mod.rs), [scripts](../crates/donder-frontend/src/syntax/ast.rs) and [reserved names](../crates/donder-language/src/surface/script/words.rs) |
| Semantic IR | [Lexical constructors](../crates/donder-compiler/src/ir/mod.rs) and [show constructors](../crates/donder-compiler/src/show/row.rs) |
| VM bytecode | [Instructions](../crates/donder-language/src/vm/mod.rs), [words](../crates/donder-language/src/vm/word.rs) and [programs](../crates/donder-language/src/vm/program.rs) |
| Shared meanings | [Types](../crates/donder-language/src/types.rs), [values](../crates/donder-language/src/values.rs), [operations](../crates/donder-language/src/operations.rs) and [sampling](../crates/donder-language/src/sampling.rs) |

## From source to playback

[Elaboration](../crates/donder-frontend/src/lib.rs) checks a library once.
The [project cache](../crates/donder-project-io/src/check_cache.rs) reuses unchanged
definitions. The [show pipeline](../crates/donder-compiler/src/vm/pipeline.rs) chooses
implementations in the context of all retained outputs. Firmware builds omit
the compiler, project model, parser and `oatlog`.

| Subject | Authoritative definitions |
| --- | --- |
| Source | [Script syntax](../crates/donder-frontend/src/syntax/ast.rs), [parser](../crates/donder-frontend/src/syntax/parser.rs), [data syntax](../crates/donder-frontend/src/data/mod.rs) and [builtins](../crates/donder-frontend/src/builtins.rs) |
| Checked surface | [Script checking](../crates/donder-frontend/src/check/mod.rs), [expressions](../crates/donder-language/src/surface/expressions.rs), [invocations](../crates/donder-language/src/surface/mod.rs), [sequence](../crates/donder-model/src/selection/stage.rs), [console](../crates/donder-model/src/selection/console.rs) and [signal wiring](../crates/donder-model/src/selection/composition.rs) |
| Surface → IR | [Lowering](../crates/donder-compiler/src/ir/lower.rs), [binding](../crates/donder-compiler/src/ir/bind/mod.rs), [sites](../crates/donder-compiler/src/compose/operands.rs) and [show input](../crates/donder-compiler/src/vm/prepare.rs) |
| IR analysis | [Arena](../crates/donder-compiler/src/ir/mod.rs), [types, domains and bounds](../crates/donder-compiler/src/ir/analysis.rs), [frame evaluator](../crates/donder-compiler/src/ir/eval.rs) and [resource shapes](../crates/donder-compiler/src/ir/normalize.rs) |
| IR → IR | [Rule index below](#adding-an-equality), [batched e-sat](../crates/donder-compiler/src/optimize/search.rs) and [specialization](../crates/donder-compiler/src/compose/specialize.rs) |
| Selection | [Lexical scoring](../crates/donder-compiler/src/ir/facts.rs), [show congruence](../crates/donder-compiler/src/show.rs) and [whole-show extraction](../crates/donder-compiler/src/optimize/extract.rs) |
| IR → VM | [Virtual registers](../crates/donder-compiler/src/vm/registers.rs), [physical schedule](../crates/donder-compiler/src/vm/schedule.rs), [structured](../crates/donder-compiler/src/vm/fold/structured.rs) and [pointwise](../crates/donder-compiler/src/vm/pointwise.rs) instructions, [storage and words](../crates/donder-compiler/src/vm/emit.rs) and [show placement](../crates/donder-compiler/src/vm/image.rs) |
| Resources | [Function judgment](../crates/donder-compiler/src/vm/cost/function.rs), [event algebra](../crates/donder-compiler/src/vm/cost/algebra.rs), [work estimates](../crates/donder-compiler/src/vm/cost/infer.rs), [lifetimes](../crates/donder-compiler/src/vm/cost/lifetimes.rs), [live signals](../crates/donder-compiler/src/vm/layout.rs), [show admission](../crates/donder-compiler/src/vm/extraction.rs), [image counts](../crates/donder-runtime/src/host/builder/image.rs) and [pools](../crates/donder-runtime/src/host/builder/pool/resources.rs) |
| Tooling | [Reference evaluation of checked syntax](../crates/donder-compiler/src/semantics.rs), [listings](../crates/donder-compiler/src/listing.rs) and [standalone admission](../crates/donder-compiler/src/vm/cost/standalone.rs) |
| VM | [Instructions](../crates/donder-language/src/vm/mod.rs), [word codec](../crates/donder-language/src/vm/word.rs), [interpreter](../crates/donder-runtime/src/dsl/vm), [image format](../crates/donder-runtime/src/format.rs), [workspace](../crates/donder-runtime/src/workspace.rs) and [playback](../crates/donder-runtime/src/playback.rs) |

## Adding an equality

Work in the native language of the affected scope. A scalar rule can
assume real arithmetic for present floats. Preserve missing values, integer
wrapping, types, lexical scope and the domain of every observation. A
change in rounding can also change a branch or a random seed.

| Change | Where to put it |
| --- | --- |
| Mandatory lowering of an array or table observation | [Directed normalizer (`optimize = false`)](../crates/donder-compiler/src/ir/normalize.rs) |
| A directed simplification | [Shared confluent helpers](../crates/donder-esat/src/confluent.rs) and [directed normalizer](../crates/donder-compiler/src/ir/normalize.rs) |
| A competing expression | [Batched `oatlog` e-sat rules](../crates/donder-esat/src/engine.rs), [affine collector](../crates/donder-compiler/src/optimize/affine.rs), and [admission driver](../crates/donder-compiler/src/optimize/search.rs) |
| An application or residual parameter | [Instantiation, controls, capture and packaging](../crates/donder-compiler/src/ir/bind/mod.rs) and [specialization](../crates/donder-compiler/src/compose/specialize.rs) |
| An ordered fold or neighborhood | [Loop bounds](../crates/donder-compiler/src/ir/bind/loops.rs) and [in-e-graph stencils, support, masking and stable compaction](../crates/donder-compiler/src/optimize/cull.rs) |
| A signal equivalence | [Show routing and fusion](../crates/donder-compiler/src/compose/show.rs), [linking](../crates/donder-compiler/src/ir/bind/link.rs) and [show congruence](../crates/donder-compiler/src/show.rs) |
| A specialization shared by several calls | [Families, shortlist and wave budgeting](../crates/donder-compiler/src/compose/specialize.rs) |
| A pattern implementable by one VM instruction | [Sharing and pricing](../crates/donder-compiler/src/ir/facts.rs) and [virtual register facts](../crates/donder-compiler/src/vm/registers.rs). The [backend](../crates/donder-compiler/src/vm/kernel.rs) checks uses, register shape and placement. |

[Directed normalization](../crates/donder-compiler/src/ir/normalize.rs)
rewrites operands bottom-up in a single memoized pass over `ir::Arena`,
applying confluent rules (`optimize = false` for mandatory legalization,
`optimize = true` for all directed simplifications) to a fixed point.
Keep directed rules terminating and guard partial numerical operations.

[Batched equality saturation](../crates/donder-esat/src/engine.rs)
operates directly on `Term` inside transient AOT-compiled `oatlog` batch
theories. Eager `(analysis term-meta ...)` maintains types, stages, interval
bounds, free-index sets and literal metadata inside `canonicalize()`.
Strictly-dominant simplifications run via eager `(confluent ...)` hooks and
`(ruleset simplify :confluent)` (with automatic `:subsume`); competing
equivalences emit `(Candidate lhs rhs priority)` for `admit_candidates`
admission, while [in-e-graph culling](../crates/donder-compiler/src/optimize/cull.rs)
synthesizes `Tap`, `GuardedFold` and `PackedFold` enodes directly inside the
saturation loop for [multi-witness extraction](../crates/donder-compiler/src/optimize/dag_extract.rs).

Record equivalences in [`show.rs`](../crates/donder-compiler/src/show.rs)
for signals or tuples of the same signature. A clip retains its event
identity, time and target. `close_calls` links each original effect call to
its closure. `positions` locates that closure in a tuple. An operator stays
a signal even if its final input disappears.

## What counts as a generated implementation

`Compiler::close` freezes the congruence classes for a show. Start at the output,
pick one executable member for each reachable signal class, and pick one
tuple per demanded `Calls` class. For example, if two clips project row
zero of the same tuple, both use the same implementation of that row.
They still contribute their separate durations. If a fused operator
removes its sole producer, the producer no longer requires a choice.
Only applications admitted for this show participate in selection.

Whole-show extraction minimizes the positive additive score of admissible implementations.
The VM measures the selected show's image and workspace. An oversized
show fails admission even if another assignment could fit. The score
approximates work, and the search budgets bound the generated set.

## Auditing a choice

1. Start at `check_script` for a standalone definition, or
   [stage.rs](../crates/donder-model/src/selection/stage.rs) for a show. An open definition
   has a source observation even when no VM realization fits.
2. Follow the [show rules](../crates/donder-compiler/src/compose/show.rs)
   through binding and fusion. [Specialization](../crates/donder-compiler/src/compose/specialize.rs)
   answers native requests for physical placements and admission results.
3. Follow `winner` to `selected` in the lexical cost rules. Compare
   `best`, `show-choice` and `chosen-term` in the show cost rules.
   The [VM admission check](../crates/donder-compiler/src/vm/extraction.rs)
   uses those same choices when computing the exact show layout.
4. Follow the selected IDs through [image.rs](../crates/donder-compiler/src/vm/image.rs).
   `Choice::program` encodes on first use. The VM has no optimization
   pass over the resulting instructions.

The cost judgment reads the closed IR and its retained domain. Branch
destinations, case order, co-produced fields and neighboring samples have
already been determined by the scheduling rules. The structural fold has
a resource interpretation and a writing interpretation. The former
accumulates symbolic work, control, lifetimes and sizes. The latter
constructs instruction values for a selected program. The show judgment counts section lengths without a trial
builder. Both use the same resource identities and alignment rules.

The [instruction table](../crates/donder-language/src/vm/mod.rs) generates both
`Instruction` and the required methods of `InstructionSet`. Adding
an opcode requires its cost action in `impl InstructionSet for Measure`.
The library test `library_costs_match_baseline_and_optimized_bytecode`
checks the predicted events against decoded words for every bundled
definition. `joint_substitution_preserves_the_other_arguments_of_each_call`
checks the graph before any pricing or encoding.
The [exhaustive test](../crates/donder-compiler/src/exhaustive.rs) independently enumerates
a small show's assignments and checks the selected score, resource
counts and capacity limits.

See the [compiler guide](effect_compiler.md) and
[cost judgment](cost_semantics.md) for inspection and examples.
