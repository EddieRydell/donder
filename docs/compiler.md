# The Donder compiler

Donder is a light show sequencer built around a small, statically typed,
array-oriented language. Instead of storing a rendered color for every LED
at every frame, it compiles a show into a program that calculates those colors
when they are needed. The same program can be evaluated in the editor, on a
desktop streaming to a controller, or on an ESP32 running independently.

The compiler's job is to turn a composable, high-level description of a show
into a compact executable with predictable resource requirements. It combines
semantic analysis, equality saturation, specialization, target-aware extraction
and a portable vector bytecode backend. The current production compiler and
runtime are written in Rust. Compilation is single-threaded, and the embedded
runtime uses `no_std + alloc`.

This page is an introduction to the design. For the pipeline and inspection
tools, see [Sequence compiler](sequence_compiler.md); for the authoritative module
map, see [Executable specification](spec.md).

## Why compile a light show?

A pre-rendered sequence is a table indexed by time and pixel. That is a useful
interchange format, but its size grows with the duration, number of pixels and
frame rate of a show. It also fixes the effect parameters in advance.

A procedural sequence instead describes how a color is calculated. A parameter
can change at runtime, a live input can start an effect, and another operator can
transform the result without requiring a new rendered file. The executable
contains bytecode and the resources needed by the program rather than an entire
table of frames.

The constraint is that a controller must actually execute that program before
each frame deadline. A classic ESP32 running four outputs of 200 pixels at
100 frames per second has roughly 3,000 cycles per output pixel on a single
240 MHz core, before accounting for other playback work. A compiler that simply
translates the source expression one operation at a time can spend far too much
of that budget repeating calculations or scanning irrelevant pixels.

## The language

An effect is a pure function of its parameters, the current query (including
time), its target and a pixel. An operator has additional input signals that it
can sample at the current pixel or another coordinate. Effects and operators
are composed in a show, with their parameters and time ranges bound by the
sequence.

For example, a gradient effect can be expressed without an explicit loop over
pixels:

```donder
effect Wash "A gradient across the target, faded by a curve." {
  param colors: gradient;
  param level: curve in 0.0..1.0;

  sample {
    colors[pixel.fraction] * level[progress]
  }
}
```

The result at one pixel depends on its position, while the level depends on
time and the bound curve. The language makes those dependencies visible to
the compiler. There is no mutable program state to prevent expressions from
being evaluated at a different frequency when their dependencies permit it.

The language also supports typed helper functions, enums, arrays, reductions,
guards and arbitrary input-signal sampling. See the
[language reference](effect_language.md) for its syntax and numeric rules.

## Compilation pipeline

```mermaid
flowchart TD
    A["Checked surface language"] --> B["Hash-consed semantic IR"]
    B --> C["Binding, specialization and show composition"]
    C --> D["Per-body equality saturation"]
    D --> E["Strip and VM placement candidates"]
    E --> F["Whole-show extraction and resource admission"]
    F --> G["Portable bytecode and resources"]
    G --> H["Host / embedded runtime"]
```

### Frontend and semantic IR

The frontend parses source documents, resolves names, checks types and produces
diagnostics with source locations. Project selection binds the definitions and
retains the parts of a show required for a requested output.

Lowering interns the checked expressions into a hash-consed lexical DAG.
Types, variation domains, free binders and interval bounds are inferred
compositionally as nodes are interned. An expression can depend on fixed
parameters, time, a target, a pixel or an enclosing reduction index; those
dependencies determine where an evaluation can be placed.

Interning gives equal syntax the same identity, but does not itself prescribe
where or how many times that expression will execute. The compiler still has to
choose whether to share, specialize, materialize or recompute it.

See [interval bounds](../crates/donder-esat/src/bounds.rs) and
[term store and lowering](../crates/donder-compiler/src/store/mod.rs).

### Equality saturation and specialization

