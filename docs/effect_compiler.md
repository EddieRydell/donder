# Effect compiler

The [effect language](effect_language.md) and the show share one compiler.
The [rule directory](../crates/rules/README.md) indexes each translation.
The language crate owns checking and typed graphs. The model keeps validated
invocations with their parameter values and automation. The compiler selects
the show, instantiates the graph, selects implementations and routes outputs.

```text
Surface → IR    rules/surface/   typed bodies, clip sites and connected shows
IR → IR         rules/ir/        substitution, equations, execution and sharing
IR → VM         rules/vm/        placement, programs and show binding
VM → words      donder-runtime-types/src/word.rs
```

`Compiler::compile` takes an accepted project, a `ShowId` and a `Retain`
selection. A compiler keeps lowered clips across edits when the invocation,
duration, pixel count, live bindings and specialization eligibility match. Unused entries expire at the
end of compilation. The runtime consumes the resulting `PreparedShow`.

The IR is the center: a typed, hash-consed, pure dataflow graph whose
dependencies stay visible until bytecode emission. Domains, reductions, signal
reads, uses and purity are structural facts of the graph, not results of an
analysis over instructions.

The [effect calculus](effect_calculus.md) defines the observation to preserve.
The source interpreter and compiler share a parser, type checker, lexical
substitution and one immutable source body. Core means the image of surface translation in the IR. Call `compile_baseline(&definition)`
to translate this body with constant parameter bindings and only required
representation rules. The optimized compiler rebuilds it into fresh graphs.

| Decision | Owner | Evidence |
| --- | --- | --- |
| What does the source compute? | `script::check_script` and `ir/eval.rs` | Direct evaluation of unsimplified terms in a supplied environment |
| Can this VM express it? | Compiler admission in `script.rs` | Bounds, allowed access patterns and available storage |
| What can be replaced immediately? | `ir/normalize.rs`, `ir/interval.rs` and `ir/substitute.rs` | Types, domains, ranges and known bindings |
| What should compete? | `ir/equations.rs`, `ir/affine.rs` and `lower/saturate.rs` | Equivalent typed expressions with finite search budgets |
| What should run? | `ir/cost.rs`, `ir/select.rs` and `ir/show.rs` | Execution costs, feasibility and show budgets |
| What does the chosen program encode? | `vm/mod.rs` and runtime types | Operand layouts, slot lifetimes and instruction words |

The editor and show compiler use the same target admission rules. A reference
expression can be meaningful even if this VM rejects its storage or access
pattern. A target limit cannot justify a source equality. Likewise, the cost
model can rank legal choices but cannot establish that they are equivalent.

## Inspect a program

To compare the same script before and after optional rewrites, inspect
the unsimplified graph and generic baseline first. No fixture or parameter
values are required to print either one.

```rust
fn inspect(source: &str) -> Result<(), Vec<donder_language::script::Diagnostic>> {
    for definition in donder_language::script::check_script(source)? {
        let body = definition.body();
        println!("{} root {:?}", definition.name().as_str(), body.root);
        for n in donder_language::ir::reachable(body.graph, body.root) {
            println!("{n:?} {:?} {:?}", body.graph.ty(n), body.graph.op(n));
            if let donder_language::ir::Op::Reduce(id) = *body.graph.op(n) {
                println!("  {:?}", body.graph.loop_(id));
            }
        }
        let baseline = donder_compiler::compile_baseline(&definition)
            .map_err(|diagnostic| vec![diagnostic])?;
        println!("{}", donder_runtime_types::bytecode::listing(&baseline.bytecode));
    }
    Ok(())
}
```

A source declaration can yield many programs. To reproduce a listing, keep
the parameter bindings, automation, clip duration and target assumptions
with it. After `donder_compiler::compile_script`, call `CheckedDefinition::invoke`
and use the `donder_compiler::Instantiate` trait to call `invocation.instance(...)`. Given that instance, the public
API exposes both a disassembly and decoded instructions.

```rust
fn inspect(instance: &donder_compiler::Instance) {
    for (name, lowered) in [
        ("shared", instance.lower()),
        ("candidate", instance.lower_specialized()),
    ] {
        let code = &lowered.program.bytecode;
        println!("{name}\n{}", donder_runtime_types::bytecode::listing(code));
        println!("{} words, {} instructions", code.code.len(), code.instructions().count());
        println!("{} row bytes per lane", code.rows.row_bytes());
    }
}
```

