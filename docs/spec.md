# Donder executable specification

Each crate owns its implementation under `src/`. The three language definitions
live in [donder-language](../crates/donder-language/src/lib.rs).

| To inspect | Open |
| --- | --- |
| Surface syntax | [Data](../crates/donder-frontend/src/data/mod.rs), [scripts](../crates/donder-frontend/src/syntax/ast.rs) and [reserved names](../crates/donder-language/src/surface/script/words.rs) |
| Semantic IR | [Expressions and domains](../crates/donder-language/src/ir/mod.rs) and [reference evaluation](../crates/donder-compiler/src/semantics.rs) |
| VM bytecode | [Instructions](../crates/donder-language/src/vm/mod.rs), [words](../crates/donder-language/src/vm/word.rs) and [programs](../crates/donder-language/src/vm/program.rs) |
| Shared meanings | [Types](../crates/donder-language/src/types.rs), [values](../crates/donder-language/src/values.rs), [operations](../crates/donder-language/src/operations.rs) and [sampling](../crates/donder-language/src/sampling.rs) |

## From source to playback

[Elaboration](../crates/donder-frontend/src/lib.rs) checks a library once.
The [project cache](../crates/donder-project-io/src/check_cache.rs) reuses unchanged
definitions. The [show pipeline](../crates/donder-compiler/src/vm/pipeline.rs) chooses
implementations in the context of all retained outputs. Firmware builds omit
the compiler, project model, parser and egglog.

| Subject | Authoritative definitions |
| --- | --- |
| Source | [Script syntax](../crates/donder-frontend/src/syntax/ast.rs), [parser](../crates/donder-frontend/src/syntax/parser.rs), [data syntax](../crates/donder-frontend/src/data/mod.rs) and [builtins](../crates/donder-frontend/src/builtins.rs) |
| Surface → IR | [Script typing and translation](../crates/donder-frontend/src/check/mod.rs), [checked definitions and invocations](../crates/donder-language/src/surface/mod.rs), [application](../crates/donder-compiler/src/compose/operands.rs), [sequence and domains](../crates/donder-model/src/selection/stage.rs), [console](../crates/donder-model/src/selection/console.rs) and [signal wiring](../crates/donder-model/src/selection/composition.rs) |
| IR | [Typed terms and heads](../crates/donder-language/src/ir/mod.rs), [show expressions](../crates/donder-compiler/src/show/expr.rs), [value semantics](../crates/donder-compiler/src/semantics.rs), [ranges](../crates/donder-compiler/src/semantics/interval.rs), [show terms and sorts](../crates/donder-compiler/src/show.rs), [console actions and live bindings](../crates/donder-runtime/src/host/builder/console.rs), [execution annotations](../crates/donder-compiler/src/vm/facts.rs), [closed functions](../crates/donder-compiler/src/vm/function.rs) and [structural fold](../crates/donder-compiler/src/vm/fold.rs) |
| IR → IR | [Rule inventory](../crates/donder-compiler/src/optimize/mod.rs) and the index below |
| Cost | [Function judgment](../crates/donder-compiler/src/vm/cost/function.rs), [event algebra](../crates/donder-compiler/src/vm/cost/algebra.rs), [observations](../crates/donder-compiler/src/vm/cost/infer.rs), [standalone](../crates/donder-compiler/src/vm/cost/standalone.rs), [show memory](../crates/donder-compiler/src/vm/extraction.rs), [node weights](../crates/donder-compiler/src/optimize/mod.rs), [memory limits](../crates/donder-compiler/src/cache.rs), [primitive events](../crates/donder-compiler/src/vm/cost/primitives.rs), [live signals](../crates/donder-compiler/src/vm/layout.rs), [image counts](../crates/donder-runtime/src/host/builder/image.rs), [resources](../crates/donder-runtime/src/host/builder/pool/resources.rs), [strips](../crates/donder-runtime/src/host/builder/strips.rs) and [lifetimes](../crates/donder-compiler/src/vm/cost/lifetimes.rs) |
| Selection | [Additive cost and tie breaking](../crates/donder-compiler/src/optimize/extract.egg), [witness encoding](../crates/donder-compiler/src/equations.rs), [signal and tuple roots](../crates/donder-compiler/src/optimize/extract.rs) |
| IR → VM | [Storage and words](../crates/donder-compiler/src/vm/emit.rs) and [show placement](../crates/donder-compiler/src/vm/image.rs) over the [structured](../crates/donder-compiler/src/vm/fold/structured.rs) and [pointwise](../crates/donder-compiler/src/vm/pointwise.rs) cases of the IR fold |
| VM | [Instructions](../crates/donder-language/src/vm/mod.rs), [word codec](../crates/donder-language/src/vm/word.rs), [interpreter](../crates/donder-runtime/src/dsl/vm), [image format](../crates/donder-runtime/src/format.rs), [workspace](../crates/donder-runtime/src/workspace.rs) and [playback](../crates/donder-runtime/src/playback.rs) |

## Adding an equality

Choose the kind of equality first. Prove it under Donder's missing-value,
rounding and scope rules.

- **One normal form.** Add a directed rule to the relevant `.egg` file below.
  The input relation describes one match. Its `q` identifies the query.
  `Offer` gives a priority and a replacement over local operands `A`, `B`,
  and so on. Lower priorities win. Conflicting results at one priority
  are errors, even if another priority wins. For example, both order
  proofs can hold on an empty loop interval. Give overlapping rules
  distinct ranks when their replacements differ. For a new fact or
  action constructor, add the typed binding in
  [directed.rs](../crates/donder-compiler/src/optimize/directed.rs).
