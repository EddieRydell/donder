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

A target value has a bank, a width and either one slot or a row. A scalar denotes a broadcast when a lane is requested. A row represents a bounded interval of a field. Physical index zero represents the interval's start. Instructions must write only the demanded lanes of a partially live result. A row can be reused after its last use, subject to loop-carried lifetimes. The [bytecode definition](../crates/donder-runtime-types/src/bytecode.rs) owns the concrete limits.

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

Substitute fixed leaves, eliminate binders using these rules, choose the realization of each remaining construct and allocate virtual values by lifetime. Each lowering consumes a constructor or descends into a proper subterm. Algebraic alternatives need a separate finite search budget. Explicit resource limits are checked after allocation. A rejected representation is never executable. There is no search in playback.

## 4. Worked derivations

* **Pulse.** When its only dependencies are q and bound parameters, Aₚ(Pulse) = broadcast(Pulse). Produce one query result and an empty pixel body.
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

For a packed block, the selected lane IDs are strictly increasing. Swapping
lane i with its selected ID in ascending order leaves earlier destinations
alone. Pointwise operations commute with this permutation. Applying the
same swaps in reverse restores the surviving inputs and scatters the
result. An operation reading a neighbor or an implicit pixel coordinate
would invalidate this argument.

These derivations specify legal alternatives. The [compiler reference](effect_compiler.md) describes which ones are selected by the implementation.
