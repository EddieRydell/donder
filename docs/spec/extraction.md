# Target-aware, bounded extraction

The extractor reads an immutable saturated graph and a target. Optimize a **whole acyclic derivation** for the selected logical program. A class alone has no unique execution or storage cost. Keep the legal candidate language independent of the effort spent on search.

```text
feasible(T,p) = covered(p) ∧ supported(T,p) ∧ fits(T,layout(p))
score(T,p)    = Σ weight(T,k) × estimated_instances(k,p)
pick(T,E)     = argmin (score, image+workspace, image, stable_order)
                over feasible plans examined from E
```

## Starting algorithm

1. Seed implementation leaves and relax derivations bottom up by child readiness. Retain compact back-pointers, not copied terms. Key by class and necessary execution context, including observation domain, invocation and binding scope. A recursive witness referring to itself cannot complete a derivation. Process strongly connected classes by a worklist and discard cyclic choices.
2. Keep at most four distinct local choices per key, reserving room for a direct implementation when available and the smallest estimated storage option. Rank the rest by cheap weighted work and stable structural order. For a node with many children merge one child at a time with the same bound. Do not enumerate the Cartesian product of a show.
3. Start from the cheapest complete root choices and the compact/direct witnesses. Explore deviations at shared producers in deterministic cost order, with a total initial budget of 16 distinct complete derivations per target per program. Deduplicate structurally. A shared binding must agree at every use. Recomputations remain separate. Never charge a shared producer once per parent merely because two tree paths reach it.
4. For each complete choice traverse the DAG once per selected execution context. Compute exact image and workspace via [layout](machine.md). Reject illegal capacities or unsupported choices. Rank feasible completions and encode exactly one winner. Never serialize rejected candidates.
5. Return the cause and the relevant logical application for unsupported operations, layout overflow and exhausted search. Say “no feasible implementation found within the search budget” when appropriate. Exhaustion does not prove impossibility. Reusing identical input, target and budgets must yield the same winner regardless of cache temperature.

Initial counts are tuning defaults. Record explored, rejected and pruned counts in development tooling. Revisit search quality separately from the architecture. No external solver.

Repeated inline edges can expand a small derivation past the image address limit. Before traversing its layout, count a lower bound of one word for each unavoidable literal or primitive dispatch. Memoize by derivation node, charge each inline occurrence, and count a shared block once per entry. Only a proof of overflow can reject a candidate at this step. A finite lower bound still requires the full layout check.

## Work model

One abstract unit per simple scalar operation per active element, four for division, sixteen for transcendental math, one per load or store and one per dispatch initially. For a width w strip use ceil(n/w) dispatches and n active elements. Charge a code body once for image size and its invocation count for work. Use duration-weighted timed clips, enabled layers, one whole target or fixture extent for spatial work, and declared voice capacity for live work. Uniform operations occur once per selected scope. Use a known extent or simple declared bound for loops, a fixed nominal trip estimate of 8 when unknown, and the larger arm for a lazy branch. Charge both arms when eager. Saturate nonnegative estimate arithmetic. A nominal count never justifies finite storage or safe indexing.

The desktop policy prices pixel operations and dispatches. Start ESP32 with the same weights and its hard memory cap, then expose target weights only through the target profile. Estimate in a traversal of the chosen producers, using aggregate multiplicities. No interpretation of symbolic values, simulation of slots or masks, iteration over source trip counts, candidate instruction streams or second cost opcode vocabulary. Bounds required to prove safety are independent of the ranking heuristic.

A masked timed pass tests the clock once per render. While active, it scans membership over the projected domain and combines colors only on target pixels. An ordinary masked clip pays for its outer guard at every pixel and checks the clock on members. For a staged recurrence, charge traversal and guard work even when the clip is inactive. Only the guarded expressions receive the duration discount.

Measure compilation, end-to-end frame time and workspace independently. Report missed deadlines as observations. Timing thresholds are deferred. Do not weaken correctness or hard resource limits to fit a benchmark.
