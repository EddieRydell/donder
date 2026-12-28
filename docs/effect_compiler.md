# Effect compiler

The [effect language](effect_language.md) and the selected show have one
production path. `Compiler::compile` takes the `CheckedShow` returned by
`project.show(id, retain)?.program()` and produces a `PreparedShow` for
the runtime. Compilation runs on one thread.

| Representation | What it contains | Owner |
| --- | --- | --- |
| Checked surface language | Typed declarations, helper calls, tuples, local bindings, invocations and the selected show | [Frontend](../crates/donder-frontend/src/check/mod.rs), [checked syntax](../crates/donder-language/src/surface/mod.rs) and [model selection](../crates/donder-model/src/selection/stage.rs) |
| Semantic IR (`ir::Arena` + AOT `oatlog` + show DAG) | Hash-consed lexical DAG with compositional types/domains/bounds, directed Rust normalizer/binder, AOT-compiled `oatlog` equality saturation (`donder-esat`) with in-e-graph culling/stencils (`cull.rs`) and multi-witness DAG extraction (`dag_extract.rs`), and pure-Rust whole-show congruence (`show.rs`) | [IR](../crates/donder-language/src/ir), [Arena](../crates/donder-compiler/src/ir/mod.rs) and [rule index](spec.md#adding-an-equality) |
| VM bytecode | Scheduled, addressed instructions with bindings, playback resources and output routes | [Encoder](../crates/donder-compiler/src/vm/emit.rs), [show builder](../crates/donder-compiler/src/vm/image.rs) and [word codec](../crates/donder-language/src/vm/word.rs) |

The [effect calculus](effect_calculus.md) defines the observation to
preserve. Source validity, equality, cost and target admission answer
different questions. The editor can check a definition that exceeds VM
limits. A real-arithmetic identity can change rounding. A cheaper witness
can require more simultaneous registers.

The [production entry point](../crates/donder-compiler/src/vm/prepare.rs)
imports checked inputs and retains physical handles for the builder.
[Lowering](../crates/donder-compiler/src/ir/lower.rs), [binding](../crates/donder-compiler/src/ir/bind/mod.rs) and
[show routing](../crates/donder-compiler/src/compose/show.rs) run directly over the hash-consed
[`ir::Arena`](../crates/donder-compiler/src/ir/mod.rs).
Batched AOT-compiled [oatlog equality saturation](../crates/donder-esat/src/engine.rs)
optimizes lexical bodies in transient e-graphs—including in-e-graph
[stencils, guards, and prefix compaction](../crates/donder-compiler/src/optimize/cull.rs)
with [multi-witness DAG extraction](../crates/donder-compiler/src/optimize/dag_extract.rs).
The [VM backend](../crates/donder-compiler/src/vm/candidates.rs)
schedules each requested body candidate, including alternate literal placements.
[Whole-show extraction](../crates/donder-compiler/src/optimize/extract.rs)
chooses the show over [`show.rs`](../crates/donder-compiler/src/show.rs) congruence classes
from the implementations that fit. The [pipeline](../crates/donder-compiler/src/vm/pipeline.rs)
then checks the complete layout and encodes the winning functions.

### Where control crosses the boundary

1. [Import](../crates/donder-compiler/src/compose/operands.rs) lowers
   checked definitions into [`ir::Arena`](../crates/donder-compiler/src/ir/mod.rs),
   binds invocations through [`ir::bind`](../crates/donder-compiler/src/ir/bind/mod.rs)
   (memoizing whole-call effect packaging, instantiation templates,
   control-freeze steps and residual projections on `Database`), and records show nodes in `Addresses`.
   [Show routing](../crates/donder-compiler/src/compose/show.rs) resolves
   signal compaction, bypass elimination, packaging and 4-step
   exclusive-producer fusion on `Arena`, recording closed `Lambda`,
   `Slots`, `Invoke`, and equivalence edges directly in `self.show`.
2. [Specialization](../crates/donder-compiler/src/compose/specialize.rs)
   groups closed calls into families, builds the shortlist, and schedules
   budgeted specialization waves. Each wave batches uncached bodies into
   [batched oatlog equality saturation](../crates/donder-compiler/src/optimize/search.rs),
   which performs algebraic search, [stencil/guard/compaction synthesis](../crates/donder-compiler/src/optimize/cull.rs),
   and [multi-witness extraction](../crates/donder-compiler/src/optimize/dag_extract.rs)
   to yield `[guarded?, base, packed?]` candidates for
   [`place_selected`](../crates/donder-compiler/src/database.rs).
3. [Closing the show](../crates/donder-compiler/src/show.rs) validates
   show signatures and runs union-find congruence over signals and
   `Calls` tuples. [Extraction](../crates/donder-compiler/src/optimize/extract.rs)
   checks physical feasibility and runs additive Bellman-Ford selection
   over the frozen show groups, emitting diagnostics if any root lacks an
   admissible witness.
4. [Virtual registers](../crates/donder-compiler/src/vm/registers.rs) assign
   self-contained physical register graphs directly from `ir::Arena`
   (including precomputed pattern facts and lexical scores). The VM
   schedules and encodes instructions purely from those graphs.
   [Builder addresses](../crates/donder-compiler/src/show/row.rs)
   decode one show node at a time. The [compiler](../crates/donder-compiler/src/lib.rs)
   drops `self.show` after each request while keeping immutable `Arena`
   and placement caches across edits.

## Inspect a program

Use the production API to compile a checked selection.

```rust,ignore
let selected = project.show(show_id, retain)?;
let mut compiler = donder_compiler::Compiler::new(donder_compiler::VmTarget {
    image_limit: None,
    workspace_limit: Some(128 * 1024),
});
let prepared = compiler.compile(selected.program())?;
```

Enable `tooling` for standalone definitions, reference evaluation,
listings, resource and work diagnostics. The [reference evaluator](../crates/donder-compiler/src/semantics.rs)
interprets checked surface expressions. `compile_baseline` requests
mandatory legalization and an ordinary VM placement. `compile_definition`
also considers that placement when an optimized open definition could
exceed storage. Both use the same native language and VM backend.
For explicit standalone limits use `VmTarget::compile_definition` or
`VmTarget::compile_application`.
`work-trace` adds playback counters.

## Syntax and checking

`syntax` holds the lexer, the recursive-descent parser and an untyped AST with
byte spans. A syntax error abandons its declaration and parsing resumes at the
next, so one source can report several errors. `param`, `input` and `sample`
are reserved only where a declaration member starts.

`check` resolves names and types and constructs typed surface expressions; every
language diagnostic points at the AST span that produced it. VM admission
reports limits on the requested application, including its definition and clip ID where available. Integers widen to floats in
arithmetic, arguments, annotated lets and `if` branches. A guard or `if` arm in
a skippable position carries an *outcome*: whether it holds a value, and the
value. A skipped branch has no value at all, so a reduction filter reads the
guarded value without a redundant choice, and a `sample` block chooses black.
Array literals exist only while they are indexed or measured.

The surface vocabulary lives in `script/words.rs` and `reducer.rs`. The frontend's
`builtins.rs` connects typed identities to signatures and operations. These tables drive name
resolution, type checking, editor analysis and the generated [builtin
reference](effect_builtins.md). A builtin function lists its signatures with
real argument and result types, each naming the IR operation it lowers to.
The checker resolves a call generically: of the signatures with as many
arguments as the call, it takes the one the arguments fit with the fewest
floats rounded down to ints, then the fewest ints widened to floats. So `min`
and `clamp` choose int operations when every argument is an int. A builtin
marked as repeating takes more arguments than its longest signature by folding
them left through it. Builtins without an instruction of their own
(`fract`, `sign`, `step`, `is_nan`, `smoothstep`, `radians`, ...) name a small
expansion function that builds them from other operations. A context value's
row names the IR context it reads (or a constant such as `PI`), and gives the
context's type.

During checking (`check/tuples.rs`), a value is one surface
node or a tuple of values, so a tuple is split into its items before any IR is
built. Operators and builtins of numbers apply item by item, a function's
tuple argument takes one parameter slot per item, and a reduction whose body
produces a tuple checks the body again in one loop per item, `max` and `min`
taking the other items with `first` where the compared item reaches its best.

The check can also record every name it declares and resolves. Editor analysis
(`analysis/script.rs`) runs that one check over a partial parse, so hover,
navigation, rename, outline and semantic tokens come from the checker's own
name resolution; a declaration with errors is still checked for its names.
Its diagnostics cover syntax and checking. VM limits apply when an executable is requested.

A helper application produces one `Call` per result leaf. The checker binds
the function's arguments, checked in the caller, as the body's only names.
Each leaf keeps the ordered actuals and its bound result. Equal calls share
nodes by hash-consing. Lowering follows the bound result. Every function body is also checked once on its own
with arguments of unknown value, so
an unused function cannot hide errors. Recursion is reported when a function
would inline itself.

[Range analysis](../crates/donder-compiler/src/ir/analysis.rs)
starts with literals, declared parameter ranges and builtins such as
`rand` and `intensity`. Integer arithmetic wraps. A range that may wrap
spans every integer. An unknown extent can still execute as an ordinary
reduction.

## IR

[Lowering](../crates/donder-compiler/src/ir/lower.rs)
walks the checked body once, interning each node into the hash-consed
[`ir::Arena`](../crates/donder-compiler/src/ir/mod.rs) where type, domain,
stage, free-binder set and interval bounds are inferred compositionally on
interning. A checked helper call supplies its bound result. The
declaration table associates a checked definition with its lexical root,
environment and signal arity.

`Term` (represented in Rust as hash-consed `ir::Op` / `TermId` and in
transient search e-graphs by `oatlog` `Term`) is the sole expression
sort. A term names exact syntax, including the order and multiplicity of
its operands. During batched equality saturation in
[`engine.rs`](../crates/donder-esat/src/engine.rs),
`Term` is the native AOT-compiled e-graph sort: unions, congruence,
`:subsume` simplifications, eager `TermMeta` analysis (type, min-stage,
bounds, iteration counts and float literals),
and Bellman-Ford extraction run directly on `Term` inside isolated
transient batch e-graphs, keeping competing rewrites scoped to a batch
without polluting the persistent `Arena` or show DAG.

| Native sort or constructor | Meaning |
| --- | --- |
| `Local`, `Inputs`, `Interface` | A declaration scope, an invocation with its supplies, and the calling convention of a closed function |
| `Const`, `Param`, `Integral`, `Context` | Typed literal, parameter slot, parameter integral and builtin observation |
| `Unary`, `Binary`, `Ternary`, `Quaternary` | Scalar, color, resource and mark operations. Types distinguish cases such as integer and real division. |
| `Choose`, `Switch` | Boolean choice and one arm per enum option. Multiple options can name the same arm. |
| `Items`, `Pick` | Local array and clamped item selection |
| `Index`, `Fold`, `Absent` | A distinct binder with bounds, a reduction with its body, filter and default, and the omitted-operand marker. An absent operand differs from a missing number. |
| `Read`, `Scan`, `Neighbor`, `Tap` | Addressed signal read, per-fixture trail, bound neighbor and factored stencil contribution |
| `ApplyIn`, `Bound` | A lexical application and its bound body, each with an environment, arity and actual values |
| `Lambda`, `Invoke`, `BoundArguments`, `Slots` | A lexical function in the show, an application, checked supplies and the residual argument pack |
| `Placement`, `Timing`, `Snapshot` | Target, context, declaration kind, event interval and console observations |
| `Calls`, `Execute` | A tuple of applications and a closed function with its parameter projection and literal placement |
| `Clip`, `Layer`, `Mix`, `Black`, `Show` | Retained sites, signals, output and independently observable declarations |

[Compositional analysis](../crates/donder-compiler/src/ir/analysis.rs)
derives types, variation domains, free binders and interval bounds in O(1)
per interned node from children, formal slots and the language's static
scalar signatures. It applies equally to terms created by lowering,
binding and post-search reconstruction. A parameter names its environment
and ordinal. A loop index also records its declaration scope and binder
ordinal. Two loops with identical limits can have different indices. A
fold removes its own index from the set of free indices and keeps any
outer dependencies.

| Domain bit | Varies with |
| --- | --- |
| `PARAM` | Fixed parameters, clip duration and a known pixel count |
| `TIME` | Query time, progress, frame and automated observations |
| `INPUT` | Logical live input identity, excluded from constant specialization |
| `TARGET` | Target run, mixed fixture count and target bounds |
| `GROUP` | Extrema over an observed set of pixels, one strip on this VM |
| `PIXEL` | Pixel position and geometry |
| `SIGNAL` | Upstream signal sample |

Most operations join their operands' domains. A loop index varies with
its bounds. A group extremum binds the pixel axis. The stages in order
are preparation, query, target, strip and pixel.

The [optional number rules](effect_calculus.md#optional-numbers-and-optional-contributions)
track bounds and possible absence together. Component queries reuse the
same transfer functions with the relevant RGB projection. A guard or
branch can refine these facts locally. Branch facts never become global
facts about shared nodes. Affine-region collection and guarded product
reassociation move uniform arithmetic out of pixel loops. Real-number
algebra may change floating-point rounding, including the bits of random
seeds and the decisions of discontinuous operations. Exact visual identity
with a differently optimized program is not guaranteed.

[Directed normalization](../crates/donder-compiler/src/ir/normalize.rs)
walks an `Arena` DAG bottom-up in a single memoized pass, applying
confluent simplifications (`legal`, scalar identities, comparisons,
reductions, resource-shape rules) to a fixed point. For example, moving a
literal to the right lets `0 + x` and `x + 0` reach the same identity
rule. Both map to `x` before equality saturation ever runs.

The [compiler](../crates/donder-compiler/src/lib.rs) owns one persistent
[`Database`](../crates/donder-compiler/src/database.rs) holding the
append-only `ir::Arena` and structural bind/package/search/placement
caches. Event IDs, show nodes, signal equivalences, specialization
families, VM placements and selected show witnesses live in `self.show`
for one build. `finish` drops `self.show` after success or error while
retaining the immutable `Arena` and placement caches across edits.


The rules cover the following cases.

- constants via the primitive functions in `donder_language::sampling`.
  Partial evaluation defers context, signal reads and general transcendentals.
  The source interpreter supplies these from observations and playback math.
- identities such as `x + 0`, `x * 1`, adding black and equal choice arms.
  Zero annihilates a product only with a finite other operand. Black is
  the seed of color maximum. It can change negative channels even in a
  singleton fold. Missing channels participate in comparisons.
- HSV at zero value and finite saturation has zero chroma and produces
  black for any hue. The fused `Recolor` kernel also handles zero
  intensity explicitly. For example, RGB (−1, 0, 0) has saturation
  zero by definition. Reconstructing chroma as maximum minus minimum
  in this case would incorrectly give one.
- reciprocal multiplication for a finite nonzero constant with a finite
  reciprocal;
- `value_or(x, y)` whose every choice is `y` or missing into `y`;
- a choice on `a && b` or `a || b` becomes nested choices on `a` and then `b`, so
  the second test is evaluated only when it decides;
- a switch on a known option is its arm, and one whose arms are all equal is
  that arm;
- reductions over an empty range, with an identity body, or with a body that
  does not read the index;
- what ranges decide: a number its operands' ranges pin to one finite value
  (`0 * x` and `0 / x` for a finite, nonzero `x`), a comparison every value
  in the ranges agrees on (`rand(..) < 0.0` is false), and a value mixed with
  itself by a finite weight. Comparisons widen the range of float arithmetic by
  more than 32-bit rounding, since ranges are kept in 64 bits.

Instantiation, black inputs, fusion and slot preparation live in
[`ir::bind`](../crates/donder-compiler/src/ir/bind.rs).
Each result is specific to its environment and call frame. Substituting
black uses exact bounds for fixed integer slots. An integer sum is bounded by the product of
its term interval and its possible contribution counts, widened to the
full integer range on possible wrap. If a loop spans zero and its only
filter is the interned neighborhood validity check, the current pixel
witnesses at least one contribution. This proves the positive denominator
of a normalized blur even at a fixture boundary.

## Applications

`check_script` produces a `CheckedDefinition` for each declaration.
The declaration kind distinguishes an effect from a zero-input operator.
An `Invocation` binds the definition to validated values and automation.
[Import](../crates/donder-compiler/src/compose/operands.rs) supplies
the parameter values, driver metadata and any fixed duration and pixel
count, and [instantiation](../crates/donder-compiler/src/ir/bind.rs)
constructs the terms that observe them.
Automation is ordinary IR. An automated parameter becomes its binding's
value, computed from `PARAM` slots of the binding (its start and the inverse
of its duration in seconds, its range, and its normalized curve) and from the
query: its position is `(time + origin - start) * inverse`, where `origin` is
the show time the invocation's `time` counts from. A float is the range mixed
by the curve there, an int that rounded, a bool whether the curve is at least
a half, and an enum the option the curve picks. Its integral is the range's
least value times `time`, plus the range times the duration times the curve's
integral since the origin. A curve parameter is a window of its curve, held
already in its range: each query of it, pushed through the choices and array
items that pick it, reads the curve shifted by the position (a sample at
`x + position`, an integral as a difference, crossings at or after the
position). A console supplies the value, integral base, last update time
and optional starting snapshot as logical inputs. The integral is
`base + value * (origin + time - since)` less that snapshot. The VM reads
these observations once per query. Image accounting and emission resolve
input identities through the current show's placement table.

[Sampling data](../crates/donder-compiler/src/compose/shape.rs) supplies
the first point and segment coefficients from the playback tables.
[Resource-shape normalization](../crates/donder-compiler/src/ir/normalize.rs)
inspects table profiles, proves shape and order, and chooses applicable identities.
A single point ignores the query position. A flat multi-point table
still observes a missing position. A strictly increasing two-point
curve gives `base + slope * clamp(x, start, end)`. Its crossing within
the segment is `bias + value * scale`. A two-stop linear RGB gradient
gives `mix(first, last, clamp((x - start) * inverse, 0, 1))`.
Coefficients are ordinary slots. The rules fold coefficients equal to
0, 1 or −1 and discard resource slots with no remaining uses.

A selector fixed for one invocation can eliminate an arm even when
the result varies at playback. Preparation evaluates a choice fixed
as a whole. The bound rules can also determine a loop's limits.

`Residual::lower` returns the program (a `Program`: bytecode and its signal
input count) and its parameter values, unbound. A marks parameter that reads
a live collection (`AutomationMapping::LiveMarks`) is a `TIME` leaf whose
value names the collection: playback reads the collection's marks as they
arrive, measured from the invocation's origin, so nothing reads its contents
or length at preparation. A reduction over that collection uses its current length at playback.

## Global signal graph

The model [selects sites](../crates/donder-model/src/selection/stage.rs)
and [connects signals](../crates/donder-model/src/selection/composition.rs)
in declaration order. A native `Show` has one output and a sequence of
retained layers and clip sites, including dormant console voices. Equal
calls can share an implementation. Each clip keeps its own identity,
timing, target and snapshot writes. Console routing and live storage
stay with the physical [builder](../crates/donder-runtime/src/host/builder/console.rs).

1. [Show routing](../crates/donder-compiler/src/compose/show.rs) starts at
   the output. An empty or disabled layer is black. Routing drops black
   mix inputs and combines the rest in order.
2. [Port compaction and linking](../crates/donder-compiler/src/ir/bind.rs)
   bind black inputs, drop unused ports and renumber distinct live
   signals, including addressed reads and scans. A direct read of the
   current pixel can use the upstream signal. Eliminating a black
   operator requires an unconditional result. A separately proved
   response to all-black inputs lets playback skip that operator on
   black frames.
3. Routing counts uses by port on the resolved output. A single consumer
   can inline a producer at a single current-pixel read. Fusion relocates
   slots, ports and binders, joins the frames, and closes the new body.
   Both alternatives remain available via `equivalents` in [`show.rs`](../crates/donder-compiler/src/show.rs). The
   four fusion steps prefer earlier sites and then earlier ports.
4. Extraction follows the winning edges. The VM visits those edges
   in dependency order, counts users for buffer lifetimes, and binds
   each selected execution to its own argument values.

## Fixed expressions and parameter slots

The [frame evaluator](../crates/donder-compiler/src/ir/eval.rs)
derives a value under an explicit frame on demand. A known missing
number is a value. An unknown result returns `None`. A fixed fold
can run for up to 32,768 iterations during preparation. This limit
never truncates a playback loop.

[Binding and packaging](../crates/donder-compiler/src/ir/bind.rs)
settle fixed controls, normalize the live arm and tighten loop bounds
(deriving shared indices).
Capture identifies fixed values used directly by dynamic expressions
(stopping top-down at the maximal closed frontier). These values become
ordered parameter slots. A fixed divisor can supply a reciprocal slot.
Two clips with different values can use the same resulting body.
The image builder interns identical encoded words and resource handles.
Live values and voice state occupy separate storage.

### Which values become instructions?

Consider three calls that share a frequency and differ in phase. A
single specialization can fix the frequency and leave a phase slot in
each call. In a listing, look for calls with the same execution and
different `Slots` values.

[Specialization](../crates/donder-compiler/src/compose/specialize.rs)
groups effect calls by closed function (while an operator competes with
its signal inputs attached), builds a shortlist of up to eight joint
zero/one patterns and eight further patterns from shared values and whole
argument tuples, substitutes all assignments together on `ir::Arena`,
normalizes, and projects the remaining live slots via
[`ir::facts::live_slots`](../crates/donder-compiler/src/ir/facts.rs).
Eliminating a branch can remove its other inputs.

Specialization orders families by exposure and static trip counts, with
the [generation limits](cost_semantics.md#whole-show-extraction) applied
to the product of alternatives, and compiles conservative budget waves in
batches through [`search::optimize_bodies`](../crates/donder-compiler/src/optimize/search.rs)
and [`Database::place_selected`](../crates/donder-compiler/src/database.rs).

A `Calls` tuple groups effects that can use the same substitutions.
`CloseCall` and `Position` associate each source application with its
tuple and row. Rewriting the tuple preserves the other arguments, event
identity and timing of every projection.

### Choosing a whole show

The [show congruence pass](../crates/donder-compiler/src/show.rs) merges
groups of equal signals or equal-length tuples. Signal congruence
respects the order and multiplicity of input groups. A black signal can
use only the black witness. Other eligible signals are active nonempty
layers, binary mixes and closed operators without black inputs.

[Whole-show extraction](../crates/donder-compiler/src/optimize/extract.rs)
checks physical feasibility per execution and computes additive fees from
the precomputed lexical scores in [`ir::facts`](../crates/donder-compiler/src/ir/facts.rs).
A failed placement has no fee. Repeated signal edges pay separately. The
score uses arbitrary-precision integers even when the selected VM program
fits in a small image. Each demanded tuple chooses one witness for all
its projections, paying once per distinct demanded position. Extraction
runs Bellman-Ford relaxation over the frozen show groups before
breaking ties by builder order. Duration and geometry do not alter the
scores. Starting at the roots it records `choices` only for needed
implementations. If a root lacks a price it identifies the failed clip or
demanded operator.

The [VM planner](../crates/donder-compiler/src/vm/extraction.rs) uses the
[layout rules](../crates/donder-compiler/src/vm/layout.rs) to count the
sections, bindings, shared resources and peak live signals actually
retained by the chosen derivation. VM admissibility is checked before
selection. Exact total image and workspace limits are enforced afterward
using `Compiler::new(VmTarget { ... })`. The approximate score never
changes these resource judgments. The compiler reports a capacity error
if the selected show exceeds a limit, even if another derivation would fit.

Only winning executions need instruction streams. Within a build each
execution owns its physical resource judgment and, when selected, its
encoded program. An edit starts a fresh show with fresh placements and
resource judgments. Listings include the additive score and separate
diagnostic work estimates.

### Bounded equality saturation

A standalone definition uses the entire declared parameter domain. A
concrete call checks the reachable body after rewriting. For example a
table of up to 200 entries can be legal at a call known to use 16 entries.
The loader and language server both use source checking alone.

Each search starts at a normalized `Arena` root after binding and
specialization. [Batched search](../crates/donder-compiler/src/optimize/search.rs)
groups up to 8 uncached bodies per transient AOT-compiled `oatlog`
`Theory`, maintaining per-e-class type, min-stage, bounds, iteration counts,
float-literal, and constant-datum facts eagerly via `oatlog`'s
`(analysis term-meta ...)` hook on insert and merge alongside parameter
metadata on `SearchInterner`. Confluent local simplifications run eagerly
inside `canonicalize()` via `(confluent Term :analysis term-meta ...)` hooks
(before `update_finalize()`, with zero Datalog joins or extra secondary
indexes) and structural 2-level rules in `(ruleset simplify :confluent)`,
subsuming superseded enodes automatically.

[Affine collection](../crates/donder-compiler/src/optimize/affine.rs) on `ir::Arena` first proposes one distributed candidate
per eligible maximal linear region. A shared expression begins a separate
region. Distribution requires both spellings to be finite. The consumer
of a finite region can be a denominator, a random seed or a discontinuous
function. Each batch then runs up to 20 exploration rounds with
`admit_candidates` capping explicit unions at 64 per body and e-graph
growth at 512 enodes per body, ordered by rule priority. Congruence
identifies further parents automatically without spending explicit union
budget.

Recursive proofs settle inside each round. Exponentiation by squaring
requests the half exponent down to one. `AtValue` follows at most four
arithmetic or clamp levels to evaluate an arm at a threshold. The proved
value must belong to the class of the arm it replaces. Equality saturation
also owns dynamic reciprocal hoisting (for a lower-stage divisor bounded
away from zero by at least the least normal float) and square-root
comparison squaring (for a nonnegative radicand compared with a bound
whose square is provably finite, guarding possibly-negative earlier-stage
bounds with missing for `<`/`<=` and −1 for `>`/`>=`), so extraction can
weigh DAG sharing, `I::Disk` culling and division-matching rules against
the rewritten form.

A flat `Vec`-indexed Bellman-Ford pass (`prepare_extraction`) plus per-root
fusion-credited DAG refinement (`refine_root_dag`) extracts up to three
deduplicated witnesses `[guarded?, base, packed?]` from the saturated e-graph:
the base expression (preferring recognized `Op::Tap` stencils and `I::Disk`
filters), a guarded variant from `GuardedFold` enodes (with synthesized guards
already simplified and optimized by e-sat), and a prefix-packed variant
desugared from `PackedFold` enodes. Each witness is reconstructed into
`ir::Arena` and locally normalized.

[In-e-graph culling and stencils](../crates/donder-compiler/src/optimize/cull.rs)
recognize neighborhood stencils (`Op::Tap`), vanishing-tail support guards,
strip-extent masks (`GuardedFold`), and prefix-packed folds (`PackedFold`)
directly inside the saturation loop. The closed-body score
in [`ir::facts`](../crates/donder-compiler/src/ir/facts.rs) charges each
distinct required term once. The VM maps an implementation to physical
registers directly from `ir::Arena`. No selected expression is lowered
back to source syntax.

For example, let `h = exp(-d² / (6r²))`. The same numerator and denominator
base occur with factors 1 and 0.12. Their exponential values are `h^6` and
`h^50` under real arithmetic. The rule accepts positive integer scale ratios
from 2 through 64 rounded to the literal precision. Repeated squaring with
shared products gives the powers 2, 3, 6, 12, 24, 25 and 50. Seven products
are optimal for both outputs from `h` using multiplication alone. Six doublings
reach 64, and even one step smaller than doubling caps the result at 48.
This argument concerns that subexpression. It makes no claim about the
optimal VM program. Floating-point reassociation can change rounding,
especially at discontinuities, hashes and underflow boundaries.

[Support inference](../crates/donder-compiler/src/optimize/cull.rs) can discard a
finite term in a sum when it must round to zero. A product needs one zero
factor. Both terms of a sum or difference must vanish on the same axis.
For a family of `exp(-x / w)` with positive, uniform widths the rule
keeps `x <= 105 * max(w)`. The VM rounds the exponential to zero at or
below -104. The extra unit covers rounding in the product and quotient.
A missing cutoff or weight, or an unproven premise, retains the work.
The compiler first guards uniform conditions, such as whether the light
is on, and bounds authored filters over a strip. It then tests the cutoff
directly on surviving pixels. This shares the squared distance with the
glow calculation and avoids rebuilding the distance from strip bounds.

The same proof applies to clipped ramps. For positive uniform `w`,
`max(0, 1 - x / w)` and `max(0, w - x)` vanish when `x > w`. Clamping
at zero with a nonnegative upper bound and the unit smoothstep have
the same property. This uses monotonicity of rounded division, keeps
the boundary, and requires a finite contribution. Mixed tails use
the largest individual cutoff. A shared conjunction remains intact
when a choice crosses from a uniform domain into a pixel or loop
domain, so the conjunction can run outside the loop.

### Shared reductions

The VM backend recognizes the following cases on a common loop domain.
It keeps the original order for every pixel. It tries disk indexing first,
then key projection when no disk was indexed. An eligible projection with
translated coordinates uses offset tiling.

* [`tabulate-distinct-keys`](../crates/donder-compiler/src/vm/projection.rs)
  recognizes pointwise computations whose only varying pixel inputs
  are one or two loop-invariant quantized coordinates (floor, ceiling, round or integer to float). `Distinct` numbers the key
  pairs in first-use order once per strip selection. The inverse map
  recovers each original pixel's key. Hash collisions compare both
  float bit patterns. For each iteration, `Batch` computes the shared
  terms once per key. Each escaping value is gathered with `Lookup`
  where its original users need it. The rule requires at least twelve
  terms and fewer than one output per three terms. Swarm still
  enumerates its original 25 offsets and uses physical pixel coordinates
  for distance.
* [`fuse-offset-domain`](../crates/donder-compiler/src/vm/projection.rs) requires
  each producer input to factor through the translated pair or a uniform
  independent of the loop. It rejects a direct use of the index, an
  extra field or a raw pixel input. `Tile` packs consecutive offsets and
  distinct base pairs into at most 128 rows. It compacts the translated
  pairs with the same bitwise equality, runs the shared producer and
  composes the inverse maps. The consumer still sees the original
  per-pixel order, selection and multiplicity. No frame cache is needed.
* [`index-disk-reduction`](../crates/donder-compiler/src/vm/spatial.rs) recognizes
  a squared-distance comparison with a shared center and cutoff. The
  point index is already the outer loop of the strip VM. `TileBounds`
  computes a rectangle per eight consecutive lanes in one row.
  `Disk` uses the squared distance to each rectangle as a lower bound.
  It writes contiguous runs of passing pixels into the fold's existing
  selection buffer, preserving the strict or inclusive comparison.
  It binds distances for use by the contribution. A disabled inferred
  cutoff visits every pixel. A tile can span empty space or include
  unrelated coordinates without affecting the result.

### Execution annotations

The [scheduler](../crates/donder-compiler/src/vm/schedule.rs) determines
field storage, producer order, product grouping and instruction covers.
Compatible fields batch together. Each physical choice refers to the
native root and its register assignment. It fixes the uses, regions,
kernels and placement consumed by both admission and emission.

The [stable compaction rule](../crates/donder-compiler/src/optimize/cull.rs) applies to
a sum, minimum or maximum over a fixed range with an index-dependent
guard that is uniform across the target and a remaining pixel filter.
Write `P[j]` for the number of passing indices before offset `j`. Form
`P` by a running sum of indicators, with a zero seed. For each rank
`r` in `0..P[n]`, the original offset is `partition(P, n, r) - 1`.
Indeed, at this offset the prefix goes from `r` to `r + 1`. This visits
exactly the accepted indices in order, preserving rounding and the
empty-fold result. The seed and at most 127 steps fit a strip. The
consumer has a dynamic length bounded by the original extent, so its
index-only fields are candidates for batched evaluation. Indexed disk
tests can operate directly on this smaller domain.

When projecting distinct keys, a compact value needed by the key producer
can wait until after the pixel filter to expand if every external use is
inside the contribution. In paired folds the compiler matches expressions
under index renaming, including commuted arguments and intermediates
covered by larger operations. Only materialized results can be reused.
Inside a repeated strip body, `x*a + y` and `x*a - y` can use the existing
`Pair` with a uniform second factor of +1 or -1 when the first product is
private to the expression.

The scheduling rules commit the exact tests and case order of each switch,
direct branch destinations, field groups, fused operands and the terms
needed by each neighbor block. Each annotation refers to the original
nodes. The [structural fold](../crates/donder-compiler/src/vm/fold.rs) visits this
resolved execution over logical names and has two interpretations. During extraction the [algebra](../crates/donder-compiler/src/vm/cost/algebra.rs)
combines counts for each straight region, keeping abstract facts needed
by control and data-dependent work. It also derives lengths and lifetimes.
The [work evaluator](../crates/donder-compiler/src/vm/cost/infer.rs) applies
those summaries to a strip stream. An adapter supports queries on decoded
programs. Only emission interprets the selected rules as instructions,
assigns physical addresses and writes the image.
The [listing](../crates/donder-compiler/src/listing.rs) reports additive scores,
program bytes, storage and the reference work estimate for each admissible
candidate. [Whole-show extraction](../crates/donder-compiler/src/optimize/extract.rs)
ranks witnesses by additive score.

### Where the VM constrains extraction

An equality proposes a different expression. A kernel implements an expression
with specific slots, control and memory traffic. Emission writes the selected
instructions. Keeping these steps separate matters for three kinds of choice.

- A gradient with a scale operand clamps the weight and can skip the sample
  on a dark lane. Reassociating the weight into a separate RGB product can
  lose both behaviors. Keep the matching condition shared between extraction
  and `vm/kernel.rs`. A work estimate for the source DAG cannot tell
  how often a lane will be dark.
- A table can replace repeated arithmetic and still issue a scalar `Lookup`
  for each field and iteration. Compare those dispatches with the saved
  arithmetic. Row storage, empty defaults, index clamping and the consumer's
  mask must all survive any change to how the VM reads the table.
- A schedule that extends a live range can fail placement. A variant
  must fit the VM limits on arena, selection depth and scan count.
  Word and flag regions use each program's own offsets. Sequential programs
  share the maximum total extent, so replacing an integer row by a float
  row is free when the peak is unchanged.

For example, a linear Starter Chase calculates a normalized distance `u`.
Its negative tail is dark, while at zero the light is at full intensity.
The far tail can use `1 - clamp(u, 0, 1)` without an extra test.
The negative tail still needs the test. The final scale and gradient share
one instruction. Linear Pulse is uniform and already has the minimum of
zero body instructions. These are more useful local targets than a minimum
instruction count independent of demand or placement.

### Skipping contributions

For expensive color sums with a weight containing a saturating ramp, the
extractor can use the reducer's existing filter to skip zero contributions.
It tests the computed weight against zero and preserves the original guard.
A missing weight passes that test. The other factor must have a proven
finite channel range, since zero times a missing channel is
missing. There are two ways to obtain the proof. Use the recorded bounds,
or run the same interval rules with hypotheses on loop inputs. Try
at most 16 distinct checks. For a wide float try an absolute bound of
2¹⁶. For a bounded nonnegative float whose interval contains zero, try
a lower bound of 2⁻¹⁶ to exclude zero divisors. These are search choices.
The language accepts values outside both ranges. Discard each check that
the proof can do without, then emit the remaining comparisons on the
loop-invariant inputs. If any comparison fails, including on NaN, keep
the original contribution even at zero weight. No inference runs during
playback.

[Strip masking](../crates/donder-compiler/src/optimize/cull.rs) also constructs a conservative strip predicate for eligible
per-pixel filters. It carries strip extents through arithmetic, monotone
functions, remainders by uniform divisors and choices, and bounds sine,
cosine and atan2 by their ranges. It uses the pixel operations for rounding
and negates the comparison that rules every pixel out, so a missing bound
never excludes a strip.

## Scheduling

[Register assignment](../crates/donder-compiler/src/vm/registers.rs)
walks a selected `ir::Arena` root in postorder. A term and its innermost
free loop identify a virtual result. A closed subexpression therefore
shares a register across loops, while different active instances of an
index have distinct storage. `Slots` stores a self-contained virtual
register table (`VRegNode`) with precomputed pattern facts and lexical
scores. The VM records physical operands, users, stages, regions and
instruction forms directly from `Slots`.

1. **Resolve demand.** Visit consumers before their arguments.
   Use the [sharing proofs](../crates/donder-compiler/src/ir/facts.rs)
   to identify producers that can supply more than one result.
   A producer with no remaining user disappears. For example, a minimum or
   maximum and a search for its first matching index can share a fold. The
   matcher requires identical, constant, nonempty bounds, an unfiltered float
   extremum, a first search returning its index and identical pointwise scores
   modulo renaming that index. The accumulator starts at the extremum identity,
   the winner at the lower bound. A strict improvement updates the winner before
   the VM combines the score. This keeps the earliest tie even if all scores
   equal the identity. A missing extremum selects the search default.
2. **Choose a stage.** Traverse live terms in definition order. Each pure
   operation inherits the latest stage of its inputs and its own dependencies.
   Query and target terms precede the strip. Neighbor weights and indexed
   producers get their own blocks. Pixel context, strip extents, signal reads
   and ordinary reductions run in the strip body. A table binds its index.
3. **Place work.** Send demand backward through the body. Arms, iterations,
   guards and contributions introduce regions. The least common ancestor of
   uses owns their shared work. Hoist a definition out of every enclosing
   loop whose index it does not use. A conditional arm keeps its exclusive
   terms until the cost comparison. Duplicate switch arms share a region.
4. **Choose instructions.** [Instruction selection](../crates/donder-compiler/src/vm/kernel.rs) consumes single-use producers
   in the same stage and region, for example a repeated-channel RGB in a color
   mix. The packed mix can broadcast one float directly. The other packed
   operand still supplies the width. A cover claims every producer at once,
   so a rejected hue shift leaves its saturation and intensity available
   to a simpler recolor. The resulting instructions determine the VM resource judgment.
   See [instruction selection](#instruction-selection).

### Cost and storage

Execution choices determine which terms can share work. The same
event rules produce diagnostic estimates under explicit assumptions and
intervals for validation. They do not participate in extraction. The following diagnostic computes bounds from
the selected bytecode for a single 73-pixel strip with contiguous indices.
For a complete clip, pass the iterator or vector from `ShowDomain::clip_geometry`.
Diagnostic estimates use the IR summary with its range and filter proofs.

```rust
use donder_compiler::tooling::{Schedule, Storage, Strip};

let code = &lowered.program.bytecode;
let strip = Strip {
    lanes: 73, first: Some(0), count: Some(73), new_target: true,
    geometry: 73, composed: 73,
};
let bounds = Schedule::from(code).infer(&[], [strip]);
println!("{bounds:?} {:?}", Storage::of(code));
```

`infer` accepts known parameter words as `Option<u32>` in VM word order.
An empty slice leaves every parameter unknown. Supply a complete query,
including all frame strips for an operator. The first strip runs query
and target setup. Subsequent strips run target setup on a shape change.
Consecutive equivalent bodies reuse the previous result. The work vector
adds across regions and scales with repetitions. Each field saturates
independently. A maximum upper count represents overflow or unknown work.
Allocated storage takes the maximum arena extent, depth and scan count
for sequential use. The show builder remains authoritative for aligned
workspace and shared image bytes.

The analysis propagates constants, target count, integer progressions,
periodic remainders, casts and comparisons. A strip-sized bitset represents
an arbitrary union of active intervals. Its population gives lane count
and its rising edges give run count. Unknown predicates admit subsets
with additional fragmentation. A uniform choice joins the alternatives
by componentwise minimum and maximum. Reduction bounds partition the
iteration axis at lane entry and exit points, so the body is priced once
per distinct interval. Unknown limits, early decisions, guards, stencil
bounds, search hits and unsupported expressions widen the interval.
Nested reductions avoid multiplying the number of partitions. Scan contribution blocks
are charged per cache over frame-sized chunks, with optional fills on
conditional paths. This is a bounded analysis of VM events. It provides
no guarantee that either endpoint is reachable or that a lower score
will run faster.

`Work` counts logical slot operands by storage class for pointwise
instructions, with three slots for a color. Runs and lane operations
count channel passes for channel-wise kernels. A resource query counts
the request, and a gradient sample counts entry to the stop sampler
after the zero-scale shortcut. Search probes count candidate IDs visited
after partitioning. Signal reads count requested samples, including
stencil neighborhoods and scan fills. The model omits CPU cache behavior,
sorting comparisons, resource-internal searches, register spills, layer
scheduling, graph mixing and controller encoding.

To compare estimates against an existing prepared image, run

```sh
cargo run --release -p donder-compiler --features work-trace --example explain_work -- SHOW.dondershow 32
```

The optional host callback observes actual query boundaries, words, strip
inputs, dispatches, selections, filters, loop iterations, combines,
spatial probes, gradient samples and compositions. The example
checks each query separately and exits unsuccessfully on a mismatch.
It conditions inference on observed inputs and uses the same definition
of logical operands for decoded opcodes. A comparison therefore checks the
control and frequency analysis. Layout prediction needs a separate comparison
with `clip_geometry`. The example allocates diagnostic buffers. The callback
and its hooks are absent from normal builds. The Criterion `vm_cost`
benchmarks and `benches/calibration/fit.mjs` remain standalone diagnostics.

Local policy uses the following comparisons.

- A uniform condition branches for positive work. A pixel selector has a
  budget of two basic dense passes for avoiding a split and merge. Signal
  reads, folds and scans keep the choice lazy.
- Retain shared fields and batch compatible producers in dependency order.
  A stencil can read its scale directly. Every candidate must fit 192 row
  bytes per lane, addressable offsets, selection depth and code limits.
- A filtered contribution runs over its selected ranges. It uses the same
  lane indices as the enclosing strip, including on the embedded VM.

### Ordered domains

Preparation intersects `i < fixed_limit` with the upper bound of an integer
loop. A float comparison uses the ceiling of a finite limit only in the
exact integer range. The lower bound and empty result stay unchanged.

Two independent unfiltered float sums with equal bounds in one region can
share a traversal when the second body's inputs are already available.
The planner renames the second index and compares straight-line expressions
and inferred field lookups. The second accumulator updates inside the
first loop. A pair must share at least two expressions beyond the index.
A grouped schedule that exceeds capacity is infeasible.

`Search` implements a first match over a constant interval longer than a
strip. Its predicate must be exactly two closed absolute-distance tests
between an index-only point and pixel-only coordinates with uniform radii.
The pointwise producer writes both coordinates for up to 128 indices.
The VM visits them in order, rejects points outside the strip's Y extent,
and probes active pixel IDs sorted on X for selections of at least 16.
Smaller selections use linear probes. It evaluates the scalar payload once
per point with new hits. A retired pixel keeps its first result. The default
is already in the accumulator. An ineligible or oversized search uses
ordinary reduction lowering with strip culling.

## Bytecode

The [emitter](../crates/donder-compiler/src/vm/emit.rs) encodes
[instruction words](../crates/donder-language/src/vm/word.rs) for the
[strip interpreter](../crates/donder-runtime/src/dsl/vm/strip.rs).
- Each header starts with an 8-byte word. The opcode fixes the flag,
  operand, literal and length fields. Reduce and Stencil occupy two words,
  Search three. Lengths and block ends count words. An operand byte names
  scalar 0–191 directly, row 0–55 with bias 192, one of seven external
  inputs at 248–254 or absence at 255. The operand type selects the word
  or compact flag region.
- A color is three floats: a color operand names the first of three
  consecutive float slots, red, green and blue. Only instructions that produce
  or consume a whole color (`hsv`, recoloring, hue, saturation and intensity,
  gradients, signal reads, stencils, scans and color array items) name one. Float
  arithmetic and mixes mark which operands are colors, read channel by
  channel while a float operand serves every channel, so `c * level` is one
  instruction; choices and copies take a color bank. A channel read is the
  channel's own slot.
- A float, int or bool constant is an instruction's 32-bit immediate; a
  resource constant indexes the program's resource list. Instructions the
  word set leaves out are lowered: `power` with an int count raises to its
  float, `!` compares with false.
- A program runs over strips of up to 128 pixels. Its query block runs once per
  program and query, its target block again whenever the target's pixel count or
  bounds change, and its body once per strip.
- A node that varies along the current axis occupies a row. Independent
  operands broadcast. The axis is normally the pixel, and can be a table index. Pixel context is read straight from the strip's inputs, and a
  strip extent is an `Extent`: the least or greatest of a row over the
  selected pixels, into a scalar.
- Resource and enum parameters load once before the query block. Constants
  normally do too. When the combined widths of scalar terms exceed the
  scalar word capacity, the compiler can also place numeric and color
  literals used exclusively by the strip body in the common enclosing
  region of their uses. This trades repeated loads for shorter lifetimes.
  Flags use a separate file, and constants used only as table entries
  already live in the table. The estimate excludes both. Each placement must satisfy the VM's limits. The [allocator](../crates/donder-compiler/src/vm/cost/lifetimes.rs)
  checks actual live ranges for every candidate considered for execution.
- Control flow is structured. A branch is an instruction followed by its arms:
  on a scalar condition one arm runs, on a row condition each arm runs for its
  own pixels. A switch is an instruction followed by one case word for each
  enum index from its least option's to its greatest, each naming its arm's
  start and length, then the arms, laid out in the order of their first case
  (an index between that no option has names the least option's arm). On a
  scalar index the one arm its case names runs, one load and no comparison;
  on a row each arm runs for the pixels whose case names it. A row index stays
  live through the arms, which run before the later arms' pixels are chosen.
- A choice that does not branch picks from constants as an array item: a pick
  among constant items, or a switch whose arms are all constants (an array
  indexed by the enum index), is one `Index` into a constant array. A switch
  among computed arms compares the index with each option of every arm but
  the one most options take. A reduction is an instruction followed by its loop and
  contribution parts, with an accumulator; `first` and `last` stop for each
  pixel that decides, and `last` counts down. Over rows, `any` and `all`
  combine every iteration branch-free and stop once every pixel has decided.
- A program declares its parameters' types. An invocation binds them to two
  storages, each numbered in declaration order: one 32-bit word per float,
  int, bool, color or enum parameter (a color's word indexes the show's
  colors), and one shared resource per curve,
  gradient, marks or array parameter. Equal resources bound anywhere in a
  sequence share one allocation; a marks value is a window of its
  collection's shared track. An array item is one untagged word read as the
  program types it, so binding makes each int a float array holds a float.
- Enum values are indices into the program's names, which list every option of
  its parameters' and values' enums; an enum parameter is bound as its index
  and read as an int. Resources are references to parameters, constants or
  array items, never copies.
- Single-use patterns become fused instructions: scaled gradient samples, and
  hue replacements, `hsv(h, saturation(c), intensity(c))`
  or the same with `hue(c) + t`, which compute the color's components once.
- A reduction whose bounds vary by pixel but stay within a strip's width of
  indices, as the instance's values prove, shares one index: it runs the
  union of the pixels' ranges, each pixel taking part in its own, so work that
  depends only on the index (a kernel weight) runs once per iteration.
- `input[pixel.index + offset]` is a shifted read, and an `around`
  neighbor is one with the reduction's edges.
- An `around` reduction starts as an ordinary fold over shifted reads.
  The stencil rule recognizes a sum or maximum of the sample with at
  most one scalar factor. Its offset span must fit a strip, and extended
  or mirrored reads must reach at most half a strip either way.
  The factor can be computed on the sample, on the offset or independently
  of both. Only the edge predicate can be absorbed. Other guards, nested
  multiplications and mixed dependencies retain the ordered fold.
- A reduction with literal bounds spanning at most a strip can materialize
  index-only computations before the strips. A stencil also qualifies with
  dynamic checked bounds. A `Lookup` stays in the consumer's demand region.
- A guarded iteration with a scalar index begins with a sequence of `Guard`
  headers. Each delimits a prefix to evaluate and gives the condition and
  sense required to proceed. Rejection skips the iteration before the VM
  constructs a mask for participating pixels. The remaining filter and the
  contribution retain their own demand regions.
- Authored and inferred tables use the same `Tabulate`. A scalar index
  runs its block per entry. A row index runs it once on the range of table
  lanes, writing the resulting row directly. An authored table can stop at
  the greatest provably read offset, with all earlier entries retained.
  The original bounds still determine length, clamping and empty defaults.
  A color table uses three float rows. Literals and computed tables have
  no resource handle. When a choice includes either kind, the compiler
  distributes indexing and length through the choice. Each arm reads
  its own representation before the resulting values are merged.
- A sum of such work over the offsets of an `around` that ignores its
  neighbor, `[max(start, -pixel), min(end, count - pixel))`, is a difference
  of two entries of a table of prefix sums: a renormalized kernel's weight
  total costs a few instructions per pixel whatever its radius. Float prefix
  sums round differently from summing in order.
- A filtered reduction with no code behind its filter combines under the
  filter instead of narrowing its selection every iteration.
- A scan is one instruction with a block that computes a color from
  the sample and query values. The program writes contributions into the
  output frame one strip at a time and consumes them in place. Playback
  computes the scan over the whole input frame the first time the program reads
  it in a frame, into a scan frame of its own (at most 256 per program, as the
  instruction names its frame in a byte; more is a compile error); each
  strip copies its pixels from there.
- A read takes the whole frame its input already wrote this frame.
- Each definition gets a logical name unless it aliases another value
  or writes a join result directly. The [lifetime rules](../crates/donder-compiler/src/vm/cost/lifetimes.rs)
  extend an outer value used inside a reduction through the loop. Query
  and target values used across their section boundary stay live through
  the program. An RGB triple remains contiguous. Each scalar or row file
  of words or flags has its own peak. For unit widths, count overlapping
  lifetimes. For mixed widths, account for holes using the expiry time at
  each position. Only the winner needs an address for each name.

The language server and project loader accept well-typed open definitions.
Admission checks the actual use, or the open domain when standalone
bytecode is requested. Probes stop after inferring resource requirements.
Playback trusts the admitted programs written by the compiler.

## Instruction selection

[IR covers](../crates/donder-compiler/src/vm/kernel.rs) select scaled gradients,
recoloring and compound operands after placement in regions. Fractional
parts and table operands require an exclusive producer in the same region.
Paired folds have implicit uses and disable these latter two covers.
The emitter consumes the chosen annotations directly.

| Producer and use | Replacement | Constraint |
| --- | --- | --- |
| `y = floor(x)`, then `x - y` | `FloatUnary.Fract(x)` | Same source, same subtraction order. In particular, negative fractions use floor. |
| `y = Lookup(table, index, start)`, then `op(x, y)` | `FloatTable(op, x, table, index, start)` | Float entry, scalar index and origin, scalar lookup result and no packed colors. The left operand may vary by lane. |

The second form reads one table element per dispatch. The work model
counts this read separately from the left operand's reads. Both forms
remove the intermediate write, its read and one dispatch. Neither changes
the operation's rounding or replaces a shader's hash with `rand`.

The resulting schedule must satisfy the storage bounds. Playback
executes the selected representation without matching or allocation.

`vm::layouts` describes each regular instruction by opcode, flag
fields, result bank and ordered source banks. Both word codecs and
`Instruction::visit_slots` expand that declaration. Immediate fields,
variable arity and structured instructions have explicit layouts. Slot
visitation includes every operand. Placement keeps inputs live through
the destination write at the same instruction.

Format 98 adds `Pair` for two products summed together or two squared
differences summed together. It reads four floats in one pass and preserves
the original rounding order. A nonfinite intermediate makes the result
missing in either expression. The cover requires exclusive use in the same
region. It counts as one lane operation per result and four operand reads.
Re-export prepared shows and update
the controller firmware together. A length known at compile time
folds, and preparation can evaluate a fixed length. `Length` still handles
runtime resources including live marks. `Search` requires a first-match
spatial predicate, so ordinary arithmetic shows can leave it unused.

## Interpreter

Long contiguous runs can fill the strip straight from fixture geometry.
Each dispatch respects the target bounds the program reads. Fragmented
targets can still gather several runs, and the existing duplicate fixture
cache keeps precedence. When a clip reads only one varying coordinate
(X or Y), the builder records that fact from the allocated instructions.
Playback halves a strip while the two halves of that coordinate match
bit for bit. It computes one period and composes the result at every
destination. Multi-axis and index-dependent programs keep all lanes.
No new playback buffers or per-frame heap allocations are needed.

A gradient sample multiplied by a unit clamp or a conditional weight proven
within the unit interval can use the scaled sampler. Zero-weight lanes skip
the stop search and color conversion. Missing weights or positions retain
the sampling path.

`vm/dsl/vm/strip.rs` runs a program over one strip. A program temporarily partitions
the common arena into scalar words, row words, scalar flags and row flags.
Each read window spans 128 elements. A zero mask broadcasts a scalar.
The unused tail overlaps an existing row or, for scalar-only storage,
127 padding elements. Host loops directly index rows for both orders of a scalar and
a row, for three rows and for mixtures of rows and scalars with a leading
row. The embedded build keeps compact loops. Selected pixels occupy
ascending ranges. A whole strip is one range, so dense code runs one
plain loop. A branch partitions the
ranges by its condition and a switch by its index's cases. Costly per-pixel
work (color-space conversion, curve, gradient and mark queries) is called, not
inlined, so the interpreter fits the ESP32's instruction RAM. A host has no
such limit. Its `floor`, fractional part, `ceil`, `round`, `sin` and `cos`
loops use inline equivalents from `sampling::row` to allow vectorization.
`rand` and `smoothstep` also have dedicated host loops.
