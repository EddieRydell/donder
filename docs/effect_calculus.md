# From a signal to a strip

The [effect language](effect_language.md) defines observations. The [compiler](effect_compiler.md) has to implement those observations at a particular time, target and pixel. This is the contract between its rules. The notation here describes the typed graph, including products of graph nodes. It adds no surface syntax.

## 1. Core and observations

Let q include the time, automation and resource observations for a query. Let t be the target and p a valid pixel of that target. A signal of A denotes a function (q,t,p) → A. An operator with n inputs is an effect with n free signal variables. Reading a layer applies its signal to the original query and the indicated coordinate. Substitution through a layer must preserve that coordinate, timing, visibility and any conversion at the edge.

A field over I of A denotes I → A. I is a finite ordered set of indices, normally the integers in [lo, hi). Bounds can depend on outer variables. Storage is a separate decision. For each observation fix an environment Γ of typed variables, including bound parameters and input signals. Use these typing and interpretation rules.

| Term | Typing premise | Observation |
| --- | --- | --- |
| x | Γ(x) = A | the environment's A |
| let x = e in b | e : A and b : B under Γ,x:A | b with x bound to e |
| (a,b), projection j | product of component types, j in range | componentwise, then select j |
| f(a₁,…,aₙ) | primitive signature A₁ × … × Aₙ → B | apply f to the observed arguments |
| choose(c,a,b) | c : Bool, a,b : A | a if c, otherwise b |
| [i ∈ I]e | e : A under Γ,i:Int | field with entry j equal to e[i ← j] |
| at(x,j) | x : I → A, j ∈ I | x(j) |
| fold(I,z,step) | z : A, step : A × Int → A | z followed by one step per index in order |
| scan(I,z,step) | same as fold | field of successive states in traversal order |

Bindings use capture-free substitution. Sharing a node means sharing a definition. It does not prescribe how often to evaluate it. Expand a user function by binding its arguments. Enumerated choices generalize choose. A guard denotes an optional contribution, so false leaves the state unchanged. A skipped sample is black. Missing numeric data and no contribution are distinct. An empty source array returns its element default. Otherwise indexing clamps to the original logical range before at. A prefix table includes the initial state.