Addresses count 8-byte words. The first two blocks run at query and target
frequency. Count the body's nested instructions separately when estimating
dispatch because a reduction can execute a short block thousands of times.
For a whole show, request the optional listing.

```rust
let (prepared, text) = compiler.compile_with_listing(project, show_id, retain)?;
println!("{text}");
```

Read from the show root. Each line gives the original node ID, the egg
class, the representative to follow, the lexical scope, the operation
and its ordered child IDs. Stars mark the selected closure. An original
`Apply` points to a definition and bindings. Its selected witness points
to `Execute`, residual arguments and any remaining signal inputs. The
trailing listings disassemble live programs. IDs are local to this
compilation. The listing omits discarded scratch probes and local search
histories.

For example, in a Starter `layer_test` listing, `Clip(0)` at 73 has
child 72, an `Apply` of function 70 to environment 71. Its line reads
`72 = 72 -> 578`. Follow 578 to find `Apply [577, 493]`. The first operand
is the selected `Execute`, the second is the residual value vector. Look
up `program 577` for the emitted instructions. Execution flags permit
particular covers when their local premises hold. A set flag alone does
not imply that an instruction using the cover exists.

## Syntax and checking

`syntax` holds the lexer, the recursive-descent parser and an untyped AST with
byte spans. A syntax error abandons its declaration and parsing resumes at the
next, so one source can report several errors. `param`, `input` and `sample`
are reserved only where a declaration member starts.

`check` resolves names and types and builds the definition IR directly; every
language diagnostic points at the AST span that produced it. VM admission
reports limits on the enclosing declaration. Integers widen to floats in
arithmetic, arguments, annotated lets and `if` branches. A guard or `if` arm in
a skippable position carries an *outcome*: whether it holds a value, and the
value. A skipped branch has no value at all, so a reduction filter reads the
guarded value without a redundant choice, and a `sample` block chooses black.
Array literals exist only while they are indexed or measured.

Every builtin name lives once in `builtins.rs`: functions, context values,
reducers and type names. The same tables drive name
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

Tuples exist only in checking (`check/tuples.rs`): a checked value is one IR
node or a tuple of values, so a tuple is split into its items before any IR is
built. Operators and builtins of numbers apply item by item, a function's
tuple argument takes one parameter slot per item, and a reduction whose body
produces a tuple checks the body again in one loop per item, `max` and `min`
taking the other items with `first` where the compared item reaches its best.

The check can also record every name it declares and resolves. Editor analysis
(`analysis/script.rs`) runs that one check over a partial parse, so hover,
navigation, rename, outline and semantic tokens come from the checker's own
name resolution; a declaration with errors is still checked for its names.
Its diagnostics are compiling's: syntax, then checking, then lowering.

A helper application produces one `Call` per result leaf. The checker binds
the function's arguments, checked in the caller, as the body's only names.
Each leaf keeps the ordered actuals and its bound result. Equal calls share
nodes by hash-consing and bounds are proven per call. The substitution rule
follows the bound result before target selection. Every function body is also checked once on its own
with arguments of unknown value, skipping the bound proofs that need values, so
an unused function cannot hide errors. Recursion is reported when a function
would inline itself.

Every node records its value range (`ir/interval.rs`) as it is built, from
literals, the ranges parameters declare, and the fixed ranges of builtins such
as `rand` and `intensity`; integer arithmetic wraps, so a range past the int
range holds any int. The ranges prove reduction bounds and drive folding. A
bound that depends on an array length is kept and rechecked by `check_values`
when an instance supplies its values.

## IR

The [IR declaration](../crates/donder-language/src/ir/mod.rs) generates
the typed body constructors and the heads used by [egg](../crates/donder-compiler/src/ir.rs).
Body nodes live in hash-consed lexical arenas. A module qualifies each
arena with a fresh scope and links it once under a function. Ordered
children retain repeated switch positions, call arguments, reduction
bounds and parts. The demand projection may drop unused arguments and
duplicate dependencies. Using that projection for equality would be unsound.

The source, baseline and optimizing constructors differ in which directed
rules they enable.
Core retains operand order. Baseline construction only eliminates local
array representations. Optimizing construction also orders commutative
operands and applies algebraic rules.

