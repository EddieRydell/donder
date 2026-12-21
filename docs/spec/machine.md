# Executable and resource contract

`donder-machine` is the only authority on instructions, word widths, alignment, executable format, load validation and workspace offsets. The compiler and player depend on that contract. The compiler never asks the runtime to prepare or price a show. The runtime never sees terms or egg. Both machine and runtime support `no_std` and the restricted 32-bit environment. Keep runtime-only dependencies out of the compiler.

## Abstract machine

An executable consists of a typed constant/resource pool, compact geometry with original logical indices, ordered observation and route descriptors, bounded event transitions, entry blocks and a fixed workspace layout. A block is a sequence of instructions on uniform scalar or per-strip vector slots. A color has three independently optional components. Use binary32 for floating data, NaN for stored missing values, signed or unsigned 32-bit words for discrete data, and checked word indices for references.

Machine state is `(program, pc, region stack, q, active, slots, live, output)`. At each frame install the exact q and the already applied live state. Execute scheduled entry blocks. A transition consumes a validated instruction and follows its fixed successor or a bounded region. Every read is dominated by a definition for the active lanes. Inactive lanes cannot issue reads outside the valid domain, contribute to a reduction or write outputs.

| Instruction family | Effect |
| --- | --- |
| Load, read, copy, broadcast | load literal, argument, current observation or in-domain resource/field value into the selected shape |
| Primitive | apply the selected typed kernel to active elements |
| Branch, mask, join | split active lanes by condition, execute selected regions, restore the parent mask and joined results |
| Loop, update | stream ordered indices under the selected guard with explicit initial state and result slots |
| Tabulate, scan | write entries within the statically reserved extent, carry state in the declared direction, reset at each fixture |
| Strip | iterate a fixed width over the selected domain with a masked tail and original coordinates |
| Invoke | enter a statically known acyclic block with its arguments and local clock. Bound the stack at build time |
| Signal, store, mix, route | evaluate scheduled producers, store live values and pack outputs in selected order |

These describe semantics, not a requirement for one opcode per family. Define compact tags and typed operands once, with a single exhaustive description of legal flags, length and operand roles. No duplicate instruction-width switch in the cost model. Initial width choices are singleton and 16, including tails and fixtures shorter than a strip. A target may limit these choices. Keep scans ordered, don't repeatedly traverse prefixes for every requested pixel.

## Layout and encoding

Use one current little-endian word-aligned format. The header identifies Donder, current format, image and workspace lengths, and section offsets and counts. Use offsets relative to the image, never Rust addresses. Include the image identity in the transfer envelope. Check arithmetic before narrowing addresses. All sections, including padding and the complete directory, count towards image size.

Assign a value an interval from its definition through its final reachable read. Extend through loops for carried and outer live values. At branch joins reserve the maximum of mutually exclusive scratch regions only where the lifetimes really are disjoint. A shared signal buffer remains live through its last reader. Reuse a compatible aligned slot on expiry in stable order. Permit in-place reuse at last use only for kernels declaring alias safety. Include control stack, masks, accumulators, tables, scans, live marks, per-copy state, shared signal storage and packed outputs. Reserve fixed live resources before recycling temporary space.

```text
image      = end of aligned final section
workspace  = high-water byte extent of all disjoint and reused intervals
required   = checked_add(aligned_image, workspace)
fits(T,p)  iff all operand widths, extents and target limits hold
                and required ≤ T.show_region
```

Use one traversal contract for layout and emitting the selected winner. Size directly from typed descriptors and producer uses. Do not build or interpret a second program for a losing plan. Verify the final cursor, image length, workspace extent and all host predictions against the selected layout. Recompute safety requirements when opening an image. Reject incompatible formats, malformed sections, illegal operands, invalid block spans, cycles in static calls, overlapping live storage, excessive scratch and malformed resources before exposing an executable. Validate externally supplied bytes. The steady-state interpreter can then rely on the invariants.

## Consumers

The player owns or borrows a matched executable and its pre-sized storage. Provide owned host playback and in-place device construction over a caller's region, same evaluator in both. `apply(event)` updates only bounded live state and invalidates a cached observation. `render(time)` returns borrowed fixture RGB and packed outputs until the next mutation. No allocation during frame or event execution. One executable supports isolated retained clip sampling. Hardware and export clients only map requested times and consume results.

The desktop uses checked representable capacities and available memory. The classic ESP32 has a 65,536 byte image-plus-workspace region, at most four RGB ports of 200 pixels, and the physical latch-rate limit for the longest lane. Reject excessive requests with required and available bytes and major contributors, independently on host and controller. No 64- or 128-bit numeric types or double-precision instructions in shared/playback code. Keep ESP32 build, instruction RAM and width audits. Device timing, synchronization and real LED tests remain unverified until a board is available. GPU and FPGA remain future possibilities with no current execution paths.
