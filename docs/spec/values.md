# Values and observations

A real algebraic identity may change intermediate binary32 rounding and overflow. A number that the author explicitly made missing and a calculation outside its mathematical domain still have defined consequences.

## Domains

```text
I     = signed residues modulo 2^32
B     = {false, true}
N     = Missing | Present(r)       r ∈ ℝ
RGB   = N × N × N
Opt A = Skip | Keep(A)
Time  = integers in [0, 2^32) in microseconds
```

Use u32 microseconds for show time and duration, checked addition, frame numbers rounded to nearest with ties up, and integer conversion between frame boundaries and time. Report an authored duration outside the clock range. Canonical document durations can retain nanoseconds on the host. Delay conversion until constructing the observation domain. Never round an arbitrary render query to an authored frame. Only `frame` and `frame_rate` expose that rate to a script. Dithering and physical transport latches are separate observations.

An IR float constant denotes the exact value of its parsed finite binary32 literal. Ordinary real arithmetic denotes a partial function on real inputs. For a strict primitive f, lift it to N by
```text
f↑(Present x₁, …, Present xₙ) = Present(f(x₁,…,xₙ))   when defined
f↑(…)                          = Missing                 otherwise
```
For example division by zero and square root of a negative number are missing. Lift arithmetic to colors component by component. No implicit clamping. Comparisons involving missing numbers are false except inequality, which is true. `is_present` and `is_nan` inspect presence. `value_or` replaces only missing components. HSV uses hue only at nonzero chroma. A false sample guard produces black, a failed reduction guard produces Skip, and a missing numeric contribution is still Keep(Missing). None of these are interchangeable.

An ordinary numeric or color minimum or maximum is strict in each component, including in reductions. A gradient with stops sampled at a missing coordinate yields three missing components. An empty gradient yields black. An unreached wipe can explicitly skip the mark in its reduction, so other pulses remain visible. The [lighting composition rule](shows.md) applies at the boundaries between independent lights.

Integer arithmetic wraps. With integer operands `//` floors and `%` is its matching remainder. Both give zero on a zero divisor. MIN divided by −1 wraps. `/` means real division. An implicit conversion to integer floors a proved present value. Explicit `int` truncates toward zero, saturates at endpoints and maps missing to zero. For indexing a collection, floor, take zero on missing and clamp. Empty collections give the type default. Out-of-fixture signal reads instead give black.

## Equality and realization

Equate expressions by their mathematical meaning for **every legal environment**, including presence, order, domains, and binder scope. Never union e-classes by numeric tolerance. For example `x * 0 = 0` requires present x, `x / x = 1` additionally requires nonzero x, and `sqrt(x) < a` requires sign premises before comparison against `a²`. Preserve the definedness of each side. Reassociation cannot cross a conversion, ordered reduction with specified winner, random hash, or domain guard by assumption.

The player stores binary32. Project a nonfinite machine result to missing if it survives to observation. A rewrite like `(x * k) / k = x` for present nonzero k can avoid overflow even when the unoptimized binary32 evaluation would have produced missing. The arithmetic overflow alone does not invalidate the identity. Underflow and rounding never justify unsafe indices, unbounded storage, invalid jumps or changes to event order. Use checked machine extents even when a real bound was established earlier. Keep the evaluation order of bit-sensitive inputs such as random keys unless equal binary32 inputs are proved. For comparisons and discrete conversions exercise threshold cases in the oracle suite. Inspect differences under [acceptance](acceptance.md). The executable reference evaluates terms directly and has finite precision too.

## Determinism

Script `sin`, `cos` and `tan` use the workspace's pinned micromath binary32 approximations. Both the evaluator and the machine call the same primitives. The operation order matters when a shader rotates a noise field, hashes the fractional part of a scaled sine or compares a wave with a sharp cutoff. For magnitudes at least 65,536 radians, reduce the argument modulo binary32 `TAU` first to keep the approximation in range. A nonfinite tangent gives missing.

For `rand(x)` turn the binary32 bits into an unsigned word, xor the word with itself shifted right 16, multiply modulo 2³² by `85ebca6b` (hex), xor right 13, multiply by `c2b2ae35` (hex), xor right 16. Return the high 24 bits divided by 2²⁴. A missing argument gives missing. For two keys use `rand(rand(seed) * 1024 + key)` with binary32 operations in the stated order. Fold additional keys left with that binary operation. Preserve signed zero in seed bits. No mutable generator or call-order dependence.

Text contains at most 64 characters. Colors, fonts, images, marks, curves, gradients and finite parameter arrays obey the [authoring reference](../effect_language.md) and [builtin catalog](../effect_builtins.md). Define each primitive ID, overload, observation dependencies and meaning once in Rust. Surface aliases and sugar elaborate to those IDs. Generate the catalog from the Rust declarations with `pnpm generate:builtins`. Keep direct examples for primitives even when both evaluators share the primitive library.
