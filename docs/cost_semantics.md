# Cost semantics of Donder's strip target

This is the resource interpretation of [the effect calculus](effect_calculus.md).
The input is a closed IR expression with ordered operands and an observation
domain. The [VM scheduler](../crates/donder-compiler/src/backend/schedule.rs)
derives one schedule for it. A bare equality class has
no unique cost. Its inhabitants can even require different amounts of memory.
Time in seconds, cache misses and compiler effort are outside this judgment.

[Launchbury's natural semantics](https://launchbury.blog/wp-content/uploads/2019/01/semantics-of-lazy-evaluation.pdf)
makes sharing visible by threading bindings through evaluation.
[Sansom and Peyton Jones](https://www.microsoft.com/en-us/research/publication/time-space-profiling-non-strict-functional-languages/)
give a formal account of attributing costs to executions. Here the shared
bindings are scheduled producers, signal identities and scan caches.
Evaluation within a block is strict. No heap of lazy closures is needed.

## Judgment

Write `D,H |- e => H', W`. D contains bindings, the ordered strips
(first pixel if consecutive, pixel count, active width, target boundary,
geometry and composition counts), active selection M, index bindings and
current region. H maps available bindings to abstract values, and holds the
set of demanded frame caches. W is a vector of nonnegative counts, in the
units below. The components saturate independently at 64 bits within a
query and at 128 bits after integration over a show. A bound is an inclusive pair of vectors with componentwise order.
Each implementation rule has two interpretations. Its operands are
typed logical names in the selected IR. The cost interpretation returns
a work function W over the observation domain, size in words, a map U
of first and last uses, repeated regions R and constant resource demands.
It never constructs VM instructions. For sequential composition, shift
the right operand's positions by the left size, union the use maps by
interval hull, concatenate repeated regions and compose the work functions.
Lengths measure the target representation even when no code is built.

```text
    P is a finite scoped DAG        e = schedule(P)
    P,e ⇓ (W, words, U, R, resources, depth, scans)
    extent(U,R) = S                 admissible(S, words, depth, scans)
    ----------------------------------------------------------------
      D ⊢ P,e ⇓ (W(D), S, image(words, resources), depth, scans)
```

A failing premise makes the choice infeasible. The [IR fold](../crates/donder-compiler/src/backend/fold.rs)
interprets the execution annotations on the typed graph. The [instruction declaration](../crates/donder-language/src/vm/mod.rs)
generates the primitive interface. The [algebra](../crates/donder-compiler/src/work/algebra.rs)
implements its resource action in ordinary Rust for each primitive. The cost interpretation
has no opcode stream or assigned addresses. Immutable arguments can supply facts.
The fold uses `Slot` as a typed logical name with a scalar, row or input
shape. Its ordinal identifies a definition for use and liveness. Only
the writer assigns a physical offset. The cost algebra supplies a range
proof at a loop binding. The writer's corresponding attribute is `()`.
Work in one straight
region is affine in active lanes and contiguous runs. Sum its constant,
per-lane and per-run coefficients once. Keep the abstract facts needed
for control and data-dependent work. Seed demand with branch, switch, guard
and filter predicates, loop bounds, gradient position and scale, projected keys, offset fields and disk inputs. In reverse
binding order retain a transfer if it writes a demanded name, then demand
its inputs. Treat aliases of any demanded channel as uses of the color.
All straight operations still contribute to the counts and lifetimes.
A control rule composes the nested
work functions under the selections and repetition bounds below.
Repricing a shared body on different geometry applies the same summary.

Only a selected root uses the emission interpretation. The same rule
applications now construct instructions and assign addresses to names.
The emitted word counts and storage must equal the resource judgment.
Standalone baseline emission has a single predetermined implementation.
The decoded schedule judgment is also available for independent queries
about already compiled code.

```text
    x in H                              D,H |- a => H1,U    D,H1 |- b => H2,V
    ------------------  Use             ------------------------------------- Seq
    D,H |- x => H,0                     D,H |- a b => H2,U+V

    D,H |- args => H1,U    primitive(k,args,M) = (v,V)
    ------------------------------------------------- Bind
    D,H |- x := k(args) => H1[x := v], U+V

    M = empty                           D,H |- b => H1,U
    ------------------- Empty           ----------------------------------- Scope
    D,H |- block => H,0                 D,H |- local b => restrict(H1),U
```

Use is free for the producer. Its consumer still pays for each operand.
A local block retains only externally defined values, its explicit results
and demanded caches. The abstract interpreter forgets facts for slots
written in a conditional or repeated block at exit. A known scalar branch retains the facts of the selected arm. A new iteration binds
a fresh index and fresh locals. A value at an ancestor region remains
available. Repeat a derivation by threading its resulting context. If the
local part resets and the visible inputs and selection have the same
abstract effect for k steps, replace those steps by kW. If the first step
fills a cache and the others hit, the sum is Wmiss + (k−1)Whit.

### Domain and realization

Use the reachable ordered DAG. Merge demands for one binding at their
nearest common ancestor, move out of intervening loops up to the innermost
free index, and evaluate producers before consumers in graph order.
Constants and resource parameters are interned on demand in Q. Other
leaves and nonvarying operations inherit the latest stage of their inputs,
at least T when target-dependent. Pixel, strip, loop-dependent terms and
ordinary reductions belong in B. Tables are ordered by their bounds. Table
producers use their index axis, neighbor producers use their bound sample.
A row varies on the current axis. All other values broadcast.

These are the signatures of the scheduled IR. A choice of kernel, region,
table, alias or fusion belongs to the implementation being priced. Candidate
generation may change it. No price depends on why it was chosen.

| Binding | Actions in definition order |
| --- | --- |
| Calls, fixed expressions, array syntax, parameter integrals | Substitute and fold before execution. No residual action for syntax. |
| Literal, parameter, uniform context | One load per materialized slot group. RGB literals load three float constants. Pixel input, bound index, neighbor and component projection alias their source. |
| Unary through quaternary, signal read | One typed primitive with its declared operands. RGB construction copies each component. Resource defaults and implicit constants are operands. |
| Covered or fused operand | Remove the absorbed producer. Gradient with scale, recolor, mix and table arithmetic each use one kernel, including their extra operands. A materialized table use costs Lookup. |
| Eager choice | Evaluate operands and Select. Constant arrays use Index with array and default. A dynamic array of k items selects backwards from the last with k−1 threshold comparisons and selects. An eager enum uses the most frequent arm as default, equality for each other option, boolean selects to union repeated options, and one select per other distinct arm. |
| Lazy choice | Branch or Switch with nested regions. Write directly to the join when possible, otherwise copy the chosen value. Duplicate switch destinations share one arm. |
| Fold | Copy seed or default and use Reduce. A product shares the index and common bindings, adds a second initialization and an explicit second update. A tracked extremum initializes its index, compares and selects on each iteration, then tests validity and selects the projected result. |
| Table or prefix | Tabulate with its index block and outputs. A batched field group shares one block. An interval sum uses five integer endpoint operations, two prefix lookups and a subtraction. |
| Key projection | One Distinct per strip selection. For each iteration run Batch over the key image and gather each escaping result at its use. |
| Tiled projection | Fuse a translated key domain across consecutive offsets, tabulate the producer on the union and gather for the original consumer in each iteration. |
| Indexed disk | One TileBounds per strip selection. Each surviving iteration runs the scalar inputs of Disk and restricts the contribution to matching lanes. |
| Spatial first, neighborhood and scan | Initialized Search with point and payload blocks, Stencil with sample and tap blocks, or Scan with a frame source. |

The default primitive reads its declared argument slots and writes one
result slot group. Invert is 1 minus the input. Logical negation compares
to false. Entry adds a zero start, and array indexing adds the element
type's default. These constants follow the same interning rule. Live
reads its word operand. A fractional-part cover uses one unary action.
A fused field read uses the other operand, table, index and start. The
position and scale of a scaled gradient belong to that single action.
Each enum or resource parameter uses one Q load. A neighborhood initializes
the accumulator by copying black and interns 1 for implicit weights.
The ordinary reduction seed is copied even when the extent is empty.

A lazy arm may request the join destination when its root has one use,
belongs to that arm, is a non-leaf with the join's shape, and is neither
a reduction, a loop index, a context read nor an RGB component projection.
Copy if the resulting address still differs. Open one selection for each
nested row branch, row switch and row reduction. A switch stores one
descriptor for every index between its least and greatest option inclusive,
including holes. Distinct arms are laid out in order of their first case.
Switch case counts, vector or scalar table body word lengths and scan
indices fit in eight bits. Other nested lengths fit in sixteen bits.

For a strip stream run Q at its first element, T at the first element and
every later target boundary, then B on each nonempty strip in order.
Q and T have one lane. Add the supplied geometry and composed counts and
one output per strip lane. The empty stream derives zero. Reuse a body
summary on consecutive equal widths within a target when the pixel origin
is equal or unused. Reusing the summary still adds its work.

### Deriving clip observations

Take retained pixels in order. Each has fixture, cell, logical index,
scope count and spatial and structural information. Shape is count,
extended with bitwise bounds on three coordinates and the member, strand
and strand-length counts if the implementation uses spatial coordinates,
target bounds or these counts. Start T when this shape changes. Split
groups at shape changes only for target-dependent results.

* A uniform result dispatches on the first pixel and composes every
  retained pixel. No pixels means no dispatch.
* Partition into maximal runs of one fixture and count with consecutive
  cells and indices. Let p be pixel count, r run count and m the largest
  scope count. Use a cache when spatial information is unused and p > m.
  Otherwise use dense traversal when 20r < 16p and (r = 1 or 64r ≤ p).
* Dense traversal chunks each run into groups of up to 128, respecting
  required splits. If X alone or Y alone is the only pixel projection,
  repeatedly halve an even group while that coordinate has bitwise
  identical halves. Geometry and composition still count the original
  width. Only the reduced width enters B.
* Otherwise gather misses in chunks of 128, then split as required.
  Cache by logical index with scope count as the tag. Publish all misses
  in order only after a full chunk. Hits add compositions without lanes
  or geometry. Each miss contributes one of each. Set the origin when
  the lane indices are consecutive, otherwise leave it unknown.

## Primitive event vector

Write n = popcount(M), r = popcount(M & ~(M << 1)). Each dispatched
primitive or control header adds one dispatch. Case entries, guard
descriptors and embedded neighborhood source reads are metadata.
Unmentioned coordinates are zero.

* For a primitive, visit every present operand occurrence, including the
  destination. A scalar read or write adds its bank width, a row read or
  write adds n times that width, and a pixel input adds n input reads.
  Color width is three. Other banks have width one. Scalar Lookup reads
  one table entry, and a FloatTable reads one table scalar plus its
  ordinary operands. Count logical slot accesses, independent of CPU
  caching. Structured headers charge their control events below and no
  primitive slot traffic.
* A row destination or Extent adds n·c lane ops and r·c runs. Otherwise
  add c scalar ops. c is the channel count for FloatBinary and Mix,
  three for color Move, Lookup and Select, one otherwise. Set m to n
  for a row operation and one for a scalar operation.
* Sin, cos, tan, log, exp, sqrt, power and atan2 add m·c transcendentals.
  Read adds m signal reads. Gradient, image, curve, track, glyph, length,
  mark, mark text and array index add m resource queries. Gradient adds
  one sample per actual lookup. An absent scale, positive or missing scale
  or missing position forces a lookup. A known present position and
  nonpositive scale skip it. All remaining sample counts lie in [0,m].

[Primitive counters](../crates/donder-compiler/src/work/primitives.rs) refine these totals
with arithmetic, comparison, conversion, math function and random counts.
A squared distance, for example, includes three additions or subtractions
and two multiplications. These counters overlap. Selecting a weight for
both lane operations and division charges a base price plus a division
premium. Slot traffic counts elements, including each color channel.
The counters characterize the current interpreter, independently of the
CPU instruction sequence that implements a primitive.

## Control and uncertainty

Use the value laws of the effect calculus. For static evaluation use
unknown, a known 32-bit word, a lane mask or an integer series
`(base + step*i) rem modulus` with optional modulus and final float
conversion. Propagate constants, known scalar parameters, pixel count,
consecutive pixel indices, moves, integer word arithmetic, series with
constant right add/subtract/multiply/remainder (also commuted add and
multiply before a modulus), conversions, scalar float unary/binary,
comparisons and known selects including boolean masks. Widen other results
to unknown. Clear written facts before summarizing repeated bodies.
Forget all local writes at a structured join. For an unknown subset use
zero lower work and at most n lanes and min(n,64) runs. Sum intervals
endpointwise, join alternatives by componentwise min and max, and scale
nonnegative intervals by their respective trip endpoints.

* **Branch and switch.** A scalar selects one block, joining possible
  blocks when unknown. A varying condition filters n lanes per distinct
  nonempty arm (both tests for a binary branch). Evaluate each block
  under its intersection with the matching lanes. Unknown predicates
  permit any subset. An empty block has zero body cost.
* **Reduce.** Each lane has [s,e) with length max(0,e−s) in wrapping
  signed arithmetic. Use relative offsets for lane indices and the
  original coordinates for a scalar index with varying bounds. Partition
  at sorted unique endpoints. Count iterations across the entire extent,
  skipping body work in gaps. A known nonempty early fold (first, last,
  any, all) can take one through the whole extent. Unknown bounds admit
  zero through the proven extent below. If nested reductions would subdivide
  several segments, merge them with unknown membership.
* Visit guard prefixes in order for each attempted iteration. After a
  uniform condition succeeds, the suffix can reuse that fact. Elide
  repeated tests of that exact binding with the same required outcome. A known
  rejection stops there, an unknown one makes the suffix optional. A
  varying accumulator with nonuniform bounds or first/last tests n
  lanes per surviving iteration. Restrict the body to participating
  lanes, also allowing earlier first/last hits to drop out. Evaluate
  the contribution only on accepted lanes. An explicit varying filter
  costs one test per active lane unless the fold combines a masked
  value directly (ordinary row fold, empty contribution block). First
  and last on rows filter the accepting set again. Other folds add one
  combine per participating accepted lane, or one for a scalar update,
  except scalar early folds. Multiply each segment by its length.
* **Distinct and Batch.** For n selected lanes, Distinct charges one
  dispatch, two row reads, three row writes and one lane operation per
  lane, the selected runs and one scalar count write. This counts the
  logical row interface. The inverse map spans n, the key rows have
  at most n entries. Batch charges a dispatch and evaluates its body
  on a dense selection of distinct keys. With known coordinate pairs,
  count occupied buckets, probes and key comparisons in insertion order
  using the VM bucket function. Equal keys require two equal bit patterns.
  There are n hash operations. Probe counts lie between n and n(n+1)/2.
  Without coordinates, ranking uses floor(sqrt(n)) distinct keys, one
  probe per key insertion and n minus cardinality comparisons. The nested
  work lies between zero and the full n-lane work. Each expansion is an
  ordinary Lookup. Compaction uses a fixed 256-byte temporary stack table.
* **Translated keys.** For k distinct base pairs, each tile consumes
  min(floor(128/k), remaining) consecutive offsets. Apply the same
  cardinality judgment to the translated pairs. Charge four logical row
  reads, two additions and an inverse write per pair, two coordinate writes
  per distinct row and the producer on those rows. Charge a dispatch,
  four scalar reads, two row reads and one write per participating lane
  for remapping on each original iteration. Values escaping the producer
  and the inverse survive through the last consumer of the loop. Without
  offset facts, ranking assumes all pairs survive. An upper bound permits
  a full tile per iteration. No persistent table spans strips.
* **Indexed disk.** TileBounds charges a pointwise operation over both
  position inputs with one row result. After any guards, charge the
  scalar input region and one Disk dispatch with four scalar reads,
  three logical lane reads (bounds and two coordinates), one distance
  row write and one lane operation per participating lane, plus runs.
  The filter counts the full logical selection. As with an unknown
  predicate, only accepted lanes incur contribution work. Charge
  rectangle tests, individual distances, accepted lanes and output runs
  separately. With known center, cutoff, enabled flag and positions,
  intersect the selection with the same eight-lane rectangles and
  strict or inclusive disk predicate. Otherwise rank using half of the
  lanes for distance work and hits. Bound both between zero and n.
  The disk prefix has two words and reads its operands after the scalar
  region. These are logical events. CPU cache behavior remains external.
* **Tabulate.** Clamp the extent to [0,128−prefix], with prefix 0 or 1.
  A scalar index repeats the body that many times. A row index executes
  it over the dense extent with the corresponding index series.
* **Search.** For k ordered points the upper counts are ceil(k/128)
  full producer strips, k·n probes and min(k,n) singleton payloads.
  Lower counts are zero. Unknown k uses the proven extent.
* **Stencil.** Let k be the offset count clipped to [0,128]. For k>0
  take the span of M plus k−1 for skipped edges or twice the largest
  absolute endpoint offset capped at 64 for other edges. Unknown
  offsets use 128 for k and up to 128 extra lanes. Charge this many
  neighborhood reads (optional for unknown range), optional weight
  blocks on successive dense chunks of at most 128, and up to k tap
  blocks on M. The embedded read is replaced by the neighborhood event.
* **Scan.** Demand the cache by identity. Its fill adds N signal reads
  and the source block after its embedded read on consecutive dense
  chunks of the N output pixels. Clear sample facts on entry. A cache
  demanded only below control may contribute zero. Every scan use
  still dispatches, including on a hit.

### Evidence about extents

For a declared reduction over [a,b), let U = max(0, sup(b) − inf(a)).
The surface judgment requires U ≤ 10,000 or defers the proof until binding
the lengths of resources. This bounds even the union of different lanes'
ranges. For tables intersect the proof with the row capacity. During
extraction keep each proof in preorder at its own binder, using the
substituted end for a shortened table. Each range-preserving substitution carries forward the minimum of the
original extent and its new bound. This retains a parameter range proof
when driver arithmetic obscures the original interval. Intersect that
proof with the admission limit. It refines unknown upper counts. A concrete
range takes precedence. A decoded admitted program has only the admission
limit and table capacity available. This contract assumes legal bindings.
The runtime image carries no compiler range annotations.

## Space

Positions are word offsets. Search occupies three 8-byte words, Reduce
and Stencil two each, all other actions and descriptors one each. Total
words fit u16. The program image is 52 + 8·words + 4·resource references
bytes, excluding shared payloads and bindings.

Assign each definition a fresh virtual location except aliases and directly
written join targets. Within each of scalar words, scalar flags, row words
and row flags, group all three components of a color. A live interval
starts at the first touch and ends at the last, inclusive. Touch ordinary
operands at their instruction, result at program end, switch index at entry
and end, guard condition after its prefix. For repeated blocks touch the
following positions (end denotes the last nested word, or the header end
if empty).

| Block | Entry | Internal boundary | End |
| --- | --- | --- | --- |
| Reduce | index | filter after test, or disk inputs and distance after the input block | bounds, value, accumulator |
| Tabulate | index | | bounds, value, destination |
| Search | indices | index after producer | bounds, coordinates, radii, point rows, value, accumulator |
| Stencil | index | weight after source | bounds, scale, pixel, accumulator |
| Scan | | | decay, contribution, destination |

Extend intervals spanning a loop entry through its end, and Q or T
definitions used across their block boundary to program end. In order of
(start,end,virtual index), free intervals ending strictly before this start
and take the lowest free contiguous run. The maximum extent is the size
of that file. With unit widths this equals peak overlap. With mixed widths
it can be larger. Three live words at offsets 0, 1 and 2, followed by the
death of word 1 and a new RGB triple, require six words despite a peak of
five live words. For mixed widths keep the expiry at each position during
the sweep to account for holes. Only emission records the name-to-address
map or rewrites operands. For s scalar slots and t rows put
`E(s,t) = s + (128t if t>0 else 127 if s>0 else 0)`.
The last scalar has a full broadcast window. Arena words equal
`ceil((4 E(word files) + E(flag files))/4)`. Each scalar file fits 192,
each row file 56, and 4·row words + row flags ≤ 192. Record the maximum
simultaneously open selections (limit 16) and the number of distinct scan
caches. Sequential applications share the largest **total** arena. Taking
the maximum of each bank separately could charge a combination that no
single program needs.

## Extraction and loss

A reference query is four dense 128-lane strips of one target with
unspecified origin, count and parameters. For clip comparisons substitute
the retained strips, including their geometry. For ranking, use the upper
event vector with the following explicit assumptions. Use the proven
extent for an unknown reduction, table or search range, with one refinement.
When the upper endpoint is an integer read from a running sum of zero or
one indicators, estimate half the extent, rounded up. This applies to
both the table of accepted indices and the folds over that table. Charge
the prefix over the original extent. For example, a 60-element prefix
has 60 tests and an estimated 30 accepted elements. The upper bound
remains 60 for each consumer.

Halve the remaining repetition count, rounding up, after each unknown
uniform guard. A leading strip bound is an exception. It can reject a
whole strip only if the row predicate has no hits. Charge its test but
leave the repetition count unchanged for the following row predicate.
For an unknown explicit filter, follow its acceptance path. At a select with one
false arm count one test and continue in the other arm. Count one for a
remaining nonconstant predicate. Halve the contribution count for each
such test. Stop after 32 tests, when even the largest trip count has
rounded up to one. The number of tests is a property of the scheduled IR,
preserved alongside the extent before the filter becomes one boolean
slot.
Estimate search probes by k·ceil(n/128). Keep full bounds for diagnostics.
A point estimate never authorizes an equality, memory placement or loop
bound. These assumptions describe a workload and can be wrong.

For example, in 16 iterations let a uniform guard g precede the row
predicate `if p then q else false`. With unknown g, p and q, the test
block runs an estimated 8 times and the contribution is charged for
ceil(8/4) = 2 repetitions. A second guard requiring g again adds no
information. Losing the shape of the predicate at the boolean join
would charge 4 repetitions. A particular invocation can still take all
16 contributions or none.

For projected keys and disks, carry the retained x/y/z columns, target
extents and fixed numeric arguments through the control slice. In ranking
only, use zero phase when the magnitude of a uniform additive translation
is unknown. This preserves relative positions before quantization and
can miss crossings at cell boundaries. The bounded straight-line offset
field is inferred at each known index. Adjacent translated groups of equal
cardinality can reuse a producer cost. Unknown nonlinear inputs can still
prevent recovery of a joint distribution. The independent decoded-code
bounds judgment never substitutes this phase or an estimated cardinality.

[Target](../crates/donder-compiler/src/work/target.rs) supplies a per-counter weight
vector or a replacement function from the complete estimate to an unsigned
score. Each memory policy first rejects bytes above a specified capacity L.
If configured, it then adds floor(pressure * bytes / (L - bytes + 1)).
The endpoint is feasible. With no limit the charge is zero. All scores
saturate at 128 bits. The default analytical weights are unit counts for
the basic events, random operations, probes, key tests, rectangle tests,
distances and playback actions, plus 16 per transcendental. The Rust
initializer is the full inventory. No weight denotes elapsed time.
A standalone function uses program bytes and arena bytes. Break ties by
logical traffic, then footprint. Whole shows use the entire layout below.

An open definition requires only source checking. Storage bounds, table
extents and execution depth determine feasibility of a closed function.
When a schedule fails admission the extractor can still choose another
generated expression, such as the original signal before operator fusion.
It never retries the same expression with another storage policy.

Resolve an e-class at first demand within a lexical binder. Later uses of
the same class keep that representative. Reject cyclic implementations.
The function rule generates acyclic bodies, including masked and compacted
variants. The backend schedules each body once before pricing. The scalar
rewrite budget limits how many equalities are introduced. No comparison
with the incumbent changes the generated set.

For clarity, write A(v,H) for the acyclic completions under partial
assignment H. When the next demanded class is x, the search equation is

```text
A(v,H) = ∅                                    if a resolved path cycles
       = {resolve(v,H)}                        if every demand is bound
       = union { A(v,H[x:=w]) | w in x }       otherwise

standalone(v) = arg min (loss(W(p)), footprint(p))
                  p in feasible realizations of A(v,{}) and the source
```

For exhaustive search the union is complete by induction on remaining
unbound classes. A legal completion must bind x to one of those members.
The cycle test rejects only a path whose edges are already fixed.
A flat per-node minimum has no such guarantee. Suppose a shared producer
costs 6, each of two outputs costs 1 when using it, and each output has
a private alternative costing 5. Both local comparisons prefer 5 to 7.
At the root, two uses share the producer, so 6+1+1 beats 5+5.

## Closed applications

The show rule begins with a generic realization of each call. It then
introduces equivalent bodies and substitutions within the generation budget.
Only an equality connecting a closed application to a demanded class
makes that alternative a possible implementation of the show. A
function in a template cache alone cannot be selected. No standalone
minimum filters these choices.

Write A(f,d,x,b,z) for an application of f with target d, ordered residual
values x, optional response b to black inputs, and signal arguments z.
A fixed assignment S contains only immutable finite float or integer
operands equal to the corresponding x entries. Compare floats by bits
after type conversion. For each scheduled S apply the following rule.

~~~text
g = fold(f[S])    K = ordered formals still read by g
h = compact(g,K)  e in feasible realizations(h)
------------------------------------------------------------
A(f,d,x,b,z)  =  A(execute(h,e),d,project(x,K),b,z)
~~~

Folding may eliminate a parameter absent from S. Count integral reads
when determining K. Renumber the remaining formals and their uses in
declaration order. A live or automated source cannot justify a fixed
assignment. Substitution, folding and projection preserve evaluation in
the original environment. Only the two closed applications are equal.
Unifying the open definitions would let one caller change another.

The egg applier matches the show binder once. For calls to the same
template form a product `Calls`. An event refers to one component by
`CallAt`. Match a common set of formal indices across the product.
The substitution Si can have different values for every component,
and is empty for an unmatched call. Ki is the surviving argument list
for row i. The componentwise rule is

~~~text
    for each i, Si is a subset of fixed(Ai)
    for each i, Apply(F,Ai) = Apply(F[Si],project(Ki,Ai))
    -------------------------------------------------------------
    Calls(Apply(F,Ai) for i) = Calls(Apply(F[Si],project(Ki,Ai)) for i)
~~~

This introduces one choice for the product. It does not introduce
independent choices for all subsets of its positions. An operator
remains a single call with its own signal edges. Each side can use
different execution annotations. A joint subset covers any permutation
of the corresponding single substitutions.

For each template, group argument tuples by the entire nonempty set of
zero and one assignments. Separately, index each (formal,value) by its
support of tuples. Combine assignments with identical support covering
at least two events. Remove duplicates of the first group. Use spare
capacity in the second group for full fixed tuples, including singletons.
Retain up to eight from each group. Prioritize summed pixel-ticks, then
number of fixed operands, then ascending assignment key. For shared
assignments, keep different values for a given set of formals adjacent,
ordering sets by their highest-ranked member before truncation. Each
clip contributes its duration times the target pixel count. Use one tick
for an operator and one pixel for an unknown or empty domain. Order whole
families by this demand times one plus the sum of statically known trip
counts of pixel reductions. This limits exploration before substitution.

Group the retained patterns by formal indices in descending order of
demand covered. Visit candidate bodies round robin, including the generic
template. When an alternative generic body reduces the number of
expensive loop primitives evaluated per pixel, give the first turn to
one with the fewest such primitives. The predicate is shared with
[mask formation](../crates/donder-compiler/src/backend/premises.rs). Otherwise visit
the generic template last. These priorities govern what egg explores.
Only the judgment below ranks the generated shows.

## Whole-show judgment

Let D include retained fixtures, selected outputs, routing and live
sources. Let H choose one realization per demanded application class.
Only the output closure and independently retained clip sites are roots.
Write P for the resulting closed show. The judgment is

~~~text
D,H |- P => (W, I, A)
W = playback events + sum over calls i of active_ticks(i) * W_i
I = image bytes
A = playback workspace bytes
score = target(W, I, A)
```

[Playback](../crates/donder-compiler/src/extraction/playback.rs) walks the reachable graph in
dependency order. Charge each shared signal once. For a timed layer,
intersect half-open clip intervals with the show horizon. Accumulate
overlapping calls separately, but take the union for the active output.
Charge a layer fill per pixel and a clip check from each start through
the running maximum end. Count a mix fill over the horizon and one mix per
pixel per input over the union of active intervals. An operator with
known response on black inputs fills outside that union and executes
over it. Its output is inactive in gaps only for a known black response.
Other operators run throughout. These are the VM's black flags, so a
visited clip may return black and still mark the signal active.

Price clip bodies on retained strips and operators on dense retained
pixels. Live console events have no fixed timeline. Assume potential
activity throughout the horizon. External transport, physical routing
and device time are outside the objective. The workspace excludes stack,
host compilation, allocator metadata, firmware and external assets.
Keep W as a componentwise sum through the entire judgment. Score each
feasible complete derivation before checking dominance, so a nonlinear
objective can choose a point that another target would discard.

### Image

Let pad(x) = 4 ceil(x/4). Thread a context of interned definitions,
bindings, resources and the ordered section counts through P. Each
new record increments its section count. Reuse of an interned record
only returns its index. Charge the 12-byte header and each 8-byte
section entry, including empty sections.

~~~text
I = 12 + 8 * 53 + sum over sections j of pad(count[j] * width[j])
~~~

| Bytes per entry | Sections |
| ---: | --- |
| 1 | audio_samples, glyph_coverage, image_pixels |
| 4 | layer_order, layer_ends, node_inputs, program_resources, words, resources, curve_areas, curve_slopes, mark_ticks, values, voices, console_indices |
| 8 | clip_index, code, curve_points, arrays, live_automations |
| 12 | positions, pixel_structure, layers, colors, gradients, snapshots |
| 16 | pixels, param_sets, crossings, outputs, console_ons, console_clips |
| 20 | fixtures, pixel_runs, clips, gradient_stops, fonts, palettes, played_values |
| 24 | audio_tracks, images |
| 28 | glyphs |
| 32 | targets, nodes |
| 36 | curves, routes, console_actions, console_always |
| 40 | meta, spatial_runs |
| 48 | marks |
| 52 | programs |
| 512 | lookups |

1. Include one meta record, retained fixture records, the full target
   and targets used by clips. A pixel run has contiguous physical and
   logical indices, one fixture and one logical count. Use maximal runs
   only when strictly smaller than indexed pixels. Intern equal lists
   within each encoding. Union spatial and structural demands per target.
   Spatial demand retains the corresponding fixture positions and one
   spatial run per maximal equal bounds and structure-count tuple.
   Structure demand retains one structural entry per target pixel.
2. Include every retained clip in root order, its optional event index,
   snapshots and voice. Include each layer, its clip order and one
   prefix maximum end per member. Visit signal producers before consumers.
   A binary mix has two input edges. The signal rules have already
   removed black inputs, resolved aliases and associated larger mixes.
   Include only reachable nodes and their input edges.
3. A binding denotes a function, a parameter tuple, a target and an
   optional black-input color. Take the union of demanded identities.
   Equal typed bodies, roots and executions share one program record,
   the inferred code length and one index per constant resource.
   A tuple is a pair of ordered word and resource vectors. Each distinct
   pair, including the empty pair, contributes one parameter set and its
   vectors. Numerals use bits and enums use their program-local ordinal.
   Resource names include the pool kind, including colors in word slots.
   A color with index zero and an integer zero stay distinct even if they
   encode to the same word. A known black-input response shares the color
   pool. Renumbering pools leaves these counts invariant.
4. Intern equal resources within their kind. Include the referenced
   payloads, including curve tables, gradient stops, marks, sample
   data, glyphs, coverage and image bytes. Equal mark tracks and
   audio sample arrays share backing storage. Intern arrays by their
   recursively typed entries. Include the selected route spans, shared
   lookup tables and palettes and output records.
5. A console adds one record per live automation, routed clip, always
   action, event, event action and played value. Count one console index
   per voice reference and per automation attached to a played value.
   Use the live word and mark collection counts of the console term.

Count fixed declarations once. For each choice take the transitive union
of the resources reached by its own bindings. Entries unique to other
choices contribute zero. Apply section alignment once after composition.
The same section layout supplies offsets to the encoder.

### Playback workspace

Use R = 128. Let N be retained pixels, O total output width in bytes,
F peak live signal frames (at least one), J largest node fan-in, and Q
largest clip target sample cache. For a target with more physical entries
than its maximum logical count, use that maximum for its sample cache.
Otherwise use zero. Allocate each producer frame before freeing inputs
whose last reader just ran. Count shared inputs once.

Across the installed definitions take maximum scan count M, selection
depth D and padded scratch arena bytes X independently, with zero for
empty sets. U and T are indicators for any structure use and any stencil.
C and L are clip and layer-order counts for consoles, zero for sequences.
V counts live words and K live mark collections.

~~~text
strip = 12R + 16R U + X + 5R D + 12R + 64R T
A = 12N(F + M) + pad(F) + pad(M) + 8J + pad(O) + strip
  + 8R + 16Q + 8C + 8L + 4V + (8 + 4 * 1024)K + 8
~~~

The strip includes context rows, optional structure, the arena, two
range rows and flags per selection level, sample colors and optional
stencil neighborhoods. After the strip come gather pairs, cached colors,
mutable console timing and order, live values and mark storage, and two
frame words. Regions begin on four-byte boundaries. Emission checks
both predicted byte counts against the selected show.

## Whole-show extraction

The generation policy applies up to four signal fusions. For n generic
application seeds the initial branching allowance for partial application
is clamp(floor(32768 / max(1,n)), 32, 512) divided by two for every
signal fusion already offered, rounded down. Visit matches by descending
demand, keeping first occurrence on ties. With one match use the full
allowance. With at least floor(log2(allowance)) matches offer at most
two choices per match, otherwise at most eight. Divide the remaining
allowance by the number of distinct choices offered, rounding down.

For the first competing expression, prefer fewer expensive
pixel operations under loop binders. Break ties by preferring
key or spatial sharing, then offset tiling, fewer guards around indexed
disks, batched field fills and finally generation order. A disk already
tests its own bounds, so an extra strip prefilter can repeat work. This
policy can miss a profitable rewrite. It reads no prices and stops before
cost evaluation.

After rebuilding, enumerate every reachable executable signal derivation.
For each, traverse the mixed-radix product of admissible choices at all
distinct clip product classes. Zero clips give exactly one empty assignment.
A choice at a shared class applies to every use. Calculate a complete
triple before comparing it with any other triple. Discard it if another
is no greater in every coordinate, otherwise insert it and remove the
triples it dominates. By induction the frontier retains a witness of
every nondominated triple of the generated executable derivations.
Every complete choice determines exactly one branch at the first
unbound reachable signal class. Recursing over those branches fixes
all reachable signals. Every demanded clip product then contributes
one independent digit, even when many events read its projections.
Thus the traversal covers the generated show choices without paying
for unused descendants of a fused operator. The empirical speed of a
program and the existence of better programs outside this finite graph
are separate questions.

The reference uses the generic clips and first visited generic signal
closure. The default chooses the minimum target score under I ≤ Iref + budget,
then minimum I and A. Allow 4 KiB of net growth for sequences and zero
for consoles. A zero budget still admits size-neutral or shrinking
specializations. A custom monotone loss may instead rank all points,
including workspace. Changing policy leaves exploration unchanged.

## Derivations

1. On eight contiguous lanes let x = sin(pixel_x) and y = x+x. Bind x
   adds one dispatch, eight lane ops, one run, eight input reads, eight
   row writes and eight transcendentals. Both uses hit x. Bind y adds
   one dispatch, eight lane ops, one run, sixteen row reads and eight
   row writes. The fragment has two dispatches, sixteen lane ops, two
   runs and eight transcendentals. Counting the two edges as subtrees
   would charge sixteen transcendentals. The two rows overlap at y's
   write, requiring 256 arena words in isolation.
2. With a seed already copied, a uniform three-step sum over four lanes
   with one row multiplication in the body, no filter and no early exit
   adds one Reduce dispatch, three iterations, three primitive dispatches,
   twelve lane ops, three runs and twelve combines. For a row and scalar
   operand add twelve row reads, three scalar reads and twelve row writes.
   An invariant producer before the reduction remains in H throughout.
3. A scan over strips of 128 and 5 pixels dispatches twice. It fills one
   cache for 133 reads. A source consisting of just an embedded read and
   one RGB scale adds two scale dispatches, 399 lane ops and six runs.
   A second consumer of the cached frame adds no fill.
4. Suppose two clips share a new 84-byte definition that replaces
   the last use of a 76-byte definition and removes two distinct
   4-byte parameter words. With other sections unchanged the net
   growth is 84 − 76 − 8 = 0. Savings of 3 and 7 primary units for
   durations 10 and 20 lower W by 170. Even a zero budget admits it.
5. In Starter's linear Chase, the two candidates for a scalar amplitude
   b and a row t include `mix(0,b,t)` and `b*t`. Assume zero is needed
   elsewhere and t spans 128 contiguous lanes. Both issue one dispatch,
   one run and 128 lane ops. Both read and write 128 row elements. Mix
   reads two scalar operands and multiplication reads one. The traffic
   tie-break chooses multiplication, saving one logical read on every
   strip without changing the number of instructions.
