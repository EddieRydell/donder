# Donder executable specification

Begin with [the show pipeline](compiler/pipeline.rs). It owns the order
of phases. The four library manifests point here so firmware builds can
omit the host compiler, project model, parser and egg.

| Subject | Authoritative Rust definitions |
| --- | --- |
| Source | [Script syntax](surface/script/syntax/ast.rs), [parser](surface/script/syntax/parser.rs), [data syntax](surface/data/mod.rs) and [builtins](surface_to_ir/builtins.rs) |
| Surface → IR | [Script typing and translation](surface_to_ir/mod.rs), [application](surface_to_ir/application.rs), [sequence and domains](surface_to_ir/sequence.rs), [console](surface_to_ir/console.rs) and [signal wiring](surface_to_ir/show.rs) |
| IR | [Typed terms and heads](ir/mod.rs), [egg terms](ir/expr.rs), [value semantics](ir/eval.rs), [ranges](ir/interval.rs), [show terms and sorts](ir/show.rs), [console actions and live bindings](ir/console.rs), [execution annotations](ir/schedule.rs), [closed functions](ir/function.rs) and [structural fold](ir/fold.rs) |
| IR → IR | [Rule inventory](ir_to_ir/mod.rs) and the index below |
| Cost | [Function judgment](cost/function.rs), [event algebra](cost/algebra.rs), [observations](cost/infer.rs), [standalone](cost/standalone.rs), [whole show](cost/show.rs), [live signals](cost/layout.rs), [image counts](cost/image.rs), [resources](cost/resources.rs), [strips](cost/strips.rs) and [lifetimes](cost/lifetimes.rs) |
| Selection | [Minimum of the complete frontier](compiler/extract.rs) |
| IR → VM | [Storage and words](ir_to_vm/mod.rs) and [show placement](ir_to_vm/show.rs) over the [structured](ir/structured.rs) and [pointwise](ir/pointwise.rs) cases of the IR fold |
| VM | [Instructions](vm/types/bytecode.rs), [word codec](vm/types/word.rs), [interpreter](vm/dsl/vm), [image format](vm/format.rs), [workspace](vm/workspace.rs) and [playback](vm/playback.rs) |

## Adding an equality

Start in [equations.rs](ir_to_ir/equations.rs). Add one typed pattern,
its premises and its right-hand side to the `equations!` invocation.
Repeated variables match the same class. The Rust expression returns
an optional typed term. Prove the equality under Donder's missing-value,
rounding and scope rules. Keep profitability in the cost model.

| Scope | Rewrite families |
| --- | --- |
| Show | [Close calls](ir_to_ir/show.rs), [black inputs, signal fusion and mixing](ir_to_ir/signals.rs), [partial application](ir_to_ir/partial.rs), [reuse of closed calls](ir_to_ir/cache.rs) |
| Function | [Substitution](ir_to_ir/substitute.rs), [application](ir_to_ir/application.rs), [fixed frontier](ir_to_ir/frontier.rs), [argument elimination](ir_to_ir/specialize.rs), [curves and gradients](ir_to_ir/shape.rs), [neighborhoods](ir_to_ir/stencil.rs) |
| Scalar | [RHS normal form](ir_to_ir/normalize.rs), [affine regions](ir_to_ir/affine.rs), [pattern rules](ir_to_ir/equations.rs), [saturation](ir_to_ir/saturate.rs) |
| Execution | [Closure under binders](ir_to_ir/realize.rs), [masking](ir_to_ir/masks.rs), [placement](ir_to_ir/schedule.rs), [fields](ir_to_ir/fields.rs), [covers](ir_to_ir/covers.rs), [spatial search](ir_to_ir/search.rs), [premises](ir_to_ir/premises.rs) |

The ordinary source graph only interns terms. An egg rule can bind a
whole scope with a typed Rust applier. Within that scope, ordered
equations use an egg `Applier` to merge the new spelling with its
normal witness. Optional equalities use a bounded runner over
the same constructors. The normalizer never compares costs. For example,
`0 + i` and `i + 0` stay in the class of the integer `i`. The closed
graph retains the witness and drops the construction tables.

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

`Show::for_each_cost` visits each complete assignment before dominance
filtering. For any discarded cost there is a retained cost no greater
in work, image bytes or workspace bytes. Any loss nondecreasing in
those three arguments therefore attains its minimum on the frontier.
This includes the default order by excess image bytes and then work.
It does not guarantee that the model predicts wall-clock time, or that
a generation budget introduced all mathematically valid alternatives.

## Auditing a choice

1. Start at `check_script` for a standalone definition, or
   [sequence.rs](surface_to_ir/sequence.rs) for a show. An open definition
   has a source observation even when no VM realization fits.
2. Inspect [show.rs](ir_to_ir/show.rs) for the order of the show rules.
   [binder.rs](ir_to_ir/binder.rs) matches one scope and commits its
   equations. Scalar patterns use an egg runner. Generation budgets
   control which equalities are available to later phases.
3. Follow `Show::costs` through [show.rs](cost/show.rs). It enumerates
   complete signal and clip choices with one assignment per shared
   class. A bare e-node has no scalar score independent of its children
   and uses. Only complete costs can dominate one another.
4. Follow the selected IDs through [show.rs](ir_to_vm/show.rs).
   `Choice::program` encodes on first use. The VM has no optimization
   pass over the resulting instructions.

The cost judgment reads the closed IR and its retained domain. Branch
destinations, case order, co-produced fields and neighboring samples have
already been determined by the scheduling rules. The structural fold has
a resource interpretation and a writing interpretation. The former
accumulates symbolic work, control, lifetimes and sizes. The latter
constructs instruction values for a selected program. The show judgment counts section lengths without a trial
builder. Both use the same resource identities and alignment rules.

The [instruction table](vm/types/bytecode.rs) generates both
`Instruction` and the required methods of `InstructionSet`. Adding
an opcode requires its cost action in `impl InstructionSet for Measure`.
The library test `library_costs_match_baseline_and_optimized_bytecode`
checks the predicted events against decoded words for every bundled
definition. `joint_substitution_preserves_the_other_arguments_of_each_call`
checks the graph before any pricing or encoding.
The [exhaustive test](compiler/exhaustive.rs) independently enumerates
an entire small show, emits every candidate in the test harness and
checks each cost, the frontier and the minima under several policies.

See the [compiler guide](../../docs/effect_compiler.md) and
[cost judgment](../../docs/cost_semantics.md) for inspection and examples.
