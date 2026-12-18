# Cost semantics of Donder's strip target

This is the resource interpretation of [the effect calculus](effect_calculus.md).
The input is a closed implementation of an IR expression, with its execution
choices, ordered operands and observation domain. A bare equality class has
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
units below. All additions and multiplications of counts saturate at
2^64−1. A bound is an inclusive pair of vectors with componentwise order.
A physical plan also synthesizes (image bytes, arena words, selection depth,
scan count) from its layout. Thus the complete judgment is

```text
    P resolves to a finite scoped DAG    P realizes (Q,T,B) with layout L
    L fits the target                    D,empty |- (Q,T,B) => H,W
    -------------------------------------------------------------------
                   D |- P => (W, storage(L))
```

An inadmissible derivation has infinite loss. Construction of a candidate
never executes a shader or encodes an instruction word. Use the typed
operand and block signatures of the target rules as the common vocabulary
for both interpretation and serialization. This matters for operations
such as RGB construction which have several actions, and projections
which have none. There is no surcharge per source AST or e-graph node.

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
written in a conditional or repeated block at exit. A new iteration binds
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
| Reduce | index | filter after test | bounds, value, accumulator |
| Tabulate | index | | bounds, value, destination |
| Search | indices | index after producer | bounds, coordinates, radii, point rows, value, accumulator |
| Stencil | index | weight after source | bounds, scale, pixel, accumulator |
| Scan | | | decay, contribution, destination |

Extend intervals spanning a loop entry through its end, and Q or T
definitions used across their block boundary to program end. In order of
(start,end,virtual index), free intervals ending strictly before this start
and take the lowest free contiguous run. The maximum extent is the size
of that file. For s scalar slots and t rows put
`E(s,t) = s + (128t if t>0 else 127 if s>0 else 0)`.
The last scalar has a full broadcast window. Arena words equal
`ceil((4 E(word files) + E(flag files))/4)`. Each scalar file fits 192,
each row file 56, and 4·row words + row flags ≤ 192. Record the maximum
simultaneously open selections (limit 16) and the number of distinct scan
caches. Sequential applications take componentwise maxima of scratch
requirements and the union of installed program identities. A scan
also needs a color frame per cache at playback. Full show bytes include
geometry, signals, routing and shared data outside this program judgment.

## Extraction and loss

A reference query is four dense 128-lane strips of one target with
unspecified origin, count and parameters. For clip comparisons substitute
the retained strips, including their geometry. For ranking, use the upper
event vector with the following explicit assumptions. Use the proven
extent for an unknown reduction, table or search range. Halve the
remaining repetition count, rounding up, after each unknown uniform
guard. For an
unknown explicit filter, follow its acceptance path. At a select with one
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

The default analytical loss counts dispatches, scalar ops, lane ops,
runs, filter lanes, iterations, combines, search probes, resource queries,
gradient samples, signal reads, geometry, output and composition with unit
weight. Add 16 per transcendental. This gives small integer addition
chains room to replace a power. Break ties by total logical traffic
(scalar, row and input reads and writes), then arena bytes plus code bytes.
This is a target policy, with no conversion to elapsed time. Changing
weights or using a nonlinear memory penalty changes only the ordering.

The editor asks only whether a legal derivation exists. It checks the
stored, product-enabled implementation first. A witness discharges this
judgment without comparing costs. If needed, the same search as for
optimization can establish feasibility.

Resolve an e-class at first demand. The same class in the same lexical
scope keeps that representative for all subsequent uses. Reject cyclic
implementations. Compare costs at the complete root, including the
unchanged source witness, legal mask rewrites and applicable execution
alternatives. Preserve the first on an exact tie. Enumerate all demanded
assignments for small graphs. When the product of class sizes exceeds
256, branch at a demanded class in its first context. Retain the witness
that last improved the incumbent, or the first when none did. Reuse that
witness on later paths. This limits search, not the cost judgment.
In particular there is no claim of a global optimum for a bounded
search, an incomplete set of equations or an unknown input.

For clarity, write A(v,H) for the acyclic completions under partial
assignment H. When the next demanded class is x, the search equation is

```text
A(v,H) = ∅                                    if a resolved path cycles
       = {resolve(v,H)}                        if every demand is bound
       = union { A(v,H[x:=w]) | w in x }       otherwise

choose(v) = arg min (loss(W(p)), footprint(p))
                  p in feasible realizations of A(v,{}) and the source
```

For exhaustive search the union is complete by induction on remaining
unbound classes. A legal completion must bind x to one of those members.
The cycle test rejects only a path whose edges are already fixed.
A flat per-node minimum has no such guarantee. Suppose a shared producer
costs 6, each of two outputs costs 1 when using it, and each output has
a private alternative costing 5. Both local comparisons prefer 5 to 7.
At the root, two uses share the producer, so 6+1+1 beats 5+5.

A signal candidate carries the set of reachable application identities.
Union child sets and add the application itself, charging each identity
once. Black, layers and mixes add no program action of their own. Clip
work is handled independently. Compare equivalent executable signals by
reference loss, preferring the later witness on a tie. For a specialized
clip require unchanged resources, enum ordering and no larger scratch.
For each distinct additional implementation j let bⱼ be its installed
program size. Let gᵢⱼ be the positive part of the difference between
generic and specialized primary loss on the retained geometry of call i,
multiplied by its duration in ticks. An inapplicable variant has gain zero.
For a selected set J of implementations the objective is

```text
maximize   Σᵢ max({0} ∪ {gᵢⱼ | j ∈ J})
subject to Σⱼ∈J bⱼ ≤ budget
```

The default budget is 4096 bytes. On ties minimize installed bytes.
Calls sharing code still execute on their own demands. Two implementations
saving 8 and 5 on a call save 8 together. If the second also saves 7 on
another call the pair saves 15. Partition offers connected by common
calls. Enumerate up to eight shared alternatives per component in stable
order. For each assignment, subtract its best gain per call from each
remaining identity offer, flooring at zero. Those offers have disjoint
uses, so sparse knapsack composes their marginal gains exactly. Combine
the component frontiers, discarding dominated (bytes,gain) pairs.
Search limits restrict candidate generation and enumeration. The optimum
is relative to the retained witnesses. This objective models program
work over clip lifetimes. It excludes the host editor, the output router
and the probability of a layer being inactive.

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
4. Two clips sharing an 84-byte specialization with savings 3 and 7
   for durations 10 and 20 have benefit 170. Under an 84-byte budget
   they beat a disjoint 76-byte offer worth 160. Under 160 bytes both
   fit. The input clip count does not multiply the program image.
5. In Starter's linear Chase, the two candidates for a scalar amplitude
   b and a row t include `mix(0,b,t)` and `b*t`. Assume zero is needed
   elsewhere and t spans 128 contiguous lanes. Both issue one dispatch,
   one run and 128 lane ops. Both read and write 128 row elements. Mix
   reads two scalar operands and multiplication reads one. The traffic
   tie-break chooses multiplication, saving one logical read on every
   strip without changing the number of instructions.