| Operation | Meaning |
| --- | --- |
| `Constant`, `Param`, `Context` | Leaves; constants carry their type |
| `Unary`, `Binary`, `Ternary`, `Quaternary` | Scalar, color, resource and mark operations; one per meaning, whose operand types choose the semantics (int arithmetic wraps, an int `Divide` is the floored quotient, a color `Multiply` by a float scales it) |
| `Call` | Helper identity, ordered actuals and one lexically bound result leaf. Substitution follows the leaf. |
| `Function`, `Bindings`, `Apply` | A scoped definition and an application to bindings and ordered signal inputs |
| `Execute`, `Values` | A function with execution annotations and its residual argument environment |
| `Clip`, `Layer`, `Mix`, `Black`, `Show` | Retained timeline sites, signal graph, output and independently observable roots |
| `Select` | Pure choice. `&&` and `\|\|` are selects too |
| `Switch` | Pure choice by an enum value, one arm per option: a `match`, whose `_` arm repeats for the options it covers |
| `Reduce` with `LoopIndex` | A reduction; its bounds, body, filter and default live in its loop |
| `Read` | An input signal of this frame, at the current pixel, a shift of it, or a pixel of its fixture |
| `Items`, `Pick` | An array literal, and its item at a clamped index |
| `ParamIntegral` | A float parameter integrated over the definition's time. Only definitions hold it: whether it is `parameter * time` or its automation's integral depends on the invocation, so instantiation replaces it |
| `Tap` | Optional representation of a shifted read and its scalar factor during instantiation |
| `Scan` | A trail along each fixture: decay, input and color contribution |
| `Neighbor` | The sample bound by a scan or a stencil weight block |

Context values without a context of their own are built from others by the
checker: `progress` is `time / duration`, `frame` the nearest frame of
`time * frame_rate`, and `pixel.fraction` `pixel.index / max(target.count - 1, 1)`.

Each node records its type, its domain and the reductions whose index it reads,
computed when it is built:

| Domain bit | Varies with |
| --- | --- |
| `PARAM` | the instance: fixed parameters, clip duration, uniform pixel count |
| `TIME` | the query: `time`, `progress`, `frame`, automated parameters |
| `TARGET` | the target run: pixel count of mixed fixtures and target bounds |
| `STRIP` | the strip: the least or greatest of a pixel input over its pixels (`Unary::StripLow`, `StripHigh`), which only culling builds |
| `PIXEL` | the pixel |
| `SIGNAL` | an upstream read |

A node's domain is the union of its operands' domains, but a strip's extent of
a pixel input is `STRIP` alone. A loop index has the domain of its bounds; a
reduction has its parts' domains minus its own loop. The stages a domain runs
in order before playback, once a query, once a target run, once a strip and
per pixel.

The [optional number rules](effect_calculus.md#optional-numbers-and-optional-contributions)
track bounds and possible absence together. Component queries reuse the
same transfer functions with the relevant RGB projection. A guard or
branch can refine these facts locally. Branch facts never become global
facts about shared nodes. The affine pass preserves the grouping of
operands to atan2, power, square root and log, and of divisors and
remainder moduli. Regrouping can otherwise turn a near-zero input into
an undefined operation. It also requires finite bounds on both affine
forms. This is a conservative restriction on that pass, not a claim of
bitwise agreement for every floating-point transformation.

Optimizing construction applies [the folding rules](../crates/rules/ir/normalize.rs).
- constants via the primitive functions in `donder_runtime_types::sampling`.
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
- division by a constant into multiplication by its reciprocal when that
  reciprocal is normal, and division of a float by one that varies at playback
  but in an earlier stage than the dividend, no more within reductions, into
  multiplication by its reciprocal computed in the divisor's stage when
  the divisor's magnitude is bounded below by the least normal float.
- a square root of a radicand that is never negative compared with a bound
  into the radicand compared with the bound's square, sparing the root. A
  bound that may be negative squares to what the root compares the same way
  with (missing for `<` and `<=`, −1 for `>` and `>=`). The square must be
  provably finite. Moving the sign test is useful for earlier-stage bounds.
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

`ir/substitute.rs` copies a graph into another with leaves replaced; building in
the target refolds every node. Instantiation, black inputs, fusion and slot
preparation are all rebuilds. When substituting black, use exact bounds
for fixed integer slots. An integer sum is bounded by the product of
its term interval and its possible contribution counts, widened to the
full integer range on possible wrap. If a loop spans zero and its only
filter is the interned neighborhood validity check, the current pixel
witnesses at least one contribution. This proves the positive denominator
of a normalized blur even at a fixture boundary.

## Instances

`compile_script` checks a script's declarations into `CheckedDefinition`s, in
declaration order; an effect is an operator with no signal inputs, and its
`kind` says which it was declared as. An `Invocation` binds a definition to
validated values and automation. An
`Instance` places it in a sequence: fixed parameters become `PARAM` leaves,
and the clip duration and a uniform pixel count extra `PARAM` slots.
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
position). A console's live value is the live store word an int slot names
(`Unary::Live`); its integral is `base + value * (origin + time - since)`
from three words of the store, less the snapshot of that integral taken when
the clip started. All of these are `TIME` nodes, so scheduling puts them in
the query block.

