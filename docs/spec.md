# Donder executable specification

Each crate owns its implementation under `src/`. The three language definitions
live in [donder-language](../crates/donder-language/src/lib.rs).

| To inspect | Open |
| --- | --- |
| Surface syntax | [Data](../crates/donder-language/src/data/mod.rs), [scripts](../crates/donder-language/src/script/syntax/ast.rs) and [reserved names](../crates/donder-language/src/script/words.rs) |
| Semantic IR | [Expressions and domains](../crates/donder-language/src/ir/mod.rs) and [reference evaluation](../crates/donder-language/src/ir/eval.rs) |
| VM bytecode | [Instructions](../crates/donder-language/src/vm/mod.rs), [words](../crates/donder-language/src/vm/word.rs) and [programs](../crates/donder-language/src/vm/program.rs) |
| Shared meanings | [Types](../crates/donder-language/src/types.rs), [values](../crates/donder-language/src/values.rs), [operations](../crates/donder-language/src/operations.rs) and [sampling](../crates/donder-language/src/sampling.rs) |

## From source to playback

[Elaboration](../crates/donder-compiler/src/elaborate/mod.rs) checks a library once.
The [project cache](../crates/donder-project-io/src/check_cache.rs) reuses unchanged
definitions. The [show pipeline](../crates/donder-compiler/src/pipeline.rs) chooses
implementations in the context of all retained outputs. Firmware builds omit
the compiler, project model, parser and egg.

| Subject | Authoritative Rust definitions |
| --- | --- |
| Source | [Script syntax](../crates/donder-language/src/script/syntax/ast.rs), [parser](../crates/donder-language/src/script/syntax/parser.rs), [data syntax](../crates/donder-language/src/data/mod.rs) and [builtins](../crates/donder-compiler/src/elaborate/builtins.rs) |
| Surface → IR | [Script typing and translation](../crates/donder-compiler/src/elaborate/check/mod.rs), [checked definitions and invocations](../crates/donder-language/src/checked.rs), [application](../crates/donder-compiler/src/operands.rs), [sequence and domains](../crates/donder-compiler/src/stage.rs), [console](../crates/donder-compiler/src/console.rs) and [signal wiring](../crates/donder-compiler/src/composition.rs) |
| IR | [Typed terms and heads](../crates/donder-language/src/ir/mod.rs), [egg terms](../crates/donder-compiler/src/show/expr.rs), [value semantics](../crates/donder-language/src/ir/eval.rs), [ranges](../crates/donder-language/src/ir/interval.rs), [show terms and sorts](../crates/donder-compiler/src/show.rs), [console actions and live bindings](../crates/donder-runtime/src/host/builder/console.rs), [execution annotations](../crates/donder-compiler/src/backend/facts.rs), [closed functions](../crates/donder-compiler/src/backend/function.rs) and [structural fold](../crates/donder-compiler/src/backend/fold.rs) |
| IR → IR | [Rule inventory](../crates/donder-compiler/src/optimize/mod.rs) and the index below |
| Cost | [Function judgment](../crates/donder-compiler/src/work/function.rs), [event algebra](../crates/donder-compiler/src/work/algebra.rs), [observations](../crates/donder-compiler/src/work/infer.rs), [standalone](../crates/donder-compiler/src/work/standalone.rs), [whole show](../crates/donder-compiler/src/extraction.rs), [activity](../crates/donder-compiler/src/extraction/playback.rs), [event weights and memory limits](../crates/donder-compiler/src/work/target.rs), [primitive events](../crates/donder-compiler/src/work/primitives.rs), [live signals](../crates/donder-compiler/src/layout.rs), [image counts](../crates/donder-runtime/src/host/builder/image.rs), [resources](../crates/donder-runtime/src/host/builder/pool/resources.rs), [strips](../crates/donder-runtime/src/host/builder/strips.rs) and [lifetimes](../crates/donder-compiler/src/work/lifetimes.rs) |
| Selection | [Minimum of the complete frontier](../crates/donder-compiler/src/extract.rs) |
| IR → VM | [Storage and words](../crates/donder-compiler/src/backend/emit.rs) and [show placement](../crates/donder-compiler/src/image.rs) over the [structured](../crates/donder-compiler/src/backend/fold/structured.rs) and [pointwise](../crates/donder-compiler/src/backend/pointwise.rs) cases of the IR fold |
| VM | [Instructions](../crates/donder-language/src/vm/mod.rs), [word codec](../crates/donder-language/src/vm/word.rs), [interpreter](../crates/donder-runtime/src/dsl/vm), [image format](../crates/donder-runtime/src/format.rs), [workspace](../crates/donder-runtime/src/workspace.rs) and [playback](../crates/donder-runtime/src/playback.rs) |

