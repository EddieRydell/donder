# Equality saturation is the optimizer

Every path from `donder_ir::Program` to an executable starts with egg, including the first constant-color program. The compiler never grows a parallel optimization pipeline. Direct evaluation belongs only to the development reference.

## Equality

`Γ ; Φ ⊢ a ≡ b : A` requires both sides to have type A under the same binders and equal observations for every environment satisfying Φ. The domain includes original coordinates, relative time, missing channels, guard contributions, captures, effects of marks, order of reductions and visible events. Φ is a proved side condition. An estimate can never establish an equality. [Numeric semantics](values.md) qualifies which observations are real and which are discrete.

Use one compiler-local egg language. Its two cases are `Semantic(Term<egg::Id>)` from the IR and `Implementation(Impl<egg::Id>)`. Implement matching and child order without re-declaring scalar, array or show constructors. Each implementation operator has a typing rule and an erasure to the same denotation as its class. It can name a strip width, a strategy or a kernel capability. Physical registers, addresses, serialized programs, opaque candidate IDs, builder handles and callbacks to target choices are forbidden throughout the e-graph.

Analysis checks sorts and scope, computes needed properties such as dependency sets, presence, shape, finite extent and constant values, and reports contradictions. Combine only facts justified for the class in its environment. Never identify two open terms merely because some calls supply identical arguments. Partition by lexical scope when useful. Share the one language, rule registry and extractor.

## Rule contract

Each rule in Rust declares a name, pattern, replacement, typing and domain premises, and a concise justification or link to a derivation. Register every optional optimization here. An egg searcher or applier may construct a structured result, but must add a witnessed equality to the class. No imperative optimization hidden in ingress, a constructor, traversal, analysis, emitter or runtime. Structural hash-consing shares syntax. Whether to compute a value once or many times is an implementation choice.

| Equation or family | Essential premise |
| --- | --- |
| `app(λx.b,a) ≡ b[a/x]`, projection, let and dead bindings | capture-free, well-typed, pure, preserve observations and pending obligations |
| Constant evaluation, neutral and absorbing elements, factoring, real reassociation and power expansion | exact domain and presence laws, respect discrete operations |
| `if(true,x,y) ≡ x`, identical arms | selection semantics, no evaluating invalid unchosen reads |
| `map(f,map(g,a)) ≡ map(f ∘ g,a)` | same domain and coordinate mapping, map abbreviates tabulate and at |
| `at(tabulate(D,i.f),j) ≡ f[i←j]` | j valid for D including nonzero origins and empty-domain handling |
| Map into fold, zip compatible folds, use prefix sums | preserve order, contribution masks, initial state, range and tuple tie rules |
| Specialize calls or share a residual function | original site arguments, local clocks and binding identity retained |
| Substitute a producer through a signal read | remap coordinate, clock and boundary behavior, no accidental current-pixel substitution |
| Remove unreachable contributions, disabled layers, simplify black input, regroup mix | preserve retained roots, black seed, optional channels and a nonblack response to black |
| Hoist, broadcast, share, materialize, inline, recompute | evaluation scope covers free observations and all uses, no cross-invocation cache leaks |
| Scalar versus strip execution, staged loops, tiling, masked branches, fused primitives, instruction selection | erase to the same semantic expression, valid tail, boundary, scan order and target capability |

The row names describe families. Do not force every member or any particular profitability outcome. Include a direct legal implementation rewrite for every source constructor. No semantic leaf is silently executable by the backend.

A strict application can use `app(λx.b, a) ≡ let x = a in b` with a fresh binder. This keeps a completed reduction available to a later guard and step, and permits the step to read an argument from its caller without duplicating the argument's expression. Projecting several components of one tuple can reuse that same binding. A field read has its own producer scope. An inner fold there gives no reason to move the consumer into that scope. Substitution across a delayed field, signal or clock must preserve the original observation at the application site.

An immediately indexed scan evaluates its seed and step at the caller's query. A strict argument can be substituted there without capturing a slot from outside the scan. If the same value also occurs under a producer that remaps the query, preserve the caller binding for those delayed occurrences. Memoized substitutions must distinguish the two scopes.

## Saturation policy

Insert the unoptimized program from the output and individually retained roots. Record original sizes. Make legal implementation coverage available independently of optional search. Run deterministic groups for scalar/function, array/show, and target strategy equalities, revisiting enabled matches until quiescence or budget. Do not extract a single favorite semantic program between groups. Use egg rebuild and canonical IDs at boundaries. Optional growth is bounded by iterations and added e-nodes, measured separately from the original terms and essential implementation coverage. Start with 8 rounds and at most `max(4096, 4 × original_nodes)` optional additions per run. Bound expansion inside custom appliers too. Use deterministic order. Expose saturation reason, counts, selected rule witnesses and selection cost as tooling only. A budget exit restricts the search and never relaxes legality. Missing implementation coverage is an error with a term and reason.

## Worked witness

For a strip of `p`, let `a = sin(t)` and `b = map(x ↦ x × a, p)`. A second map adds 1 to b. Equality saturation can add the fused map and two implementations, one loop per map with a stored intermediate, or one tiled loop with a frame-uniform sine and a strip-local product. At each original index i, both read `p[i]` and produce `p[i] × sin(t) + 1`. This proves the fusion. If another output also needs b, extraction must price its reuse against duplicated computation. If t is local to a clip, moving sine outside the clip without retaining its origin is invalid.