A fixed curve or gradient, a parameter's or an automation's, has a shape
(`shape.rs`) that makes its queries arithmetic: a curve whose points
share one value is that value, a two-point curve is the clamped line
`base + slope * clamp(x, start, end)` and reaches a value of its span once at
`bias + value * scale`, a gradient whose stops share one color is that color,
and a two-stop linear RGB gradient is
`mix(first, last, clamp((x - start) * inverse, 0, 1))`. The coefficients are
`PARAM` slots taken from the runtime's own curve tables, so instances whose
resources share a shape share a program; a coefficient of 0, 1 or -1 is a
constant, which folds. The resource slot is then unread, and preparation drops
it. Other curves, integrals, other gradients and resources chosen per pixel
keep their queries. A choice whose condition is fixed for the instance,
but whose result still varies at playback, is decided and only its taken arm is
kept. A choice fixed as a whole is left for preparation to evaluate, so it does
not multiply programs. Fixed reduction bounds become constants.

`Instance::lower` returns the program (a `Program`: bytecode and its signal
input count) and its parameter values, unbound. A marks parameter that reads
a live collection (`AutomationMapping::LiveMarks`) is a `TIME` leaf whose
value names the collection: playback reads the collection's marks as they
arrive, measured from the invocation's origin, so nothing reads its contents
or length at preparation, and a reduction bounded by its length is rejected
when the invocation is made.

## Global signal graph

[Surface translation](../crates/rules/surface/sequence.rs) produces one
`Show` for the selection. Its first edge is the signal output. The rest
keep layers and addressable events, including dormant console voices.
[Composition](../crates/rules/surface/show.rs) links ports in declaration
order. [Signal rules](../crates/rules/ir/signals.rs) start from the output.
The same bound invocation on one target shares a class across events.
Timing, IDs and snapshot writes stay on the individual clip sites.

1. **Black signals.** A disabled or empty layer is black. Reading a black input
   folds to black (`Instance::with_black_input`), and an operator that becomes
   constant black is dropped from its consumers and the root. This requires
   an unconditional result (`fixed_color`). The public `constant_color`
   query may also infer black under finite input observations. Playback
   cannot use that assumption for an arbitrary upstream signal.
   Each operator kept also records the one color it produces while every input is black,
   when folding all of them proves there is one
   (`Instance::black_input_color`); playback fills its frame with that color on
   frames where its inputs are black instead of running it.
2. **Signal demand.** After binding and black substitution, retain one port
   per distinct live signal. A direct read of the current pixel names the
   existing signal. Renumbering also covers addressed reads, stencils and
   scans. Traverse the resulting graph backwards from the output to count
   live consumers. Only live nodes are assembled.
3. **Fusion.** An operator consumed once can be substituted into its consumer
   (`Instance::fuse_input`) at its only read site, on the current pixel, and
   runs at the consumer's time. A scan's or stencil's input keeps the
   boundary, and so does a fused program beyond the row or nesting limits.
4. **Extraction.** Price residual applications and their inputs, including
   the unfused option. Walk selected edges in dependency order. Bind
   winning programs to their arguments and intern their encoded images.

## Fixed expressions and parameter slots

