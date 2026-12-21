# Elaboration from authored scripts

Read [effect language](../effect_language.md), [builtins](../effect_builtins.md) and the ordinary libraries in `examples/starter`. Their spellings, syntax, signatures, visibility and authoring behavior are requirements. Device limits and statements about previous execution strategies in user guides describe the old product. Apply the new [values](values.md) and [machine](machine.md) contracts.

## Judgment

`Σ; Γ; Q ⊢ e ⇝ t : A ▷ O` means that e elaborates to a term t of type A under declaration signatures Σ, lexical bindings Γ and legal observations Q, with obligations O. A successful closed invocation discharges its obligations. Resolve a type variable before constructing a public term. An editor may retain private partial syntax with errors, token ranges and links. Never install an erroneous definition in an accepted project. A checked script contains references to the resulting IR definitions, with source metadata alongside.

```text
Γ(x) = A                         Σ(f) = A₁×…×Aₙ → B
───────────                       Γ ⊢ eᵢ ⇝ tᵢ : Aᵢ  (each i)
Γ ⊢ x ⇝ x:A                      ────────────────────────────
                                 Γ ⊢ f(e*) ⇝ app(f,tuple(t*)) : B

Γ ⊢ a ⇝ s:A     Γ,x:A ⊢ b ⇝ t:B
────────────────────────────────────────────────
Γ ⊢ let x = a in b ⇝ let x = s in t : B

Γ ⊢ c ⇝ k:Bool     Γ,c ⊢ a ⇝ u:A     Γ,¬c ⊢ b ⇝ v:A
───────────────────────────────────────────────────────
Γ ⊢ if c {a} else {b} ⇝ if(k,u,v) : A
```

Carry Σ, Q and the union of obligations through premises. Branch premises can refine presence and range only within the proven arm. Apply conversions after finding the common shape and resolving overloads. Examples include an unannotated integer literal later paired with a float, tuple broadcasting and enum options constrained by another argument.

## Construction order

1. Share lexing and literal definitions with data documents. Preserve source ranges for diagnostics, fixes, definitions, hover and rename. Use byte offsets internally, convert to UTF-16 positions once at the editor boundary. Precedence low to high is `||`, `&&`, one comparison, additive, multiplicative including `//` and `%`, unary sign/negation, right-associative power, then call/index/projection. A double hyphen begins a script comment. Bound nesting including operator chains at 128, recover at statement, block and declaration boundaries.
2. Index names, enum cases, function signatures, effects, operators, signal ports, parameters, fields and defaults before resolving bodies. Check all declarations including unused helpers. Reject duplicate definitions, cycles of helper calls, invalid casing and reserved names. Shadow by lexical binding only where authored lets permit it.
3. Infer with private constraints. Select exact builtin signatures first, widen integers, then use permitted conversions such as flooring a present float. Match nested tuple shapes or broadcast a scalar. Validate every variant arm and field pattern. Elaborate match to case selection on a finite tag with projections scoped to its arm. Preserve the option payload at the parameter boundary. A bare copied option observes its tag.
4. Elaborate each helper body once. Capture only declared arguments and the caller observation interface. Summarize dependencies on formals, presence, range, audio settings and prohibited observations. Instantiate these obligations at calls, including transitive helper calls. Verify clip-specific resource settings and drivers at binding. Avoid copying the body into a call or checking its syntax again per invocation.
5. Emit IR terms through the shared checked builder. Every constructor produces a valid type or a diagnostic. Keep source ranges on use sites even when the terms share storage. Host or machine capacity is never a premise for script typing.

## Important translations

- `guard b` in a sample gives black on failure. In a reduction body it gives Skip. With an explicit else use that value. A helper guard requires an else. Represent the continuation in the selected arm so nested returns cannot escape the wrong binder.
- `a..b` uses ascending signed indices below b. `a..=b` replaces b with the wrapping successor. Empty and reversed ranges give no iterations. Stream in order, without collecting indices, using a representation safe even across zero and at signed limits. No fixed limit on the number of reductions or iterations.
- Fold over Keep values. Sum starts at zero. Color max starts at black. Empty floating extrema are missing. Any starts false and all true. First and last retain a hit flag and default. For a tuple extremum compare the first component and retain the entire first winning tuple on ties. Preserve order for guards and payloads.
- Tables are tabulations. Table sums project the scan including its seed. Enforce the source restrictions on pixel dependence, skipped entries and reductions. Indexing a signal uses its fixture coordinate. `around` folds signed offsets, skipping absent neighbors even if unused. Extended reads clamp. Mirrored reads reflect without repeating endpoints, with a singleton mapping to itself.
- Directional signal scans use a zero seed, step `a × decay + contribution` and observe the state **after** each step. Reset at fixture boundaries. Enforce the declared contribution and uniformity restrictions. No cross-frame state.
- `integral` evaluates the bound parameter's time primitive relative to its clip origin. Do not replace it by the current sampled value times age. Treat curve, mark, audio, font, image and gradient queries as typed immutable resource observations.

A minimal proof obligation for each surface form is preservation of type and observation under the elaboration above. Verify the syntax-to-IR map with hand-computed examples separately from compiled-vs-reference execution. Both evaluators consume the same elaboration.
