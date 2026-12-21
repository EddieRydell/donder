# Donder product and architecture contracts

These documents describe the observable behavior and ownership boundaries of Donder. See the [architecture guide](../architecture.md) for the source map and [testing](../testing.md) for verification. The prior build is restricted to black-box comparisons under the [acceptance contract](acceptance.md).

## Reading path

| Question | Contract |
| --- | --- |
| What can users do? | [Product](product.md), [author guides](../README.md), [brand](../../BRAND_GUIDE.md) |
| What does the user edit? | [Projects](projects.md), [field order](schema.md) |
| What do programs mean? | [Values](values.md), [IR](ir.md), [elaboration](elaboration.md), [shows](shows.md) |
| Which optimizations are legal? | [Equalities](equalities.md), [implementation terms](implementation.md) |
| How is execution chosen and checked? | [Extraction](extraction.md), [machine and resources](machine.md) |
| How is preservation demonstrated? | [Acceptance](acceptance.md), [portable cases](observations.json) |

Rust types, checked constructors, exhaustive match arms, the equality registry, reference evaluator and generated schemas define the executable contracts. Use these pages to explain semantics, invariants, derivations and design choices. Generate the field inventory and language reference from their declarations.

## Dependency contract

Arrows below are permitted direct first-party production dependencies. Names abbreviate `donder-*`. A dependency can be omitted when unused. Infrastructure-only proc macros and dev-only fixtures are outside the domain graph. Keep generated feature unification out of embedded builds. Check isolated production roots, including build dependencies, in addition to workspace CI.

```text
values          → ∅
ir              → values
frontend        → ir, values
model           → ir, values
project-io      → frontend, model, values, data-derive, audio-analysis
machine         → values
compiler        → ir, machine, values       (sole egg consumer)
runtime         → machine, values
reference       → ir, values                (development only)
device-protocol → values
output          → model, values, runtime
editor          → model, project-io, values
language-server → project-io, frontend, model, values
import          → project-io, model, values
preview         → runtime, machine, values
```

Host CLI and desktop orchestration connect these libraries. Audio analysis is host-only. The derive helper owns generic schema machinery. Keep the separate firmware workspace limited to portable playback, machine, values, protocol, device storage and platform support. No model, project IO, desktop or compiler dependencies on device. Keep the preview renderer isolated from compilation. Its host sends the executable, projected fixture geometry, appearance, events and clock anchors.

## Boundary sketches

```text
frontend.elaborate(syntax, environment) → Result<Definitions, Diagnostics>
project_io.load(documents)             → Result<ProjectSession, Diagnostics>
project_io.encode(session)             → Result<Documents, SaveError>
model.Project.apply(batch)             → Result<Changes, EditError>
model.Project.program(show, selection) → Result<ir.Program, SelectionError>
compiler.Compiler.compile(&Program, &Target) → Result<machine.Executable, CompileError>
machine.Executable.open(bytes)         → Result<Executable, LoadError>
runtime.Player.new(executable)         → Result<Player, LoadError>
runtime.Player.apply(event)
runtime.Player.render(time)            → Frame borrowed from Player
reference.observe(program, history, time, pixel) → Color
```

These are roles, not required syntax. A host can use an opaque selected view for output IDs, timing and controls. It must produce the same checked IR directly. One public facade per crate. Keep internal arenas, handles, caches, planners, rewrite machinery and generated partial trees private. Public construction must enforce invariants even for callers without source text.

## Reviewing changes

Check the observable results and implementation boundaries together. Changes to numerical semantics, dependency direction, representation ownership or supported workflows require review. Keep the regression inputs independent and report any unresolved differences.