`lower::prepare` evaluates every node fixed for the instance. The fixed nodes
that a playback-time node reads, the *frontier*, become parameter slots holding
their values, after the automated parameters. Division by a fixed value
multiplies by a prepared reciprocal slot. Two clips can share the same
instructions even if every value in those slots differs. The image builder
also interns identical sequences of encoded words and resource handles.
Floating point words compare by bits. Live values and voice state have
separate storage.

### Which values become instructions?

`Instance::lower()` returns the reusable program. A fused operator or console
clip also uses that path. To see the eligible alternative with fixed numeric
zeros and ones substituted, call `instance.lower_specialized()` in the
inspection example. It compares two lowerings when there are identities
and returns the generic one if the alternative fails the selection criteria.
Examples include eliminating integer division by one and dropping the zero
projection of a finite coordinate.

Timed sequences can pay for multiple variants of one effect. During a compile,
the compiler indexes templates by a fingerprint of the prepared graph and
verifies the typed graph, parameters, loops, inputs and root on a hit. It
lowers the generic program once per template. Each observed pattern of
fixed numeric zeros and ones can offer one additional program. It never
enumerates combinations of arbitrary parameter values. An offer must change
the code, reduce estimated work, retain the resource and enum
tables and fit within the original scratch extent, branch depth and
scan count. Either program accepts the same binding layout.

The compiler sums work saved across uses of equal candidate programs.
It prices each template, identity pattern and retained target once per
compile. The identity pattern refines the specialized graph. Other
bindings remain abstract. The host builder
predicts dispatch groups after output retention, including uniform broadcast,
duplicate sample reuse, dense versus gathered runs, shape changes and the
halving test for repeated X or Y coordinates. Each use contributes its
duration in ticks times the estimated savings per query. Duration measures
exposure at a common playback rate. This approximation omits frame boundary
rounding, graph activity and parameter distributions.

The offer's score is the decrease in estimated visits, provided the
estimated transcendental count does not rise. No timing calibration
enters the comparison. For each offered program size the compiler retains the best
cumulative gain, dropping states dominated by cheaper combinations.
This sparse 0/1 knapsack finds the highest score under the cap for the
offered variants. Equal scores favor less storage, then earlier offers.

`Compiler::with_specialization_budget(bytes)` limits the combined sizes of
the selected extra clip programs, including descriptors, instruction words
and references to constant resources. The default is 4 KiB. Zero selects
only generic templates. Even if a variant displaces the entire generic
program, the compiler charges its full size. The base image, resources,
bindings, workspace and host compiler memory have separate costs.
On edits the compiler reuses unchanged clips' alternatives and recalculates
demand. It discards temporary e-graphs and prunes unused clip entries. Cached
choices retain their bodies, layout, cost and any encoding already used.

### Bounded equality saturation

Each lowering starts with the typed graph after binding. Fixed values retain
a few facts that hold for the entire template. A finite coefficient can
annihilate a zero, a strictly ordered gradient inside the unit interval
already extends its endpoint colors, and a strictly ordered curve with unit
values interpolates inside that range under the real arithmetic policy.
Exact coefficients remain binding slots. Template equality includes the
facts. The identity variant can additionally substitute fixed numeric
zeros and ones. Range proofs and folding apply to both forms.

The compiler explores equivalent expressions in three steps.

1. `ir/equations.rs` and `ir/affine.rs` build witnesses with the ordinary
   typed IR constructors. They fold constants and intern equal subexpressions.
   Each maximal single-use affine region offers one collected form. A repeated
   atom can combine coefficients and an earlier stage can compute a common
   offset. A pixel choice can factor out a common pointwise primitive or
   operand. Nested clamps and extrema with repeated bounds are idempotent.
   Literal integer powers compete with a shared chain of products. A strict comparison can
   disappear when the other arm evaluates to the same value on that tail of
   a clamp. A zero range alone does not justify removing a potentially
   missing term. For `x - z` the compiler can discard an always-zero `z` if
   it proves that `z` is defined whenever `x` is defined.
2. With no regional seeds, an exact match on the hash-consed IR checks
   whether an equation can introduce a distinct witness. The equation
   declarations generate this check as well as the egg patterns. With
   neither a seed nor a match, the input is already saturated for these
   rules. Otherwise `lower/saturate.rs` interns a scope in egg using the same
   heads and ordered edges as the module. The default egg Runner
   scheduler matches the typed patterns in `ir/equations.rs`. Binder and
   observation identities are part of the head. Their operands remain visible. Rebuilding propagates congruences.
   A Rust premise may try up to four witnesses per operand and sixteen
   combinations per substitution. Each run allows three iterations and
   64 successful explicit unions, including regional seeds. The e-node
   limit is the initial arena length plus 512, checked by the runner at
   iteration boundaries. There is no elapsed-time cutoff.