## Adding an equality

Start in [rules.rs](../crates/donder-compiler/src/optimize/rules.rs). Add one typed pattern,
its premises and its right-hand side to the `equations!` invocation.
Repeated variables match the same class. The Rust expression returns
an optional typed term. Prove the equality under Donder's missing-value,
rounding and scope rules. Keep profitability in the cost model.

| Scope | Rewrite families |
| --- | --- |
| Show | [Close calls](../crates/donder-compiler/src/optimize/show.rs), [black inputs, signal fusion and mixing](../crates/donder-compiler/src/optimize/signals.rs), [partial application](../crates/donder-compiler/src/optimize/partial.rs), [reuse of closed calls](../crates/donder-compiler/src/programs.rs) |
| Function | [Substitution](../crates/donder-compiler/src/optimize/rebuild.rs), [application](../crates/donder-compiler/src/optimize/application.rs), [fixed frontier](../crates/donder-compiler/src/optimize/fixed.rs), [argument elimination](../crates/donder-compiler/src/optimize/templates.rs), [curves and gradients](../crates/donder-compiler/src/optimize/shape.rs), [neighborhoods](../crates/donder-compiler/src/backend/stencil.rs) |
| Scalar | [RHS normal form](../crates/donder-compiler/src/optimize/normalize.rs), [affine regions](../crates/donder-compiler/src/optimize/affine.rs), [pattern rules](../crates/donder-compiler/src/optimize/rules.rs), [saturation](../crates/donder-compiler/src/optimize/saturate.rs) |
| Execution | [Closure under binders](../crates/donder-compiler/src/optimize/realize.rs), [masking](../crates/donder-compiler/src/backend/cull.rs), [stable compaction](../crates/donder-compiler/src/backend/compact.rs), [placement](../crates/donder-compiler/src/backend/schedule.rs), [fields](../crates/donder-compiler/src/backend/fields.rs), [covers](../crates/donder-compiler/src/backend/kernel.rs), [spatial search](../crates/donder-compiler/src/backend/search.rs), [indexed disks](../crates/donder-compiler/src/backend/spatial.rs), [key projection and offset tiling](../crates/donder-compiler/src/backend/projection.rs), [premises](../crates/donder-compiler/src/backend/premises.rs) |

Source graphs intern terms exactly. During reconstruction the compiler
[normalizes](../crates/donder-compiler/src/optimize/normalize.rs) a node
after its operands. Optional scalar equalities use a bounded egg runner.
Each resulting graph receives one deterministic VM schedule. The cost
interpretation records work and lifetimes without creating instructions.

A show rewrite can specialize a tuple of calls together. Each projection
retains its own arguments, timing and target. The rewrite budgets
constrain which alternatives enter the show graph.

## What counts as a generated implementation

The final egg rebuild freezes the options for a show. Start at the output,
pick one executable member for each reachable signal class, and pick one
tuple per demanded `Calls` class. For example, if two clips both use
`CallAt(0, t)`, both use the same implementation of row zero of `t`.
They still contribute their separate durations. If a fused operator
removes its sole producer, the producer no longer requires a choice.
A template that was never applied to this show cannot be selected.

The target scores the full vector and layout before dominance. `Show::for_each_cost` visits each complete assignment before dominance
filtering. For any discarded cost there is a retained cost no greater
in work, image bytes or workspace bytes. Any loss nondecreasing in
those three arguments therefore attains its minimum on the frontier.
This includes the default order by excess image bytes and then work.
It does not guarantee that the model predicts wall-clock time, or that
a generation budget introduced all mathematically valid alternatives.

## Auditing a choice

1. Start at `check_script` for a standalone definition, or
   [stage.rs](../crates/donder-compiler/src/stage.rs) for a show. An open definition
   has a source observation even when no VM realization fits.
2. Inspect [show.rs](../crates/donder-compiler/src/optimize/show.rs) for the order of the show rules.
   [binder.rs](../crates/donder-compiler/src/optimize/binder.rs) matches one scope and commits its
   equations. Scalar patterns use an egg runner. Generation budgets
   control which equalities are available to later phases.
3. Follow `Show::costs` through [extraction.rs](../crates/donder-compiler/src/extraction.rs). It enumerates
   complete signal and clip choices with one assignment per shared
   class. A bare e-node has no scalar score independent of its children
   and uses. Only complete costs can dominate one another.
4. Follow the selected IDs through [image.rs](../crates/donder-compiler/src/image.rs).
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
an entire small show, emits every candidate in the test harness and
checks each cost, the frontier and the minima under several policies.

See the [compiler guide](effect_compiler.md) and
[cost judgment](cost_semantics.md) for inspection and examples.
