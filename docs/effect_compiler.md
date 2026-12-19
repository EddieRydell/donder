# Effect compiler

The [effect language](effect_language.md) and the show share one compiler.
The [rule directory](spec.md) indexes each translation.
The language crate owns the parser, typed graphs, reference evaluator and VM
instruction set. The model validates invocations. The compiler elaborates
scripts, composes the retained roots of a show and selects their implementations.

| Translation | Source |
| --- | --- |
| Surface to IR | [Elaboration](../crates/donder-compiler/src/elaborate/mod.rs) |
| Checked invocations to a show | [Sites](../crates/donder-compiler/src/stage.rs) and [signals](../crates/donder-compiler/src/composition.rs) |
| IR to equivalent IR | [Substitution and equality saturation](../crates/donder-compiler/src/optimize/mod.rs) |
| IR to VM | [Scheduling](../crates/donder-compiler/src/backend/schedule.rs), [cost](../crates/donder-compiler/src/work/function.rs) and [encoding](../crates/donder-compiler/src/backend/emit.rs) |
| VM words | [Instruction codec](../crates/donder-language/src/vm/word.rs) |

`Compiler::compile` takes an accepted project, a `ShowId` and a `Retain`
selection. A compiler keeps lowered clips across edits when the invocation,
duration, pixel count and live observations match. Unused entries expire at the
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
| What does the source compute? | `elaborate::check_script` and `ir/eval.rs` | Direct evaluation of unsimplified terms in a supplied environment |
| Can this VM express it? | Admission in `work/function.rs` | Bounds, allowed access patterns and available storage |
| What can be replaced immediately? | `optimize/normalize.rs`, `ir/interval.rs` and `optimize/rebuild.rs` | Types, domains, ranges and known bindings |
| What should compete? | `optimize/rules.rs`, `optimize/affine.rs` and `optimize/saturate.rs` | Equivalent typed expressions with finite search budgets |
| What should run? | `work/function.rs`, `extraction.rs` and `extract.rs` | Execution costs, feasibility and show budgets |
| What does the chosen program encode? | `backend/emit.rs` and `vm/word.rs` | Operand layouts, slot lifetimes and instruction words |

The editor checks open terms. A request for bytecode adds VM admission. A reference
expression can be meaningful even if this VM rejects its storage or access
pattern. A target limit cannot justify a source equality. Likewise, the cost
model can rank legal choices but cannot establish that they are equivalent.

## Inspect a program

To compare the same script before and after optional rewrites, inspect
the unsimplified graph and generic baseline first. No fixture or parameter
values are required to print either one.

```rust
fn inspect(source: &str) -> Result<(), Vec<donder_language::script::Diagnostic>> {
    for definition in donder_compiler::elaborate::check_script(source)? {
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
        println!("{}", donder_language::vm::listing(&baseline.bytecode));
    }
    Ok(())
}
```

A source declaration can yield many programs. To reproduce a listing, keep
the parameter bindings, automation, clip duration and target assumptions
with it. Parse and check a library once with `donder_compiler::elaborate::check_script`.
Request generic bytecode with `donder_compiler::compile_definition` or apply
a checked definition to concrete arguments using `CheckedDefinition::invoke`.
For a single application with no extra placement facts use