3. [Selection](../crates/rules/ir/select.rs) starts with the unmodified
   witness and visits the nontrivial classes in reverse arena order for
   at most two sweeps. A redirect must change a reachable edge and keep
   the graph acyclic. Rebuilding reapplies folding and sharing. Each trial
   competes with its execution alternatives on the same four-strip
   price and placed footprint. Only strict improvements displace the
   incumbent. A cheaper arithmetic tree can lose by defeating a cover,
   duplicating a shared producer or exceeding the scratch limit.
4. [Whole-show extraction](../crates/rules/ir/show.rs) joins equivalent
   applications in the module e-graph. Its sort analysis checks scope and
   outer signatures. Signal alternatives compete including their input
   costs. Eligible clip alternatives compete using retained target geometry,
   duration and the shared code budget. The compiler caches alternatives
   across edits and reselects for each show. This hierarchical search can
   miss combinations that only win together. It never deletes alternatives
   inside egg or promises a global minimum.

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

### Execution annotations

An index-only field can stay inside a fold or become a table shared by
strips. The compiler builds both schedules when there is an inferred
field, retaining mandatory source tables and stencil operands. It considers
scalar and eligible batched fills independently. `Execute` records baseline mode, field storage, spatial search,
product grouping, vector fills and operand fusion. The [derived tables](../crates/rules/ir/schedule.rs)
index the original terms by use, region, cover and placement. They have no
independent syntax or rewrite pipeline. Only potentially winning candidates
need a dry run of instruction selection and scratch placement. It produces
the actual VM instructions with resolved offsets. The winning layout
is reused for word encoding. A candidate that fails the
target limits cannot displace a feasible one.

The [IR cost model](../crates/rules/ir/cost.rs) assigns a price vector
of math calls, visits and traffic to each frequency. Its estimate is

```text
C = [nonempty] Q + targets T + strips S + lanes L + geometry
```

The schedule selects covered producers, lookup sites and field groups.
Regional rates propagate from each consumer to its nested blocks. Loop
rates use the interval's largest span capped at the admitted iteration
limit. Independent batched fields share producer dispatches. Unknown
branches charge both sides. Within a filtered reduction, each distinct
uniform guard discounts its remaining suffix by half. For the contribution
the same midpoint estimate follows the accepting path through short-circuit
tests. These rates have no role in deciding equivalence or storage limits.
Early exit, masks, spatial hits, aliases,
cache sharing and the expansion of compound terms can change the actual
counts. This is a ranking heuristic. `work::Schedule` remains a separate
verifier for concrete bytecode and supplies no compiler decisions.

For local decisions compare four full strips on one target. Order by math,
visits, traffic, then the actual total scratch and code size. The show
selector applies the coefficients to the retained geometry of each
candidate under its image budget.

### Where the VM constrains extraction

An equality proposes a different expression. A kernel implements an expression
with specific slots, control and memory traffic. Emission writes the selected
instructions. Keeping these steps separate matters for three kinds of choice.

- A gradient with a scale operand clamps the weight and can skip the sample
  on a dark lane. Reassociating the weight into a separate RGB product can
  lose both behaviors. Keep the matching condition shared between extraction
  and `ir/covers.rs`. A work estimate for the source DAG cannot tell
  how often a lane will be dark.
- A table can replace repeated arithmetic and still issue a scalar `Lookup`
  for each field and iteration. Compare those dispatches with the saved
  arithmetic. Row storage, empty defaults, index clamping and the consumer's
  mask must all survive any change to how the VM reads the table.
- A schedule that extends a live range can fail placement. A variant
  must fit the generic program's arena, selection depth and scan count.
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

`ir/masks.rs` also constructs a conservative strip predicate for eligible
per-pixel filters. It carries strip extents through arithmetic, monotone
functions, remainders by uniform divisors and choices, and bounds sine,
cosine and atan2 by their ranges. It uses the pixel operations for rounding
and negates the comparison that rules every pixel out, so a missing bound
never excludes a strip.