A directed Rust normalizer and binder prepare lexical bodies for optimization.
The compiler uses an ahead-of-time compiled
[Oatlog](https://github.com/EddieRydell/oatlog) engine to search equivalent
expressions inside transient per-body e-graphs.

An equality adds an alternative representation rather than necessarily
committing the compiler to it. For example, a product can be expanded or
factored, an input-independent term can be lifted out of a reduction, and
an inequality can be rewritten into a form that exposes a spatial bound.
Bounds and variation-stage analyses constrain which alternatives are valid.

Specialization considers bound invocation families, explores a budgeted
shortlist of variants, and retains alternative placements where useful. A
separate whole-show DAG represents signal composition, calls and sharing.
Only the selected implementation is encoded.

The core rule definitions are in
[`donder-esat`](../crates/donder-esat/src/engine.rs). The
[search](../crates/donder-compiler/src/optimize/search.rs) and
[specialization](../crates/donder-compiler/src/compose/specialize.rs) modules
connect them to the compiler.

### Extraction and target admission

Two equivalent expressions do not necessarily have the same execution cost
or memory requirements. For each candidate body the VM backend generates
placements, including possible strip forms and literal storage choices.

The compiler selects whole-show implementations over congruence classes,
subject to feasibility. Its decisions distinguish semantic equivalence from
the cost of an implementation and whether that implementation fits the target.
An inexpensive body is not useful if its registers, image or workspace make the
complete show impossible to execute.

The compiler then schedules and addresses the selected instructions, checks the
complete layout, and serializes a prepared show. The runtime does not contain
the parser, semantic optimizer or e-graph engine.

See [whole-show extraction](../crates/donder-compiler/src/optimize/extract.rs),
[VM candidates](../crates/donder-compiler/src/vm/candidates.rs), and
[encoding](../crates/donder-compiler/src/vm/emit.rs).

## An example: spatial predicates

Consider an effect that contributes light from a particle only within a given
radius. A straightforward implementation computes a distance for every
particle/pixel pair. In simplified mathematical notation, for nonnegative
squared distance `u` and radius `r >= 0`:

```text
sqrt(u) <= r
     ⇔
u <= r * r
```

The transformed comparison removes a square root and exposes a disk predicate
to the compiler. The bounds are important: squaring is order-preserving on
nonnegative arguments, not on arbitrary real numbers. Floating-point rounding
also has to be considered separately from the real-arithmetic identity.

When this predicate occurs as a reduction filter, the compiler can recognize a
bounded neighborhood and offer a disk traversal instead of treating it as an
unstructured scan. The selected bytecode can avoid evaluating candidate
contributions outside that neighborhood.

This is not a special case tied to a named effect. The rule acts on the IR and
can be applied to user-defined effects with the same mathematical structure.
Related rewrites expose ring bounds and turn blur reductions into stencil
candidates.

In the December 26, 2026 host benchmark suite, naive disk particles improved
from 337.4 to 109.7 microseconds per frame, and the bundled Blur workload
(radius 12) improved from 476.2 to 63.8 microseconds per frame. Those are
same-session measurements of a combined compiler and runtime change, not
isolated timings of a single rewrite. The full [performance report](performance.md)
records the workload dimensions, baseline and other optimizations.

## The runtime

The VM evaluates a program over strips of pixels. Compile-time dependency and
range information lets it separate less frequently varying work from per-pixel
work. Its instructions also implement structured operations such as neighborhood
stencils and scans, rather than forcing every effect into a scalar arithmetic
loop.

Prepared shows contain the programs, their bindings, sampled resources and
output routing. The same portable bytecode runtime is used for host CPU
playback and ESP32 firmware; on desktop, Preview, live output, and exports
can also compile shows to WGSL GPU compute shaders via `donder-gpu`.

Read [Architecture](architecture.md) for the boundaries between the compiler,
runtime, editor and output transports, and [ESP32 controllers](esp32_loading.md)
for the hardware deployment workflow.

## Correctness and performance

The compiler distinguishes source validity, semantic equality, numerical
behavior, execution cost and target admission. Source type checking alone does
not guarantee that a particular application fits a device. A valid
real-arithmetic identity may change rounding in finite-precision execution.

The compiler has a reference evaluator for checked surface expressions, a
baseline compilation path, and tests that compare rendered results. Performance
tests measure compilation, playback, image size and workspace separately.
Numerical tolerances are workload- and contract-specific; they should not be
interpreted as a general proof of bit-for-bit equivalence.

For example, the December 26, 2026 spatial/stencil/sparsity benchmark suite
verified a maximum difference of one 8-bit RGB level across all 30 measured
workloads, with 27 of 30 bit-exact. A separate single-threaded compiler comparison
recorded the following fresh checked-show compilation times:

| Show | Previous Egglog compiler | AOT Oatlog pipeline |
| --- | ---: | ---: |
| Starter | 25.6 ms | 5.81 ms |
| Hero | 25.4 ms | 10.04 ms |
| FE!N | 162.2 ms | 51.68 ms |
| Diamond Mine | 329.5 ms | 180.20 ms |

The new pipeline changed more than the equality-saturation engine; these
numbers are comparisons of compiler revisions, not an isolated engine
benchmark. They are historical measurements on Windows x64 in release builds
with a single compiler thread. The workloads evolve, so use the methodology
in [Performance](performance.md) and [Testing and benchmarks](testing.md) to
reproduce comparisons for a particular revision.

## Explore the implementation

- [Effect language](effect_language.md): the surface language and observations.
- [Sequence compiler](sequence_compiler.md): pipeline overview, invariants, and inspection tools.
- [Executable specification](spec.md): implementation ownership and extensions.
- [Performance](performance.md): measured compiler and runtime behavior.
- [Testing and benchmarks](testing.md): reference checks and benchmark workflows.

To try the compiler on a bundled project from the repository root:

```sh
cargo run -p donder-cli -- --path examples/starter check
cargo run -p donder-cli -- --path examples/starter render layer_test --at 1s
```

The [effect tutorial](effect_tutorial.md) provides a starting point for writing
new programs and seeing their results.
