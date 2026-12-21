# Implementation terms and the schedule

Only `donder-compiler` owns this extension to the [IR](ir.md). No new checked surface tree, schedule-shaped copy of semantic operations or per-candidate code stream is required. An extracted DAG of **implementation terms** is the execution plan.

## Judgment

`Γ ; Φ ; T ⊢ k implements e : A @ D` means that target T supports k, the inputs are legal in execution domain D, and observing k yields e on every point requested from D. Each form erases to a value, field, application, clip, transition, route or show term. E-classes retain semantic types. A scalar carried uniformly over a field requires a broadcast witness. A partially lowered operation cannot win extraction.

| Implementation choice | Interpretation and legality |
| --- | --- |
| Immediate, bound argument, resource or observation load | `lookup` in the corresponding logical environment, with no storage identity in the e-class |
| Primitive kernel or fused kernel | same typed operands and results as its erasure, with explicit lane shape and active domain |
| Bind once in scope s, reuse, recompute | bind an invariant producer at s or evaluate at each use. Cross-scope reuse requires the same invocation, query and coordinate dependencies |
| Broadcast, sequential map, map in strips of w | observe the same finite field by singleton or consecutive valid coordinates. Bound final lanes by the domain end |
| Materialize or inline a field | materialize all demanded entries in their logical order, or substitute demanded reads, preserving boundary behavior |
| Materialize a layer once per observation | Share its projected pixel values across consumers of the same closed layer on the show clock. The destination starts at black and combines each present channel independently. |
| Iterate timed clips outside the pixel loop | For a statically enabled layer of timed clips, the active interval is independent of the pixel. Run each active contribution on its original target coordinates and clock, preserving clip order at every pixel. A target membership mask may restrict the pass because off-target black is neutral on a layer accumulated over black. Keep the original pixel numbers even for disjoint members. Retained samples keep their own entry points. |
| Choose, switch, mask | eager only for total legal branches. A masked execution contributes only on selected lanes |
| Range loop, tabulation, ordered fold, scan | typed seed, bounds, region arguments, step, filtered updates and result. Ordered scans carry across strips within the same fixture |
| Standalone function, specialization, fused call | static dispatch to a known body and explicit argument pack. Equal code can serve distinct clocks. Erase higher-order arguments by application |
| Producer, layer, mix, addressable event, route, show | dependency order, retained domains, event identities and mix structure chosen in the derivation. Preserve the entire observation contract |

Each scope is a product of varying axes. A frame may depend on show time and applied events. An invocation adds its bound values, target and local clock. A strip adds its coordinates and active width. A loop adds bound indices, accumulators and any guard. A producer can run in a scope iff all varying observations are available and unchanged across all uses assigned to it. A scan in reverse order must preserve its recurrence order.

## Division of responsibility

- Rules create alternatives. The [extractor](extraction.md) selects one consistent acyclic derivation of all demanded roots with those choices explicit.
- The physical traversal visits inputs in chosen order before the consumer. Use stable operand order for independent ready inputs, deterministic root order and nested block entry and exit. A shared producer is visited once per selected binding scope. Loop backedges are structured parameters, never cycles through e-classes.
- Allocation assigns storage to this order using liveness. It cannot decide to fuse, change evaluation frequency, split a mix, select an opcode family, introduce specialization, move a sine or materialize a missing table. Count and emit traverse the same selected descriptors.
- The interpreter follows the plan. No planning and no cost analysis happen in playback. A late feasibility failure rejects a derivation. It cannot trigger a hidden optimizer.

## Evidence required

Tooling must show an IR term, the relevant equalities, the successful implementation witnesses, scope, width, storage and target for a minimal case. Demonstrate an alternative retained for sharing, a fused alternative that removes storage, and one target-dependent winner pair. Disable a specific optional rule during a test and show that no other stage recreates its effect. Both plans must still execute through egg.
