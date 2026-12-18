# Donder rewrite rules

Start in [equations.rs](ir/equations.rs) to add an optimization. The
[calculus](../../docs/effect_calculus.md) defines what each side must mean.
The [compiler reference](../../docs/effect_compiler.md) covers inspection,
costs and budgets. The [cost semantics](../../docs/cost_semantics.md) defines the resource judgment.

These files compile directly as modules of the language and compiler crates.
The language owns surface checking, normalization, intervals and substitution.
The compiler owns the remaining rules. The syntax, graph and bytecode have
one definition each. Each arrow uses typed Rust patterns, guards and result
expressions. Deterministic translations use exhaustive `match` and recursive
premises. Only equations have an egg pattern on the left. This lets a
translation extend a lexical environment, report a diagnostic or generate
several ordered writes without introducing mutation into an e-class.

## Surface → IR

| Rule source | Responsibility |
| --- | --- |
| [Module](surface/mod.rs) | Declarations, scope, shape checking, presence and diagnostics |
| [Expressions](surface/expressions.rs) | The exhaustive `operand` split, blocks, guards, literals, names and indexing |
| [Operators](surface/operators.rs) · [products](surface/tuples.rs) | Type-directed arithmetic, matches, destructuring and broadcasting |
| [Calls](surface/calls.rs) · [signatures](surface/builtins.rs) | Lexical applications, overload resolution, derived operations, audio and resource observations |
| [Folds](surface/folds.rs) | Range binders, projections, neighbors, tables and scans |
| [Actual arguments](surface/application.rs) · [Sequence and console sites](surface/sequence.rs) · [composition](surface/show.rs) | Select retained roots and link definitions, bindings, clips, layers and signal inputs |

## IR → IR

| Rule source | Responsibility |
| --- | --- |
| [Substitution](ir/substitute.rs) · [normalization](ir/normalize.rs) · [facts](ir/interval.rs) | Scope, required legalization, directed simplification and numeric premises |
| [Application](ir/application.rs) · [fixed frontier](ir/frontier.rs) · [specialization](ir/specialize.rs) | Parameter substitution, automation, signal composition, fixed frontier and alternatives |
| [Equations](ir/equations.rs) · [affine regions](ir/affine.rs) | Optional pointwise equations and whole-region witnesses |
| [Masks](ir/masks.rs) · [search](ir/search.rs) · [stencils](ir/stencil.rs) | Domain restrictions, indexing and neighborhood forms |
| [Schedule](ir/schedule.rs) · [fields](ir/fields.rs) · [covers](ir/covers.rs) | Placement, sharing, batching and compound operations |
| [Implementation rules](ir/interpret.rs) · [pointwise](ir/pointwise.rs) · [structured](ir/structured.rs) | Fold the same scheduled terms over either resource attributes or instructions |
| [Algebra](ir/algebra.rs) · [lifetimes](ir/lifetimes.rs) | Straight-region rates, control, abstract values, word lengths, uses and scratch extent |
| [Event rules](../donder-compiler/src/work/infer.rs) · [loss](ir/cost.rs) · [selection](ir/select.rs) | Shared cost, execution annotations and layout feasibility |
| [Signal rules](ir/signals.rs) · [partial application](ir/partial.rs) | Producer fusion, bounded assignment discovery and the egg application rule |
| [Show extraction](ir/show.rs) · [layout](ir/layout.rs) | Complete witnesses, resource sharing and Pareto selection over work, image and workspace |

For example, this entry already occurs in the equation set.

```rust
clamp_twice(g, _n; x,l,h) [Ternary::Clamp; [Ternary::Clamp; x l h] l h] =>
    Some(g.ternary(Ternary::Clamp, x, l, h)),
```

1. Give an equation a unique name. List its graph, a witness of the matched
   e-class and each variable once. The witness may have a different head
   from the pattern. Use it for invariant facts such as the result type.
2. Nest patterns over [IR heads](../donder-language/src/ir/mod.rs).
   Repeated variables require equality in egg. Here the inner and outer
   clamps have the same bounds. Even reversed bounds and missing values
   yield the same second application.
3. Return a typed witness built with graph constructors, or `None` if a
   premise fails. Check bounds, missingness and operation-specific laws.
   Keep the equation independent of profitability. The same entry generates the check for the first possible match. The
   [egg adapter](../donder-compiler/src/lower/saturate.rs) registers every
   entry automatically. It preserves scope, binder and observation identity while exposing ordered children.
4. For a new realization, add its eligibility rule to the schedule or
   covers, account for its work and give it a target rule. Test against
   the immutable Core and baseline as well as the optimized result.

## IR → VM

| Rule source | Responsibility |
| --- | --- |
| [Emission](vm/mod.rs) · [seeds](vm/seed.rs) | Replay the winning rules, assign live names to addresses and encode the sections |
| [Show](vm/show.rs) | Bind selected code, clips, snapshots, voices, layers and signals in dependency order |

The [instruction type](../donder-runtime-types/src/bytecode.rs) is also
the encoder's input. Placement resolves symbolic addresses. Encoding
writes the selected instructions in order. No pass inspects a finished
instruction stream to find replacements.