- **Competing expressions.** In [scope.egg](../crates/donder-compiler/src/optimize/scope.egg),
  equate existing terms with `rewrite` or produce a `Candidate` with a
  priority and a normalized ground term. Repeated variables match the same
  class. A scalar constructor carries the exact operator tag. For example
  `(BinaryOp $Add x y)` matches addition. `proofs` runs to a fixed point
  within a round. Any recursion there must have a decreasing measure.
  [Native primitives](../crates/donder-compiler/src/optimize/primitives.rs)
  build results in their original binder. Use `Ref` to fetch a term only
  after the structural match. Put any operation that may fail in a guard.
  The [cost rules](../crates/donder-compiler/src/optimize/extract.egg)
  decide which admissible witness wins.
- **Whole-show equivalence.** Add a typed fact in [show.rs](../crates/donder-compiler/src/show.rs)
  and its equality to [show.egg](../crates/donder-compiler/src/optimize/show.egg).
  Keep event identity and timing on the original clip sites.

| Scope | Rule families |
| --- | --- |
| Show | [Signals and fusion](../crates/donder-compiler/src/optimize/signals.egg), [shared applications](../crates/donder-compiler/src/optimize/specialize.egg), [closure and congruence](../crates/donder-compiler/src/optimize/show.egg) |
| Function | [Arguments, automation and resource shapes](../crates/donder-compiler/src/optimize/binding.egg), [branch pruning, fixed frontier and stencils](../crates/donder-compiler/src/optimize/rebuild.egg), [residual formals](../crates/donder-compiler/src/optimize/specialize.egg) and [typed substitution](../crates/donder-compiler/src/optimize/substitution.rs) |
| Scalar | [Normal forms](../crates/donder-compiler/src/optimize/normalize.egg), [affine regions](../crates/donder-compiler/src/optimize/affine.egg), [numeric proofs and scoped equations](../crates/donder-compiler/src/optimize/scope.egg) |
| Ordered folds | [Support, masking and stable compaction](../crates/donder-compiler/src/optimize/strip.egg), [numeric proofs](../crates/donder-compiler/src/optimize/support.rs) |
| VM | [placement](../crates/donder-compiler/src/vm/schedule.rs), [fields](../crates/donder-compiler/src/vm/fields.rs), [covers](../crates/donder-compiler/src/vm/kernel.rs), [spatial search](../crates/donder-compiler/src/vm/search.rs), [indexed disks](../crates/donder-compiler/src/vm/spatial.rs), [key projection and offset tiling](../crates/donder-compiler/src/vm/projection.rs), [premises](../crates/donder-compiler/src/vm/premises.rs) |

[Lowering](../crates/donder-compiler/src/lower.rs) interns source operations
as [native egglog values](../crates/donder-compiler/src/optimize/terms.rs).
A substitution binds the operands in their new lexical scope before
[normalizing](../crates/donder-compiler/src/optimize/normalize.rs) each
application. Only the result gets an address in the ordered view.
The [scope driver](../crates/donder-compiler/src/optimize/saturate.rs)
indexes these values for bounded saturation and additive selection.
The VM schedules closed bodies and checks target constraints before
emission. Instruction selection may cover several IR nodes with one
instruction. It leaves the closed IR unchanged.

A show rewrite can specialize a tuple of calls together. Each projection
retains its own arguments, timing and target. The rewrite budgets
constrain which alternatives enter the show graph.

The signal, fusion and specialization rules all match the original
environment. The compiler submits their equations together and runs
`show.egg` to a fixed point. Only signals and tuples of calls can
merge. Each clip has a unique occurrence ID. Two clips stay distinct
even if their applications become equal. The show has one root.

The domain of an `Apply` retains the checked declaration kind. An operator
remains a signal even if specialization removes its last input. An effect
takes no signal inputs and has sort `Call`. The compiler interns each such
row as a ground value with all its arguments in order. The `Closed` and
`Position` relations join on the original environment. The resulting
`Projected(source, tuple, i)` identifies the row to use for a clip.
Egglog selects one implementation for the whole tuple.

A tuple, a layer and black each use a `ShowAtom` keyed by the interned
expression. The atom itself can merge. A mix or operator uses the classes
of its signal inputs in order, so a parent can see its children's
equalities. The compiler reads the resulting classes once and prices
admissible witnesses in the same database.

## What counts as a generated implementation

The final egglog rebuild freezes the options for a show. Start at the output,
pick one executable member for each reachable signal class, and pick one
tuple per demanded `Calls` class. For example, if two clips project row
zero of the same tuple, both use the same implementation of that row.
They still contribute their separate durations. If a fused operator
removes its sole producer, the producer no longer requires a choice.
A template that was never applied to this show cannot be selected.

Egglog minimizes the positive additive score of admissible implementations.
The VM measures the selected show's image and workspace. An oversized
show fails admission even if another assignment could fit. The score
approximates work, and the search budgets bound the generated set.

## Auditing a choice

1. Start at `check_script` for a standalone definition, or
   [stage.rs](../crates/donder-model/src/selection/stage.rs) for a show. An open definition
   has a source observation even when no VM realization fits.
2. Inspect [show.rs](../crates/donder-compiler/src/compose/show.rs) for the order of the show rules.
   [Rebuilding](../crates/donder-compiler/src/optimize/rebuild.rs) materializes
   substitutions and the [scoped rules](../crates/donder-compiler/src/optimize/scope.egg)
   propose alternatives. Generation budgets govern which matches enter the graph.
3. Follow the [signal and tuple witnesses](../crates/donder-compiler/src/optimize/extract.rs)
   into the [egglog cost rules](../crates/donder-compiler/src/optimize/extract.egg).
   A tuple contributes the sum over its demanded projections. The
   [VM planner](../crates/donder-compiler/src/vm/extraction.rs) checks the memory
   required by the selected witnesses.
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