## Scheduling

`lower::plan` eliminates the pixel and loop indices of the typed graph.
Each live term has one record of operands, users, stage, demand region and
target operation. The graph stays immutable throughout planning.

1. **Rewrite from the result.** Visit consumers before their arguments.
   Redirect demand through a chosen equivalence before visiting its operands.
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
4. **Choose instructions.** `lower::kernel` consumes single-use producers
   in the same stage and region, for example a repeated-channel RGB in a color
   mix. The packed mix can broadcast one float directly. The other packed
   operand still supplies the width. A cover claims every producer at once,
   so a rejected hue shift leaves its saturation and intensity available
   to a simpler recolor. Emission also checks adjacent instruction pairs
   before assigning physical slots. See [instruction selection](#instruction-selection).

### Cost and storage

The compiler has two levels of analysis. Before emission, `lower::extract`
folds the typed DAG into small summaries of the terms owned by each
region. Scalar terms, row dispatches and channel passes are distinct.
Ordered operations and expensive kernels restrict speculation. These
summaries compare local schedules while alternative bytecode is still
unavailable. The policy uses explicit reference shapes for decisions shared
across all targets.

After allocation, `donder_compiler::work` interprets the scheduled sections
over abstract values. For example, this estimates a single 73-pixel strip
with contiguous indices. To price a whole clip, pass the iterator or vector
from `ShowBuilder::clip_strips(target, &lowered.program)` instead.

```rust
use donder_compiler::work::{Schedule, Storage, Strip};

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
with `clip_strips`. The example allocates diagnostic buffers. The callback
and its hooks are absent from normal builds. The Criterion `vm_cost`
benchmarks and `benches/calibration/fit.mjs` remain standalone diagnostics.

Local policy uses the following comparisons.

- A uniform condition branches for positive work. A pixel selector has a
  budget of two basic dense passes for avoiding a split and merge. Signal
  reads, folds and scans keep the choice lazy.
- Compare allocated inline and stored schedules over four full strips. A stencil can read its scale directly.
  For a field fitting one strip, compare repeated scalar dispatch with one
  dense pass including two basic setup passes. Compatible inferred outputs
  under one binder share one ordered union of their producer terms.
- Compare scalar and eligible batched fields using the IR rates above.
  Scratch and code bytes break ties. Individual programs must still fit
  192 row bytes per lane, addressable offsets, selection depth and code limits.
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
An over-capacity plan can be emitted again with independent sums.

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

`lower::emit` targets the strip interpreter in `donder-runtime`
(`donder-runtime-types/src/bytecode.rs` defines the format):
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
  Constants, and resource and enum parameters, load once before the query block.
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
- Every value starts in its own slot; liveness over the structured code then
  shares addresses by lifetime and shape. A value read inside a reduction but defined
  before it lives through the whole loop. A value of the query or target block
  read after its block lives to the end and is never shared, since its block
  does not run again before every read; one read only within its block frees
  its slot there. A color's three slots are allocated together. Dense
  virtual slot numbers index the intervals directly. Each scalar or row region of words or flags
  runs its own linear scan ordered by first use, last use and slot number.
  The scans reuse the same temporary storage during compilation.

Programs are trusted: only the compiler writes them, and neither playback nor
the host checks them again. A definition's most general instance, with every
parameter left to playback, must fit the slot, row and nesting limits; that is
checked at compilation. The language server and project loader use the same
allocation pass. Capacity diagnostics and fusion probes stop after allocation.
Only selected programs are encoded as instruction words.

## Instruction selection

[IR covers](../crates/rules/ir/covers.rs) select scaled gradients,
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

Both alternatives must pass allocation to compete on cost. Playback
executes the selected representation without matching or allocation.

`bytecode::layouts` describes each regular instruction by opcode, flag
fields, result bank and ordered source banks. Both word codecs and
`Instruction::visit_slots` expand that declaration. Immediate fields,
variable arity and structured instructions have explicit layouts. Slot
visitation includes every operand. Placement keeps inputs live through
the destination write at the same instruction.

Format 97 uses shared scratch offsets. Re-export prepared shows and update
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

`donder-runtime/src/dsl/vm/strip.rs` runs a program over one strip. A program temporarily partitions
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