```rust
fn inspect(call: &donder_language::checked::Invocation)
    -> Result<(), donder_compiler::CompileError>
{
    let lowered = donder_compiler::compile_application(call, Default::default(), &[])?;
    let code = &lowered.program.bytecode;
    println!("{}", donder_language::vm::listing(code));
    println!("{} words, {} instructions", code.code.len(), code.instructions().count());
    Ok(())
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
class, the representative to follow, the operation
and its ordered child IDs. A function names a scoped arena and gives the
argument and signal arities. Each arena owns a single typed body. The listing
expands the reachable nodes on demand. Stars mark the selected closure. An original
`Apply` points to a definition and bindings. Its selected witness points
to `Execute`, residual arguments and any remaining signal inputs. The
trailing listings disassemble live programs. IDs are local to this
compilation. The listing omits discarded resource derivations and local search
histories.

In Starter's `layer_test`, follow the first retained Clip to its
application and interval. The application class contains its original
call, the generic Execute and equivalent implementations. Follow the
selected Apply to its Execute child and find that ID in the program
list. The Slots child supplies target and residual arguments. Compare
the selected and generic tuples to see which operands have disappeared.

The first section lists proposed fixed assignments by template and
matching tuple count. Floats are displayed as bits. The `show costs`
line gives the number of complete trials and reference image size.
Each `frontier` row is one nondominated (work, image, workspace)
triple. The star marks the selected row. The budget line counts net
image growth over the reference, with zero for a shrinking image.
Execution flags permit particular covers when their local premises hold.
Inspect the emitted instructions to see which covers were actually used.

## Syntax and checking

`syntax` holds the lexer, the recursive-descent parser and an untyped AST with
byte spans. A syntax error abandons its declaration and parsing resumes at the
next, so one source can report several errors. `param`, `input` and `sample`
are reserved only where a declaration member starts.

`check` resolves names and types and builds the definition IR directly; every
language diagnostic points at the AST span that produced it. VM admission
reports limits on the requested application, including its definition and clip ID where available. Integers widen to floats in
arithmetic, arguments, annotated lets and `if` branches. A guard or `if` arm in
a skippable position carries an *outcome*: whether it holds a value, and the
value. A skipped branch has no value at all, so a reduction filter reads the
guarded value without a redundant choice, and a `sample` block chooses black.
Array literals exist only while they are indexed or measured.

The surface vocabulary lives in `script/words.rs` and `reducer.rs`. The compiler's
`elaborate/builtins.rs` connects it to signatures and IR. These tables drive name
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
Its diagnostics cover syntax and checking. VM limits apply when an executable is requested.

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

The [IR declaration](../crates/donder-language/src/ir/mod.rs) defines the typed
constructors. The [compiler](../crates/donder-compiler/src/show/expr.rs) matches them exhaustively to produce egg nodes.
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
| `Function`, `Arguments`, `Apply` | A scoped definition applied to an explicit domain, arguments and ordered signal inputs |
| `BoundArguments` | Index into the show's interned calls, including validated values, automation, clock constants and live input identities |
| `Literal` | Typed value used in a residual argument pack |
| `Domain`, `At`, `Snapshot` | The selected target and invariant context, a timed event interval and its captured inputs |
| `Execute`, `Slots` | A function with execution annotations and its residual argument environment |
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
| `GROUP` | Extrema over an observed set of pixels. The VM uses the pixels in one strip. |
| `INPUT` | Logical input identity excluded from constant specialization |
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

The [normalizer](../crates/donder-compiler/src/optimize/normalize.rs) sees
already normalized operands. An IR graph built with this rule interns each
spelling with its result. For example, both orders of integer addition with
zero resolve to the same node. The compiler runs bounded equality saturation
on these normalized graphs. Source construction preserves the original terms.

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

`optimize/rebuild.rs` copies a graph into another with leaves replaced; building in
the target refolds every node. Instantiation, black inputs, fusion and slot
preparation are all rebuilds. When substituting black, use exact bounds
for fixed integer slots. An integer sum is bounded by the product of
its term interval and its possible contribution counts, widened to the
full integer range on possible wrap. If a loop spans zero and its only
filter is the interned neighborhood validity check, the current pixel
witnesses at least one contribution. This proves the positive denominator
of a normalized blur even at a fixture boundary.

## Applications

`check_script` checks a script's declarations into `CheckedDefinition`s, in
declaration order; an effect is an operator with no signal inputs, and its
`kind` says which it was declared as. An `Invocation` binds a definition to
validated values and automation. The surface rules translate that invocation to an application. During substitution fixed parameters become `PARAM` leaves,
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
position). A console supplies the value, integral base, last update time
and optional starting snapshot as logical inputs. The integral is
`base + value * (origin + time - since)` less that snapshot. The VM reads
these observations once per query. Image accounting and emission resolve
input identities through the current show's placement table.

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

`Residual::lower` returns the program (a `Program`: bytecode and its signal
input count) and its parameter values, unbound. A marks parameter that reads
a live collection (`AutomationMapping::LiveMarks`) is a `TIME` leaf whose
value names the collection: playback reads the collection's marks as they
arrive, measured from the invocation's origin, so nothing reads its contents
or length at preparation, and a reduction bounded by its length is rejected
when the invocation is made.

## Global signal graph

[Surface translation](../crates/donder-compiler/src/stage.rs) produces one
`Show` for the selection. Its first edge is the signal output. The rest
keep layers and addressable events, including dormant console voices.
[Composition](../crates/donder-compiler/src/composition.rs) links ports in declaration
order. [Signal rules](../crates/donder-compiler/src/optimize/signals.rs) start from the output.
The same bound invocation on one target shares a class across events.
Timing, IDs and snapshot writes stay on the individual clip sites.
The [console term](../crates/donder-runtime/src/host/builder/console.rs) retains ordered event
actions, live bindings, marks, played values and voice references.
Voices follow declaration order. A console listing prints this term
alongside the graph. Its memory contribution is fixed across choices.
Only the selected show writes these tables into the playback image.

1. **Black signals.** A disabled or empty layer is black. Reading a black input
   folds to black (`Residual::with_black_input`), and an operator that becomes
   constant black is dropped from its consumers and the root. This requires
   an unconditional result (`fixed_color`). The public `constant_color`
   query may also infer black under finite input observations. Playback
   cannot use that assumption for an arbitrary upstream signal.
   Each operator kept also records the one color it produces while every input is black,
   when folding all of them proves there is one
   (`Residual::black_input_color`); playback fills its frame with that color on
   frames where its inputs are black instead of running it.
2. **Signal demand.** After binding and black substitution, retain one port
   per distinct live signal. A direct read of the current pixel names the
   existing signal. Renumbering also covers addressed reads, stencils and
   scans. Traverse the resulting graph backwards from the output to count
   live consumers. Only live nodes are assembled.
3. **Fusion.** An operator consumed once can be substituted into its consumer
   (`Residual::fuse_input`) at its only read site, on the current pixel, and
   runs at the consumer's time. A scan's or stencil's input keeps the
   boundary, and so does a fused program beyond the row or nesting limits.
4. **Extraction.** Price residual applications and their inputs, including
   the unfused option. Walk selected edges in dependency order. Bind
   winning programs to their arguments and intern their encoded images.

## Fixed expressions and parameter slots

The [frontier rule](../crates/donder-compiler/src/optimize/fixed.rs) evaluates each expression fixed for the instance. The fixed nodes
that a playback-time node reads, the *frontier*, become parameter slots holding
their values, after the automated parameters. Division by a fixed value
multiplies by a prepared reciprocal slot. Two clips can share the same
instructions even if every value in those slots differs. The image builder
also interns identical sequences of encoded words and resource handles.
Floating point words compare by bits. Live values and voice state have
separate storage.

### Which values become instructions?

The frontier rewrite abstracts fixed values at their uses by dynamic
expressions. A template contains the resulting body and ordered formals.
Each application supplies the corresponding literal operands. A template
hit requires the same typed structure, parameters, loops, inputs and root.
Only the selected program is encoded. The reference translation remains
available through `compile_baseline`.

Closed clips and operators may share a partial application. For
example, three calls with one common frequency and different phases
can share a definition fixing only the frequency. In the listing,
group selected Apply nodes by their Execute child and compare their
Slots children after the domain and optional black response.

The [application rule](../crates/donder-compiler/src/optimize/partial.rs) matches the
whole show in egg. A product `Calls(a,b,...)` groups clips that can use
the same substitutions. `CallAt(i, calls)` projects one call. Rewriting
a product changes the shared function while preserving the individual
arguments and event identities. Operators retain their signal operands.
The [generation limits](cost_semantics.md#whole-show-extraction) apply
before any comparison of implementations. The [substitution](../crates/donder-compiler/src/optimize/templates.rs)
folds the new constants and compacts unused operands. A fixed operand
that eliminates a branch can also remove the branch's other inputs.
Each family admits up to eight joint zero/one patterns and eight further
patterns sharing fixed values or filling spare capacity with entire
tuples. Discovery uses support, duration and assignment order. It is
independent of the final budget and target policy.

### Choosing a whole show

The [whole-show judgment](cost_semantics.md#whole-show-judgment) charges
the programs, bindings, resources and geometry actually retained by
each complete selection. Record bytes and scratch extents come from
the selected IR. The [layout rules](../crates/donder-compiler/src/layout.rs) count
sections, shared resource identities and peak live signals for each derivation.
The cost judgment shares typed parameter projection and the resource
identity relation with emission. It reuses a binding's demands across
choices and charges only the resources reached by each selection.
Only a winning definition needs an instruction stream.

`Compiler::frontier()` exposes the most recent nondominated triples.
Work is an analytical, duration-weighted score. Image and playback
workspace are measured in bytes. The default policy minimizes work
subject to an allowance of 4 KiB of net image growth for a sequence
and zero for a console. `Compiler::with_specialization_budget(bytes)`
sets that allowance. A replacement gets credit for code and arguments
that disappear. Even zero permits smaller specialized programs.

For target-specific scoring use [`work::Target`](../crates/donder-compiler/src/work/target.rs).
The score receives a complete event vector and the image and workspace
sizes before any dominance comparisons. `compiler.estimate()` exposes
that input for the selected show. The weights below are illustrative.

```rust
use donder_compiler::{Compiler, work::{MemoryPolicy, Target}};