Use the [numeric rules](effect_language.md#numeric-rules). Ordinary real identities may change intermediate rounding, including in noise. Retain preconditions such as nonzero divisors, the behavior of missing data, integer wrapping, resource access bounds and tie order. Real algebra alone cannot justify a memory access or a bound on rounded machine indices. A transform used to exclude work must preserve every contributing observation, including at boundaries.

For a reduction use its specified initial state and combine operation. Any and all start at false and true. Sum starts at zero. Color max starts at black. First carries a found bit and the chosen value, keeps the first hit and returns its default on a miss. Last replaces the choice on each hit. Projecting a product of independent folds commutes with each step. Selecting the payload of a minimum instead requires the same winning index, including ties. Eager evaluation is legal only for total operations over valid observations.

### Optional numbers and optional contributions

Let R be the finite binary32 values, including signed zero. Each arithmetic
primitive computes in its specified precision. Write Q for projection of a
machine result into the language. There is no source infinity.

```text
N          = Missing | Present(R)
Float      = N
Color      = N × N × N
Term A     = Skip | Keep(A)
Q(x)       = Present(x) when finite(x), otherwise Missing
lift(f, Present(x₁), …, Present(xₙ)) = Q(f(x₁, …, xₙ))
lift(f, …, Missing, …)              = Missing
is_present(Present(x)) = true       is_present(Missing) = false
value_or(Present(x), y) = Present(x)
value_or(Missing, y)    = y
guard(false, e) = Skip                guard(true, e) = Keep(e)
step(s, Skip)   = s                   step(s, Keep(e)) = combine(s,e)
```

Use lift for ordinary scalar arithmetic. An undefined result is missing,
including division or remainder by zero, log of a nonpositive value and
atan2 at the origin. Power propagates a missing operand even for exponent
zero or base one. Overflows become missing **before** any subsequent
observation. Thus `1 / (1 / 0)` is missing. Lift arithmetic and fallback
pointwise over color, broadcasting a scalar where the signature allows.
Projection commutes with these operations. A single missing component
does not invalidate its siblings. Equality of colors is conjunction of the
three component comparisons. Comparisons are total observations as below.

The distinction between `Skip` and `Keep(Missing)` is observable. For
example a skipped term leaves a sum unchanged, while a missing term makes
it missing. A false guard at the sample boundary yields black. Missing
light multiplied by zero remains missing.

A numeric refinement consists of an interval enclosing present results
and a bit indicating possible absence. An unproved bound includes all of
R. Join takes the interval hull and ORs absence. A lifted operation ORs
input absence and possible domain failure or overflow. Fallback ANDs
absence. A successful ordered comparison or equality proves both operands
present, as does a failed inequality. A branch may assume those facts
only until it rejoins. The compiler can conservatively widen any result.
A proof of presence justifies `x * 0 → 0` under the rounding policy above.
Presence alone cannot justify reassociation across possible overflow.

In the VM a present number occupies one float slot and a missing number
occupies the same slot with a NaN encoding. Three independent slots suffice
for color. No tag array, heap allocation or channel clamping is required.
A private representation may delay Q only through operations proved unable
to turn an invalid input back into a present value.

### Surface and IR signatures

The following is abstract syntax. The [surface tree](../crates/donder-language/src/script/syntax/ast.rs)
defines the payloads including annotations and source spans. Stars denote
finite lists, brackets optional data and + a nonempty list. Names in a
pattern bind in the continuation. The declaration environment supplies port
types, parameter bounds and resource domains.

```text
M ::= (enum*, function*, definition*)
definition ::= (effect | operator, name, metadata, parameters, inputs, [B])
function ::= (name, typed arguments, result type, B)
P ::= name | ignore | tuple(P,P+)
B ::= (statement*, e)
statement ::= let(P,[type],e) | guard(e,[e])
e ::= literal | name | field(e,name) | call(name,e*) | index(e,e)
    | unary(u,e) | binary(b,e,e) | if(e,B,e) | match(e,arm+)
    | array(e*) | tuple(e,e+) | item(e,n) | block(B)
    | reduce(r,i,lo,hi,inclusive,[around(port,edge,[name])],B,[B])
    | scan(direction,port,decay,[(name,B)])
arm ::= ([option], fields*, e)
```

Write G = (P,S,V,L,o) for a typed graph with ordered parameter descriptors
P, input ports S, a topologically numbered node arena V, a table L of binder
records, and output o. The public definition has a color output. A local
product is a tree of roots. The [IR signature](../crates/donder-language/src/ir/mod.rs)
defines the operators and payloads once. Node references stand for edges.

```text
V[n] ::= Constant(v,A) | Param(k) | ParamIntegral(k) | Context(c)
       | f(n₁,…,nₐ)                       a ∈ {1,2,3,4}
       | Call(helper,actuals,bound_body)
       | Select(c,t,e) | Switch(tag,arms) | Items(nodes)
       | LoopIndex(i) | Reduce(i) | Read(port,address)
       | Neighbor | Scan(direction,port,decay,body)
       | Pick(index,items) | Tap(i,port,edge,[weight],[scale],[pixel])
L[i]  = (reducer,lo,hi,index,[filter],body,[default],placement facts)
```

The Core subset excludes Pick, Tap, Entry, Live, GroupMin and GroupMax.
Every use of `LoopIndex(i)` is dominated lexically by its binder. Its bounds
and default are outside that scope. A Neighbor denotes the sample in the
nearest enclosing scan contribution or tap weight. When rebuilding across
arenas, substitute free leaves and map each bound id to a fresh id before
entering its scope. User names disappear at elaboration.

For G ⊢ n : (A,D,F), A is the storage-independent type, D the union of
observation dependencies and F the set of free loop indices. Primitive
signatures give A. Context and resource observations introduce their own
dependencies. A constant has empty D and F. LoopIndex(i) has F = {i}.
A helper leaf inherits the dependencies and refinements of its bound
result, including presence through identity calls. Ordinary primitive
application unions the child dependencies and adds the primitive's
intrinsic dependencies. Reduce(i) removes i from the body's and filter's
free indices, then joins the bounds and default. Its result type follows
the reducer table below. Selection requires a boolean or a tag covering
the arms, all with a common result type. Presence and interval analysis
refine these judgments. An unknown refinement authorizes no rewrite that
requires the missing fact.

The execution annotation determines demand regions, axes, producer
groups and covers for these same nodes. Erasing placement leaves the same observation.
Entry(t,i) denotes t[i] with a proved valid index. Pick clamps to literal
items. Live observes a logical input. GroupMin and GroupMax bound the
observed pixels, a singleton for reference evaluation and a strip on the VM. Tap
binds the neighbor at offset i and multiplies it by its sample, offset and
pixel factors, with omitted factors equal to one. A skipped edge has no
contribution. These interpretations constrain every implementation rule.

### Judgments and phase boundaries

The judgments cover script modules and their applications in a selected show.
A script includes declarations, helpers,
parameters, signals, resource queries and audio requests. Project document
resolution, routing and physical color conversion supply or consume
observations outside the module.

```text
Γ ⊢ s ⇝ e : A        elaboration, with bindings and diagnostics
ρ ⊢ e ⇓ v            observation in a valid environment
F ⊢ e ≃ e′           optional equation under proved facts F
Δ ⊢ e ↦ p            choose an equivalent IR term with execution annotations
σ ⊢ p ↦ code, slot   instruction selection into virtual slots
```

For each demanded coordinate j, Δ relates source observations to available
scalars, rows and resource handles. The realization obligation is that
reading p at j agrees with observing e there. The instruction obligation is
that executing code on a valid σ writes this value to slot on every active
lane while preserving other live values. Allocation may rename slots
injectively over intersecting live ranges, preserving contiguous RGB groups.
Word encoding preserves the selected instruction and operand order.

A module elaborates in declaration environments for types and function
signatures, then in a lexical environment per body. Check each function
independently and instantiate its body at its calls. Reject duplicate or
unbound names, cycles, ambiguous or ill-typed operations, invalid fields and
nonexhaustive choices. An effect has no input ports. Each operator port
introduces a free signal variable. Parameter ranges, defaults and types
constrain admissible bindings. The audio settings of an invocation must
remain fixed throughout it. Binding maps declared curve ranges once, then
appends the analysis tracks. The reference and both compilation paths must
use this same binding.

Core is the image of elaboration. The graph interns identical syntax,
including the identities of bound indices. Construction checks
[`Op::is_core`](../crates/donder-language/src/ir/mod.rs). Its constructors
are constants, parameters, parameter integrals, context observations,
unary through quaternary primitives, `Call`, `Select`, `Switch`, `Items`, `Read`,
`Reduce` binding `LoopIndex`, and `Scan` binding `Neighbor`.
Products are trees of node references. No target callback participates.
An indexed read of local storage (`Entry`), a literal selection (`Pick`),
`Tap`, group extrema and logical inputs are IR constructors introduced by implementation rules.

### Whole-show terms and equality

The [IR](../crates/donder-language/src/ir/mod.rs) describes lexical expressions.
The [compiler](../crates/donder-compiler/src/show/expr.rs) links them into shows. Let g
identify a lexical scope. A local node has type g.A for a value type A.
A definition takes an environment Γ of parameter values, automation and
context bindings and k ordered input signals. A residual function takes
a vector V of residual values and its remaining signal inputs. An effect
has k = 0. S is a signal sampled in the appropriate time and pixel domain.

```text
Call(f, actuals, bound_body)             : g.A
Function(g, body)                        : (Γ, Sᵏ) → S
BoundArguments(domain, call)            : Γ
Arguments(domain, actuals*)              : Γ
Execute(annotations, Function(h, body))  : (V, Sʲ) → S
Slots(domain, [black], literal*)         : V
Apply(f, b, inputs)                      : S       when f accepts (b, inputs)
Clip(identity, S, At(t,d), snapshot*)    : event
Layer(identity, enabled, event*)                   : S
Mix(S*)                                  : S
Black                                    : S
Show(output, layers*, retained_events*)  : show
```

A helper call denotes its bound result in the definition's lexical
environment with the actuals substituted. Argument edges preserve their
positions even when the body ignores one. Following just the body edge
eliminates the call. Tuple patterns project ordered leaves. No substitution
may introduce free loop indices or capture a scan neighbor.

A clip restricts the invocation to its site, local clock, target and
automation snapshots. A console voice obtains its activation from the
event stream. A disabled or empty layer produces black. Enabled layers
use the layer composition law below. A mix combines its ordered inputs
with the specified black seed. Retained events and layers remain observable
even when the output is independent of them. Fixture selection, event
routing and output encoding constrain the environment of this judgment.

The application rewrite is valid exactly when every admitted observation
of the source under b equals that of the residual function under v and
the rewritten input edges, subject to the numerical contract below.
Equality belongs to the application. Baking a value cannot establish
equality of open functions at other bindings. Substituting an upstream
signal for a port must preserve the coordinate, query and target of every
read. The single-consumer restriction on fusion limits duplicated work.

An execution annotation selects storage, lookup strategy, grouping,
batching and operand covers. Erasing it preserves observations. Region
and use tables are derived from the remaining term and this annotation.
Only well-scoped, acyclic witnesses with feasible scratch layouts can
reach the VM. Price ranks witnesses after the semantic premises hold.
The local arena checks value types and binder identities. The module
checks outer sorts and lexical scope on insertion and sort agreement
on union. These checks do not prove arbitrary Rust rule premises.

### When a rule may replace a term

There are two useful judgments. For exact replacement, quantify over
every environment satisfying F and every demanded coordinate. The terms
must have the same type, free bindings in scope and the same observation.
Compare presence per channel before comparing present values. In a fold
compare `Skip` and `Keep` tags first. Do not use the language's `==` as
this metalanguage comparison. Two missing observations agree even though
neither passes a numeric equality test. For an exact rule, preserve any
observable representation details too, for example the bits hashed by
`rand`.

For an algebraic replacement the present arithmetic expressions must
agree in the real interpretation of the primitives covered by the law.
Carry the side conditions for partiality, including overflow and missing
inputs, separately. Evaluating the chosen expression in binary32 can
change rounding. That change can reach an enclosing comparison, index
or hash. This judgment alone implies no bound on the final channel error.
A numerical tolerance on rendered samples would not even be transitive,
so it cannot define an e-class. Memory safety and addressing proofs use
the actual chosen representation.

For example, under the algebraic policy,

```text
F ⊢ present(x)                 F ⊢ c : Bool
────────────────────           ─────────────────────────────────
F ⊢ x × 0 ≃ 0                  F ⊢ choose(c,x,x) ≃ x
```

The second rule needs no presence premise. Choosing the same observation
preserves absence. Conversely, if x is missing, `value_or(x × 0, 1)`
gives one while `value_or(0, 1)` gives zero. The first rule cannot be
unconditional. For a field apply the premise at every demanded index.
For a fold show that related states stay related after each kept or
skipped step, including the seed and final projection.

Directed rules use a different argument. Their left and right sides can
belong to different languages, so they relate observations through Δ or
σ instead of adding the two sides to one e-class. Structural induction
composes the rules if each constructor consumes related operands and
produces a related result. For example, allocating a row must supply the
same element at each active index for its full live range. Pricing a row
can choose between implementations only after this obligation holds.

### Elaboration and scope

The syntax and overloads are in [the language reference](effect_language.md)
and the [generated signatures](effect_builtins.md). Their interpretation is
the following translation. The result is a closed color term except for the
declared parameters, signal ports and observations. Node identity is local
to one graph. A free loop index from another graph is never interchangeable.

| Source | Core |
| --- | --- |
| Literal, constant, identifier | Typed value or nearest lexical binding. Hex colors decode to three float channels. Enum options belong to their declared domain. |
| Function, call, tuple pattern, field | Check argument and result shapes. Bind actuals capture-free and construct a `Call` per result leaf in declaration order. The call graph is acyclic. |
| Parameter with option fields | Bind the tag, then field slots in parameter and option order. Only the chosen arm observes its fields. Inactive fields have defaults. |
| Boolean conjunction and disjunction | `choose(a,b,false)` and `choose(a,true,b)` respectively. Negation complements a boolean. |
| Conditional, match | Observe one arm of a common shape. An exhaustive match indexes its arms by the declared option order. Project choices componentwise. |
| Statement guard | Translate a block to a pair of validity and result. A failed guard selects its alternative, or makes the current contribution absent where skipping is allowed. A guard in a sample with no alternative selects black. |
| Array literal, text | Finite zero-based field. Text operations use character codes. A source index clamps to the field, with the element type's default for an empty field. `Entry` requires a proven in-range coordinate. |
| Time, duration, rate, geometry | Project q, t or p. Progress is time divided by duration. Frame is the integer part of time times rate plus 0.5. Pixel fraction is index divided by max(count − 1, 1). Operators use fixture-local index and count. |
| Parameter integral | Observe the integral over elapsed clip time, equal to the constant parameter times elapsed time for a fixed binding. Automation supplies its accumulated integral. |
| Audio builtin | Bind an analysis track by its clip-fixed settings and read channel and time from that resource. Equal analysis requests share the observation. |
| Builtin or operator | Resolve a typed overload, insert conversions and expand derived operations using the [builtin table](../crates/donder-compiler/src/elaborate/builtins.rs). For instance, normalize divides a point by the square root of the sum of squared components. Both spellings of power become the same binary primitive. |

For a declaration with a well-typed body, these are the remaining type
constructors and implicit arguments used by the translation.

| Form | Rule |
| --- | --- |
| Parameter | A slot holds its declared type. Array, text, marks, curve, gradient, font, image and track values are immutable. Enum domains carry option order and payload shapes. |
| Resource call | Observe the resource at the supplied arguments. Curve and gradient subscripts are samples, while text and array subscripts are clamped integer observations. Audio analysis is a track parameter with settings fixed by the invocation. |
| Unary and binary expressions | Negate a number, complement a boolean, or resolve the numeric, color or comparison operation at a common operand type. Ordinary division widens integers. Integer floor division retains integers. Color multiplication places the color first when the other operand is scalar. |
| Product operations | Resolve componentwise with matching shapes or broadcast the scalar argument where allowed. Dot sums pairwise products. Length is the square root of the self dot product. Distance is length after subtraction. Normalize divides by length. Rotate applies the two-dimensional sine and cosine matrix. |
| Function result and sample | Unify the result with its annotation at each call. A sample must produce a color on every kept path. |
| Iteration | Bind a fresh integer index. Both endpoints are evaluated in the outer scope. Inclusive syntax adds one to the upper endpoint with the ordinary integer rule. The admitted range must respect the language iteration bound, proved at checking or at binding for length-dependent bounds. |
| Table | Entries are total and independent of pixels, signals, enclosing indices and ordinary reductions. A running sum also requires an additive element type. |
| Reduction | The kept body must admit the chosen combine operation. First and last require a same-shaped default except where black is implicit. Product extrema use the first leaf as key. |
| Scan | The named input is a signal port. Decay is fixed over the query. Its body binds a color sample and returns a color. |

More precisely, write B for block elaboration and E for expression
elaboration. The following equations also specify the guard scope.

```text
B(let pattern = e; tail, Γ) = B(tail, Γ extended by bind(pattern,E(e,Γ)))
B(guard c; tail, Γ)         = choose(E(c,Γ), B(tail,Γ), Skip)
B(guard c else a; tail, Γ)  = choose(E(c,Γ), B(tail,Γ), B(a,Γ))
B(returned expression e, Γ) = Keep(E(e,Γ))   for a value expression
sample(Keep(c)) = c                         sample(Skip) = black
bind(_, x) = ∅                              bind(name, x) = {name ↦ x}
bind((pᵢ), (xᵢ)) = disjoint union of bind(pᵢ, xᵢ)
```

A tail block, conditional or match transmits the enclosing permission to
skip. Only a kept branch supplies a payload. A value position requires
a result on all paths. Pattern arity must agree recursively. Tuple item
selection is zero based. Enum matching expands a wildcard into the
uncovered cases, binding fields in their own arm only. An array access
uses a zero-based element coordinate even for a table built over a nonzero
range. Reads of an input by index use a fixture coordinate instead.

Each row of [the signature inventory](../crates/donder-compiler/src/elaborate/builtins.rs)
carries a required elaboration rule. Resolve the applicable arity and
minimize (floored arguments, widened arguments) lexicographically. Apply the
chosen conversions, then construct its primitive, expand its body, lift over
the product shape, bind a named parameter integral or issue the audio
request. Repeating arguments reduce left to right. For context names the
row supplies a constant, a projection or a derived expression. These rows
and the exhaustive matches for expressions, statements and primitives
are executable parts of this definition. The generated signatures document
the allowed argument types and resource-specific units.

Implicit conversion to an integer argument, annotated binding or loop
bound requires a presence proof. It inserts floor then saturating conversion.
Explicit `int` truncates and chooses zero on missing. Clamped indexing
chooses index zero on missing. Integer to float rounds to binary32. Arithmetic on integers
wraps modulo 2³² with signed interpretation. Integer floor division and
remainder by zero produce zero. Remainders follow the divisor's sign.

### Primitive interpretation

The executable definitions of the scalar operations are
[eval.rs](../crates/donder-language/src/ir/eval.rs) and
[sampling.rs](../crates/donder-language/src/sampling.rs).
These functions specify rounding and resource interpolation wherever the
mathematical description alone leaves an implementation choice.

| Family | Meaning |
| --- | --- |
| Arithmetic | Negation, absolute value, addition, subtraction, multiplication, division, remainder, minimum, maximum and power act at the resolved type. Float operations use lift and Q. |
| Scalar math | Floor, ceiling, nearest with half away from zero, square root, sine, cosine, tangent, exp, natural log and atan2(y,x) use the shared scalar math. Angles are radians. Invalid arguments give missing. |
| Tests and missing data | Integer comparisons use signed order. Scalar equality compares values, color equality all channels. Any comparison of a NaN component is false except inequality. `is_nan(x)` is `x != x` and `is_present(x)` is `x == x`. `value_or` selects the first nonmissing argument, or the last when all are missing. |
| Interpolation | Min and max propagate NaN. Clamp is min(max(x,lo),hi), including reversed limits. Mix is a + (b − a)t with no clamp. Smoothstep normalizes by (hi − lo), clamps the quotient to [0,1], then applies t²(3 − 2t). |
| Random | Hash a nonmissing seed's float bits with the 32-bit avalanche in sampling and divide its top 24 bits by 2²⁴. An additional key k hashes 1024 times the previous result plus k. A missing seed stays missing. |
| Color | RGB constructs a triple. Red, green and blue project it. Arithmetic works componentwise with scalar broadcast where typed. Inversion subtracts channels from one. Intensity is their maximum. HSV construction and hue and saturation use the shared sector and chroma functions, with hue in turns. Saturation is zero at zero intensity. Chroma is value times saturation. Zero chroma gives gray at that value without observing hue. A missing saturation still gives missing chroma. The channel range is unrestricted. |
| Curves | Hold endpoints and interpolate linearly between distinct points. Integral is signed area from zero. Crossing selects the first arrival or the last arrival at or before the supplied position. An empty curve or absent crossing yields missing. |
| Gradients | Hold endpoints, interpolate in the authored color space and decode to float RGB. An empty gradient is black. A one-stop gradient is constant. |
| Marks | Length counts marks. Time and duration outside the collection are missing. Label character outside either dimension is zero. Previous index is the last mark at or before the query, or −1. |
| Font and text | Font height and advance are in font pixels. Sample glyph coverage at the pen-relative coordinate. Missing glyphs have zero advance and coverage. Text layout expands into field, prefix and coverage operations. |
| Image | Width, height, frame rate and frame count are resource metadata. Frame number wraps by frame count. Sample filtered color at the coordinate measured from the lower left, with black exterior. An empty image gives black. |
| Tracks and partition | A track interpolates neighboring time samples, with zero outside the available channel or time range. Partition counts the leading entries ≤ the key in the specified ascending prefix. |

### Binders, addresses and boundaries

Evaluate both endpoints in the enclosing environment. An inclusive end
adds one in the integer type. Empty ranges take no steps. Iterate upward
unless a backward scan or reverse implementation of last is specified.
A table has one entry per index. Rebasing from lo makes index lo entry
zero. A running sum stores zero followed by one additional state per term.
Table bodies cannot skip entries. The length judgment uses mathematical
integers on the two observed endpoints, after any inclusive-end conversion.

```text
lo ∈ [a,b]     hi ∈ [c,d]
─────────────────────────────────────────────────────────
|[lo,hi)| ∈ [max(0,c−b), max(0,d−a)]
```

Checking, binding, field analysis and target admission use
[`Interval::iterations_to`](../crates/donder-language/src/ir/interval.rs)
for this rule. A prefix adds one to each length bound. Once the VM has
proved the field fits, emit `max(hi,lo) − lo` for the entry count. Both
operands fit an integer and the difference is between zero and the proved
limit. Subtracting first could wrap on a reversed range, even an empty one.

| Fold | Seed | Kept step |
| --- | --- | --- |
| Sum | 0 or black | Add the contribution. |
| Maximum | Least signed integer, empty float state, or black | Take the maximum, channel by channel for color. |
| Minimum | Greatest signed integer or empty float state | Take the minimum. |
| Any, all | False, true respectively | Disjoin or conjoin. An absent contribution leaves the seed or current state intact. |
| First, last | Absent | Retain the first or most recent present result. On a miss use the explicit default, or implicit black where permitted. |

For a float extremum the state is Empty or Seen(N). The first kept
term x gives Seen(x), even if x is missing. Subsequent kept terms apply
the strict extremum to the stored number and x. Finish(Empty) is missing
and Finish(Seen(x)) is x. A nonempty fold with a missing term stays missing.

The directed target rule encodes Empty by +∞ for minimum and −∞ for
maximum. Seen(x) uses the ordinary encoding of x. A skipped lane retains
its state. For finite x, the appropriate extremum of the seed and x is x.
For missing x the strict extremum propagates missing. These cases establish
the state invariant by induction. Apply Q on exit to erase untouched seeds.
The source interpreter uses the state directly.

A product sum or table acts componentwise. For product extrema, compute
the first component's extremum, then take the payload at the first kept
index equal to that extremum. If equality never succeeds, for example
with a missing key, each payload has its type default. A skipped term
never wins. A tied first hit therefore survives reassociation of storage
only if its original order is retained.

A port read without a subscript uses the current local coordinate.
An absolute out-of-bounds read returns black. For a neighborhood add
the offset to the local index. Skip omits an invalid contribution,
extend clamps to the ends, and mirror reflects with period 2(count − 1),
mapping a singleton to zero. A scan on a fixture starts with black and
applies `state = state * decay + contribution(sample)` in the chosen
direction. The observed result includes the current pixel. A strip
boundary never starts a new scan. Scans do not clamp or sanitize NaN.

Composition is a separate boundary. A single signal passes through.
A layer or a multi-input maximum starts black and uses the runtime's
channel maximum which ignores a missing source against a number.
An operator can observe negative or missing channels from another
operator. Route conversion is the later physical output boundary.

### Executable interpretation and target admission

Use `donder_compiler::elaborate::check_script(source)`, bind a declaration
with `bind(program_values)` including any analysis tracks, then call
`sample(&observation)`. Implement `ir::Observation` for the current context,
fixture-local signal samples and any automated integrals. Bind the current
parameter values. The result is the raw sample before layer composition.
`None` denotes unavailable observations or exceeding the interpreter's
iteration bound. A present color containing NaN is a different result.

For example, the following observation needs only the current time.
The result is a raw channel above full brightness.

```rust
use donder_compiler::elaborate::check_script;
use donder_language::ir::{Context, Observation};
use donder_language::{Color, Value};

struct Now(f32);
impl Observation for Now {
    fn context(&self, name: Context) -> Option<Value> {
        (name == Context::Time).then_some(Value::Float(self.0))
    }
}

fn example() -> Option<Color> {
    let source = "effect Light { sample { rgb(time, 0.0, 0.0) } }";
    let library = check_script(source).ok()?;
    let light = library.first()?.bind(vec![]).ok()?;
    light.sample(&Now(1.5))
}
```

The interpreter shares parsing, typing, elaboration, primitive math and
resource access. It interns identical syntax but bypasses canonicalization,
folding, factoring, e-graphs, placement, allocation and instruction dispatch.
It evaluates each requested scan prefix from its boundary and uses ordinary
shifted reads for neighborhoods. This can check compilation independently
of scheduling. A shared elaboration or primitive bug still requires an
independent example or mathematical argument.

### Open terms and show application

Let Γ list typed parameters (including analysis tracks) and ordered signal
ports. Δ describes observations such as local time, origin, duration and
the target's pixel coordinates. Checking a declaration gives
Γ,Δ ⊢ e : Color and hence ⊢ Function(Γ,e) : Γ → Signal. No target resource
limit is a premise of this judgment. A free variable denotes a formal
argument, never a default value. Local identifiers are scoped by the
definition and reduction binder. A port is a function of pixel address.

The compiler represents a show with the following terms. Positions in a pack follow the parameter order.

```text
a ::= Literal(v)
b ::= checked values, mappings, clock constants and logical live inputs
d ::= Domain(target?,pixelCount?,duration?)
f ::= Function(Γ,e) | Execute(Function(Γ,e),execution)
x ::= BoundArguments(d,b) | Arguments(d,a*) | Slots(d,blackResponse?,Literal(v)*)
s ::= Apply(f,x,s*) | Black | Layer(enabled,c*) | Mix(s*)
c ::= Clip(identity,s,start,length,voice,snapshot*)
P ::= Function(Γ,e) | s | Show(output,retained layers and events)
```

A literal has its checked formal type. A dynamic argument supplies an
initial value and leaves reads to playback. Driving a formal replaces its
observations with the source mapped into its declared range or option
order. Each formal has at most one driver. Both endpoints of a numeric
mapping must lie in its declared range, even for a reversed mapping.
Substitution preserves the upper bound on the number of loop iterations
proved in that range. A tighter bound for the actual arguments can
replace it. At local time t and origin o, a window uses (o+t−start)/length,
an own curve uses local progress, and a live input uses the current observation.
An integral is the difference of the source primitive at o+t and o,
including the mapped lower endpoint over t. A live integral uses its
start snapshot. Live marks are a collection observed at query time.
Durations and pixel counts may replace observations only when invariant
over the domain. A target denotes the ordered geometry retained for the
selected outputs. Resource leaves reference immutable payloads.

Apply checks the arity and types of both packs. Its meaning is simultaneous
capture-free substitution of the actual observations for the formals,
including addressed reads on the corresponding signal. A residual function
abstracts any chosen fixed subexpressions as new formals. Applying it to
their values must yield the original application. Only equivalent complete
applications may be united. Specializing an open definition in place would
also change its other calls.

Execute annotates a residual function with a legal realization. Slots
supplies its residual environment in formal order. A black response,
when present, certifies the uniform output for black signal inputs. It
occupies no formal parameter position. The target and signal arguments
survive partial application. The [closed application rule](cost_semantics.md#closed-applications)
specifies capture-free substitution, projection of dead arguments and
the boundary between semantic equality and search priority.

At show time T, a timed event contributes on [start,start+length) over
its target with o=start and t=T−o. A voice uses its trigger and captured
state instead. Preserve trigger and clip identities independently of code
sharing. Disabled layers are black. Enabled layers combine their active
contributions with the layer maximum. An empty port is black, a single
wire preserves its signal, and Mix takes componentwise maximum with a
black seed. Show observes its output and retains individually addressable
events, including dormant voices. Physical patching follows evaluation.

The VM admission judgment applies to a requested executable root. After
substitution and simplification, each reachable table must fit a strip
including any seed. The selected realization must fit scratch, nesting,
code and scan limits. Failure diagnoses that use. An independent generic
bytecode request must prove feasibility for its entire parameter domain.

### Mandatory realization

`donder_compiler::compile_baseline(&definition)` realizes that exact Core
without parameter specialization, optional algebraic simplification,
saturation, stencil recognition, spatial exclusion, inferred tables, loop
fusion or cost comparisons. Bind the resulting program to the values from
`definition.invoke(values, Box::default())?.params().values()`. This entry
point uses constant parameter bindings. Automation, clip composition and
live inputs are separate instance substitutions in the show compiler.
Both paths consume the same virtual instruction rules.

| Source family | Directed rule | Invariant |
| --- | --- | --- |
| Constant, parameter, context | Materialize once or alias the corresponding input | Preserve type and coordinate. A fixed integral is parameter times elapsed time. |
| Primitive of arity 1–4 | Select the typed pointwise instruction or projection | Broadcast scalar operands, preserve component order and missingness. |
| `len` and index on literal or selected field | Count or pick entries and distribute the observation through choices | Preserve the selected arm and clamp only against its length. |
| Table and prefix | Tabulate the body in logical order. Read with a clamped entry and a separate empty test | Entry j corresponds to source index lo+j. Prefix j is the sum before that index. |
| Select and switch | Partition the active lanes or select pointwise on total operands | Only the chosen payload reaches the result. |
| Ordered reduction | Initialize, bind the index, evaluate the filter, update only kept lanes and finish | After k steps the accumulator equals the fold over the first k terms. Last may traverse in reverse and stop at its first hit. |
| Signal and neighborhood | Read at the original address. For skipped edges conjoin validity with the in-domain test | Out-of-range omitted terms never reach the combine operation. |
| Directional scan | Evaluate a color body on the bound sample and apply the ordered recurrence | The state includes this pixel and resets at a fixture boundary only. |

A scan term is a sample, black, a term times a scalar, or a choice of
terms. Predicates and scalar factors observe only the sample and query
values. By structural induction a black input produces zero or missing
in each channel. That property justifies replacing a black port by one
recurrence step. Choosing black is observably distinct from multiplying
a missing channel by zero.

## 2. Eliminate a binder

Write Aᵢ(e) for a plan computing [i ∈ I]e. Correctness means at(Aᵢ(e),j) = e[i ← j] for every demanded j. The rules below are a structural recursion on e. An operation lifted pointwise reads each argument at j, including any scalar broadcasts.

| Premise | Derivation |
| --- | --- |
| i absent from the free variables of e | broadcast(e) |
| e is i | indices(I) |
| pure primitive f | lift(f, Aᵢ(a₁), …, Aᵢ(aₙ)) |
| product | product of the component plans, read at the same j |
| read of independent x at g(i) | gather(x, Aᵢ(g)) |
| choose(c,a,b) | partition demand by Aᵢ(c), then evaluate the corresponding arm at each j |
| fold over a common K | start with Aᵢ(z), lift each step pointwise over i in K order |
| dependent ranges K(i) | use independent counters or a covering range masked by membership in K(i) |

For a fold, after zero iterations each lane holds its seed. The next lifted step either leaves that lane alone or performs its next original step. Induction gives the result, including empty ranges and early termination per lane. A recurrence along i itself retains its scan order. Independent outer dimensions can still be lifted. A neighborhood read uses the original coordinate and edge function, even on a partial strip.

**Demand travels backward.** A primitive needs its operands where its result is needed. A read needs the image of those indices under its coordinate map. Combine consumers by union. A prefix needs all preceding terms through its greatest demanded index. A conservative superset is legal for total computations. Missing information means the full possible domain. A fold with at most one possible index s can replace the index by s inside the body, preserving the nonempty check, filter, seed and combine. The proof is the empty case and one application of step.

**Placement travels forward.** The free variables of a pointwise operation are the union of those of its arguments. A fold binds its own index and retains the dependencies of its bounds. Draw the earliest legal placement from those dependencies and the latest shared placement from demand. A query value used at many pixels can remain a scalar. An index-dependent producer shared by strips may be computed inline or stored. Choosing between these plans concerns cost. It cannot change the free variables.

## 3. Target algebra

A target value has a representation type, a width and a scalar or row address. A scalar denotes a broadcast when a lane is requested. A row represents a bounded interval of a field. Physical index zero represents the interval's start. Instructions must write only the demanded lanes of a partially live result. A row can be reused after its last use, subject to loop-carried lifetimes. The [bytecode definition](../crates/donder-language/src/vm/mod.rs) owns the concrete limits.

| Abstract operation | Portable VM realization |
| --- | --- |
| Free variable or literal | Const, Param, Context, pixel input, loop counter or captured slot |
| Pointwise application | banked arithmetic, conversion, comparison, packed colors and typed sampling instructions with scalar or row operands |
| Product and projection | component slots, packed RGB or a repeated scalar operand |
| Indexed observation | Index, Lookup, Read, Partition or resource query with the original addressing policy |
| Alternative | Select for eager operands, Branch or Switch with a sub-block for each arm otherwise |
| Ordered state transition | Reduce with bounds, loop body, optional filter, contribution block and accumulator |
| Materialized indexed producer | Tabulate in a dominating block and Lookup in its consumers |
| Neighborhood fold | Stencil with edge handling, weights and tap expression |
| Prefix or directional recurrence | prefix Tabulate or Scan with its traversal direction and initial state |
| Spatial exclusion | Extent and a uniform guard proved to imply an empty selection |

A directed target rewrite is an interpretation-preserving map from a
typed term to instructions. It need not be reversible or enter equality
saturation. The [pointwise rules](../crates/donder-compiler/src/backend/pointwise.rs)
take operand slots, an output slot and a way to name constants. For example,

```text
⟦componentᵢ(c)⟧             → alias(slot(c) + i)
⟦rgb(x₀, x₁, x₂)⟧         → Move(dst + i, slot(xᵢ)) for each i
⟦value_or(x,y) : Float⟧    → FloatBinary(ValueOr, scalar, dst, x, y)
⟦value_or(c,d) : Color⟧    → FloatBinary(ValueOr, both RGB, dst, c, d)
⟦guard(b, term)⟧ in fold   → restrict the active lanes to those satisfying b
```

A scalar operand of a color instruction is broadcast. The proof for
componentwise arithmetic and fallback follows immediately by projecting
each output slot. An alias must stay live for every use. A filter must
leave excluded lanes' accumulators unchanged. These last two obligations
belong to allocation and scheduling. The implementation uses Rust matches
for directed rewrites. The [execution facts](../crates/donder-compiler/src/backend/schedule.rs) identify
ordered, table, interval, search and stencil realizations. The
[structured rules](../crates/donder-compiler/src/backend/fold/structured.rs)
use the same [algebra](../crates/donder-compiler/src/work/algebra.rs) as the pointwise
rules. One interpretation computes work and storage from logical names.
The other emits instructions for the selected realization. The reference
and this document do not constitute a machine-checked proof of those passes.

Substitute fixed leaves, eliminate binders using these rules and choose
a realization of each remaining construct. Each directed lowering consumes
a constructor or descends into a proper subterm. Algebraic alternatives
have a separate finite search budget. Check resource limits on the inferred
extent and lengths before committing to a realization. Only emission assigns
physical addresses. Playback performs no search.

For work, memory, composition and extraction see the
[cost judgment](cost_semantics.md). Its context records which scheduled
bindings and frame caches are available at each demand.

### Machine semantics

The target language is [Instruction](../crates/donder-language/src/vm/mod.rs).
The [codec](../crates/donder-language/src/vm/word.rs) is its concrete grammar.
A program is (P,Q,T,B,o,R,layout) with parameter types, query, target and
strip blocks, output address, resources and layout. A block is a list of
instructions. Structured headers consume their nested blocks and case data.
Lengths count 8-byte words. An ordinary header occupies one word, Reduce
and Stencil two, Search three. All destinations must be writable and all
sources initialized on their active paths. The compiler supplies these
invariants for trusted programs.

For a strip of m ≤ 128 lanes let A ⊆ [0,m) be the active lanes. State σ
contains scratch, immutable inputs and bindings, and scan caches. Layout
gives scalar and row counts (s,r) for words and (b,f) for flags. An operand
byte denotes scalar k for k < 192, row k−192 for 192 ≤ k < 248, one of
seven external inputs for 248 ≤ k < 255, or absence for 255. Each instruction
determines its operands' types. For j ∈ A the address equations in bytes are

```text
addr(word,scalar k,j) = 4k
addr(word,row k,j)    = 4(s + 128k + j)
extent(a,n)          = a + (if n=0 and a>0 then 127 else 128n)
addr(flag,scalar k,j) = 4 extent(s,r) + k
addr(flag,row k,j)    = 4 extent(s,r) + b + 128k + j
size                  = 4 ceil((4 extent(s,r) + extent(b,f))/4)
```

A word stores the bits of an int, float or resource reference. Color uses
three consecutive word **indices**, including when each index denotes a
row. At each program point simultaneously live intervals have disjoint
physical extents except intentional aliases. A read of a scalar broadcasts.
A scalar destination requires one lane-independent value for its invocation.
Writes to rows preserve inactive lanes. The result remains live through its
consumer. The compiler also reserves selection state and signal caches.

Write run(C,A,σ) for block execution. Empty code returns σ. An empty
selection demands no result. For nonempty A, split off the first instruction
I including its children, then run the suffix on step(I,A,σ). Execute Q once
on the first nonempty query, T at each new target including the first, and B
on each strip. Q and T use one lane. Read o after each B.

For a pointwise instruction with function f, sources xₖ and destination d,
let R(σ,x,j) decode the specified type at addr(x,j) or read the corresponding
external input. A color expands into three such accesses. W is simultaneous
update on distinct destinations, coalescing identical scalar writes.
Let split(I,C) consume the nested lengths of I and return its children and
remaining suffix. The following equations make the order of observations
and writes explicit.

```text
run([], A, σ)                      = σ
run(C, ∅, σ)                       = σ
run(I·C, A, σ)                     = run(rest, A, step(I,children,A,σ))
                                      where (children,rest) = split(I,C)
step(f(d,x₁,…,xₖ), [], A, σ)       = W(σ, {d[j] ↦ f(R(σ,x₁,j),…,R(σ,xₖ,j)) | j ∈ A})
step(Branch(c), [T,E], A, σ)      = run(E, A ∖ H, run(T,H,σ))
                                      where H = {j ∈ A | R(σ,c,j)}
step(Switch(x), arms, A, σ)       = foldl((s,i) ↦ run(arms[i], Hᵢ, s), σ, distinct arms)
                                      where Hᵢ = {j ∈ A | case(R(σ,x,j)) names i}
```

A branch computes its partition from the entry state. The scalar scratch
of one arm may be reused in the next after its last use. A row result that
joins both arms retains the first arm's lanes. For a reduction, let Dⱼ be
the lane's ordered index sequence, with filter and guard observations
taken in the extended environment ρ[j,i]. Its required transition is

```text
aⱼ,₀     = seed
aⱼ,k+1   = if keep(ρ[j,Dⱼ[k]]) then combine(aⱼ,k, body(ρ[j,Dⱼ[k]])) else aⱼ,k
resultⱼ  = finish(aⱼ,|Dⱼ|)
```

A shared counter may interleave these sequences if each lane's projection
preserves its order. A lane may retire at k when every admissible remaining
suffix has the same finished result. A reverse search for last is justified
by the greatest kept index, with the default used when there is none.

| Instruction family | State transition |
| --- | --- |
| Const, Param, Context, Move, Read | Write the literal, binding, observation, source or addressed input. External coordinates are read-only. |
| FloatUnary, FloatBinary, IntUnary, IntBinary, IntToFloat, FloatToInt, Compare, Clamp, Mix, ColorComponent, Hsv, Recolor | Read the arguments at j, apply the resolved primitive above and write the result at j. Fract denotes x − floor(x). Packed operations expand per component where specified. |
| Curve, Gradient, Mark, Track, MarkText, Partition, Glyph, Image, Length, Index | Apply the resource interpretation at the selected arguments. An optional gradient scale applies the specified clamp and scale. Index uses the resource's boundary rule. |
| Select, Extent | Select reads the chosen value per lane. Extent obtains the named bound of the strip. |
| Lookup, FloatTable | Read row element index − origin. FloatTable uses this scalar as the right operand of the named float operation. |
| Branch, Switch, Case | Partition A by condition or tag. Execute each distinct selected arm on its subset in code order. Case describes an arm interval relative to the arms block. Continue with A. |
| Reduce, Guard | For each live index run the loop part. A guard executes its prefix and keeps the iteration iff the condition equals its polarity. Intersect with in-range and filter masks, run the contribution part, combine into the accumulator and retire decided lanes. Shared indices traverse the union of ranges. Empty float extrema use a private sentinel projected to missing on exit. |
| Tabulate | Bind each index to fill its ordered row. A batched fill evaluates independent entries together. A prefix stores the seed and each successive state. |
| Search | Evaluate the point producer and select the first qualifying index in iteration order for each lane using both closed tests. Execute payload on hits and keep the initialized default on misses. |
| Stencil | Evaluate sample weights on the neighborhood and offset terms per tap. Combine valid weighted samples in offset order with the declared edge policy. |
| Scan | On first demand fill the cache over each fixture in traversal order using the recurrence above. Subsequent uses read the corresponding cached entries. |

The [interpreter](../crates/donder-runtime/src/dsl/vm/strip.rs) fixes exact
evaluation order and the implementation of these transitions. The simulation
obligation for a rule with premises H is that for each valid σ satisfying H,
its emitted block preserves the live environment and writes the denotation
of the selected IR on A. These obligations remain to be proved mechanically.

### Coverage and extension

The checks are complementary. A new syntax variant must be handled by
elaboration. A builtin signature has a required lowering field. A new IR
constructor needs operand traversal, typing, evaluation, rebuilding and
selection rules. A constructor outside Core needs an explicit phase
classification. An optimization must leave the baseline available.

* The [signature test](../crates/donder-compiler/src/tests.rs)
  synthesizes a call for every signature, observes its elaboration and
  requires both generic VM admission and baseline translation.
* The [library test](../crates/donder-compiler/src/tests.rs) checks the
  Core boundary and baseline lowering for each example library. A separate
  oversized table witnesses source acceptance with target rejection.
* The [operator tests](../crates/donder-runtime/src/tests/standard_operators.rs)
  compare an independent expected color with Core and both target paths,
  including empty and selected fields, skipped contributions and
  present colors with missing channels.

These checks cover constructors and examples. They do not quantify over
all input values, automation curves or choices of physical storage.

## 4. Worked derivations

Consider [Starter Pulse](../examples/starter/effects/standard.donder).
Write G for its gradient and C for its curve. Let the duration be eight
seconds, `bands = 1`, and C interpolate linearly from one to zero with
held endpoints. The sample guard calls `in_band`, whose first disjunct is
`bands == 1`. Suppress the unused alternative by the choice rule.

```text
p = time / 8
choose(true, G[p] × clamp(C[p]), black)
    → G[p] × clamp(C[p])
    → G[p] × (1 − clamp(p,0,1))
    → Gradient(G, position=p, scale=1 − clamp(p,0,1))
```

The second step uses the curve's endpoints and linear interpolation on
[0,1]. In this environment p is finite, 1/8 is exact, and the curve
already returns a value in [0,1]. The last step uses a componentwise
multiply, preserving missing channels. The remaining free observations
are query values, so abstraction over pixels gives a broadcast. The VM
loads zero, one, G, time and the reciprocal duration, then multiplies,
clamps, subtracts and samples the scaled gradient. No target or pixel
instruction is needed. The empty pixel body is optimal for instruction
count in that block. This says nothing about minimal query cost. For
more than one band the guard can still depend on the pixel.

Other examples follow from the same rules.

* **Dim and Max.** Aₚ(input(p) × amount) lifts a signal read and a broadcast scalar to a packed multiply. Pointwise max of two inputs lifts two reads to one packed max. Neither requires three copies of the amount.
* **MarkWipe.** With overlap disabled, K = [0,min(live,1)). An empty range returns black. Otherwise back = 0 under the guard. Substitution exposes the mark, angle and target projection bounds as independent of p.
* **Ball.** A field defined over [0,100) and read only at i in [0,10) needs ten entries. Changing the logical length would invalidate other observations such as len. Keep the logical length and restrict production.
* **ShaderRoots.** A minimum followed by first equality with the same scores can carry (best, first index) through the fold. Prove identical query, bounds, scores and filters. Preserve a first tie, a missing minimum and the default for no hit.
* **Spirograph.** For trajectory X(k), the result is the first k with hit(p,X(k)). Aₚ broadcasts each X(k) to the strip. Aₖ can instead produce consecutive batches of X and consume them in k order. Both expose the same earliest hit. An indexed search additionally has to prove it omits no earlier match.
* **Blur and Bloom.** A coordinate map depending on a neighbor offset gives a stencil. A dependency on the previous accumulated value gives a scan. Vectorizing the latter as independent taps would break the induction.

For the extremum example, after k positive steps the score is the extremum
of the prefix. When the score is present the winner is its least attaining
index. This holds for one element by initialization. The next step either
improves strictly and replaces both, ties or loses and keeps the index, or
makes the score missing. Missing is absorbing and cannot match by equality.
The projection therefore uses the original default in this last case.
This proof requires the same evaluated score function in both traversals.

The table rule follows from restricting a function to a superset of its
demanded coordinates. The producer writes slot j from the term at lo + j.
For a batched producer, lane j carries that same index. Induction on the
pointwise term gives the same row. For an ordered prefix the corresponding
proof needs the previous state, so the compiler retains scalar traversal.

For two independent sums over one domain, induction on the common
prefix gives the pair of original partial sums. Each projection takes the
same next term and the same addition in the same order. This permits sharing
an expression only after proving it identical under index renaming.

For a first match, the invariant before point k is that the active pixels
are exactly those without a hit before k. A batch changes when the points
are evaluated. It preserves their visitation order. For fixed finite X(k),
the rounded difference X(k) minus pixel X is monotone in sorted pixel X.
Skip a prefix with difference greater than the radius and stop below its
negative. Retest both inclusive inequalities on every candidate. A NaN
cannot pass either comparison. Pixels omitted by the Y extent cannot pass
the Y test. Thus each step retires exactly the new hits, proving the invariant.

For adjacent pointwise operations on the same selected lanes, a temporary
with one use can be replaced by its defining expression. For example,
substitute floor(x) for y in x − y. The same two rounded operations run
in the same order for each lane. For a read from a completed table, the
same substitution lets an invariant index select one entry for the whole
dispatch. The table and its index must remain live until the consumer.

These derivations specify legal alternatives. The [compiler reference](effect_compiler.md) describes which ones are selected by the implementation.