let mut target = Target::default();
target.weights.divisions = 8;
target.weights.row_reads = 2;
target.workspace = MemoryPolicy { limit: Some(128 * 1024), pressure: 500 };
let mut compiler = Compiler::with_target(target);
let show = compiler.compile(project, show_id, retain)?;
```

`target.objective = Some(|e| e.events.row_reads.max(e.events.lane_ops))`
replaces the weighted sum. Hard limits and pressure still apply. Pressure is measured in score units
and a show score integrates over ticks. A small coefficient can be
negligible for a long show. The specialization growth allowance remains
separate. Use `compiler.set_specialization_budget(usize::MAX)` to make
the target limits the only memory constraints beyond VM admission.
`set_target` reuses the rewrite cache and invalidates the last selection.
The compiler methods `compile_definition` and `compile_application` use
the same profile for standalone bytecode. The free functions use defaults.

For a different ordering of an existing frontier, supply a monotone loss. This example prioritizes
the smallest playback buffer, then the smallest image.

~~~rust
let mut compiler = Compiler::with_policy(|p| {
    ((p.workspace as u128) << 64) + p.image as u128
});
let show = compiler.compile(project, show_id, retain)?;
for point in compiler.frontier() {
    println!("{point:?}");
}
~~~

A custom policy replaces the net growth allowance. This interface
recompiles to materialize another selection. The frontier includes only
derivations admitted by [rewrite scheduling](cost_semantics.md#whole-show-extraction).

On edits the compiler reuses unchanged clips' alternatives and recalculates
demand. It discards temporary e-graphs and prunes unused clip entries. Cached
choices retain their bodies, symbolic costs, live intervals and any encoding already used.

### Bounded equality saturation

A standalone definition uses the entire declared parameter domain. A
concrete call checks the reachable body after rewriting. For example a
table of up to 200 entries can be legal at a call known to use 16 entries.
The loader and language server both use source checking alone.

Each lowering starts with the typed graph after binding. Fixed values retain
a few facts that hold for the entire template. A finite coefficient can
annihilate a zero, a strictly ordered gradient inside the unit interval
already extends its endpoint colors, and a strictly ordered curve with unit
values interpolates inside that range under the real arithmetic policy.
Exact coefficients remain binding slots. Template equality includes the
facts. Partial applications can additionally substitute fixed numbers. Range proofs and folding apply to both forms.

The compiler explores equivalent expressions in four steps.

1. `optimize/rules.rs` and `optimize/affine.rs` build witnesses with the ordinary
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
2. The [egg runner](../crates/donder-compiler/src/optimize/saturate.rs) interns the scope
   with the same heads and ordered edges as the module. Region equations
   and typed scalar patterns share a budget of six explicit unions per
   binder and three iterations. The node limit is the initial arena length
   plus 48. A Rust premise can inspect four witnesses per operand and
   sixteen combinations per substitution. There is no elapsed-time cutoff.
   Region matches visit pixel expressions first, preferring those inside a
   loop in each group. The pattern list puts integer powers and eliminating
   mixes ahead of reassociation. Ordering matters when the union budget
   runs out. [Application priority](cost_semantics.md#whole-show-extraction)
   separately decides which alternatives reach a large show.
3. The [function rule](../crates/donder-compiler/src/optimize/realize.rs) closes each
   demanded scalar class consistently inside the binder and rejects back
   edges. Masking and compaction can produce different typed graphs.
   The backend derives one deterministic schedule per graph. Standalone
   compilation compares feasible candidates by reference work and footprint.
4. The [whole-show judgment](../crates/donder-compiler/src/extraction.rs) ranges over
   the Cartesian product of reachable signal derivations and clip choices
   after the last egg rebuild. It borrows the graph immutably. The
   [selector](../crates/donder-compiler/src/extract.rs) minimizes a monotone
   policy on the resulting frontier. The guarantee is relative to the
   terms generated and the specified work model.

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

[Support inference](../crates/donder-compiler/src/backend/cull.rs) can discard a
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

* [`tabulate-distinct-keys`](../crates/donder-compiler/src/backend/projection.rs)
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
* [`fuse-offset-domain`](../crates/donder-compiler/src/backend/projection.rs) requires
  each producer input to factor through the translated pair or a uniform
  independent of the loop. It rejects a direct use of the index, an
  extra field or a raw pixel input. `Tile` packs consecutive offsets and
  distinct base pairs into at most 128 rows. It compacts the translated
  pairs with the same bitwise equality, runs the shared producer and
  composes the inverse maps. The consumer still sees the original
  per-pixel order, selection and multiplicity. No frame cache is needed.
* [`index-disk-reduction`](../crates/donder-compiler/src/backend/spatial.rs) recognizes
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

The [scheduler](../crates/donder-compiler/src/backend/schedule.rs) infers
field storage, producer order, product grouping and fusion. Compatible
fields batch together. Each resulting `Execute` refers to a closed graph with
one set of facts about uses, regions, kernels and placement. Cost and
emission consume the same facts. Changing the cost weights can change the
chosen expression. It cannot request a different schedule for that expression.

The [stable compaction rule](../crates/donder-compiler/src/backend/compact.rs) applies to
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
nodes. The [structural fold](../crates/donder-compiler/src/backend/fold.rs) visits this
resolved execution over logical names and has two interpretations. During extraction the [algebra](../crates/donder-compiler/src/work/algebra.rs)
combines counts for each straight region, keeping abstract facts needed
by control and data-dependent work. It also derives lengths and lifetimes.
The [work evaluator](../crates/donder-compiler/src/work/infer.rs) applies
those summaries to a strip stream. An adapter supports queries on decoded
programs. Only emission interprets the selected rules as instructions,
assigns physical addresses and writes the image.
The [target policy](../crates/donder-compiler/src/work/target.rs) orders completed work
vectors. The listing reports the reference vector, loss, arena extent,
depth, scans and installed program bytes. Clip comparisons use the
actual retained strips instead of the four-strip reference query.

### Where the VM constrains extraction

An equality proposes a different expression. A kernel implements an expression
with specific slots, control and memory traffic. Emission writes the selected
instructions. Keeping these steps separate matters for three kinds of choice.

- A gradient with a scale operand clamps the weight and can skip the sample
  on a dark lane. Reassociating the weight into a separate RGB product can
  lose both behaviors. Keep the matching condition shared between extraction
  and `backend/kernel.rs`. A work estimate for the source DAG cannot tell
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

`backend/cull.rs` also constructs a conservative strip predicate for eligible
per-pixel filters. It carries strip extents through arithmetic, monotone
functions, remainders by uniform divisors and choices, and bounds sine,
cosine and atan2 by their ranges. It uses the pixel operations for rounding
and negates the comparison that rules every pixel out, so a missing bound
never excludes a strip.

## Scheduling

The VM scheduler derives a placement for every demanded expression.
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
   to a simpler recolor. These covers participate in the IR cost judgment.
   See [instruction selection](#instruction-selection).

### Cost and storage

Execution choices determine which terms can share work. The same
event rules produce a ranking estimate under explicit assumptions and
intervals for validation. The following diagnostic computes bounds from
the selected bytecode for a single 73-pixel strip with contiguous indices.
For a complete clip, pass the iterator or vector from `ShowBuilder::clip_strips`.
Ranking uses the IR summary with its range and filter proofs.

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

`lower::emit` targets the strip interpreter in `donder-runtime`
(`vm/types/bytecode.rs` defines the format):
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
- Each definition gets a logical name unless it aliases another value
  or writes a join result directly. The [lifetime rules](../crates/donder-compiler/src/work/lifetimes.rs)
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

[IR covers](../crates/donder-compiler/src/backend/kernel.rs) select scaled gradients,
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
