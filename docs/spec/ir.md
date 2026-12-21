# A single program language

A show is a closed typed expression over a declared observation interface. A graph is how sharing is represented. The IR lives in `donder-ir`. The Rust ADTs, smart constructors and exhaustive evaluator are the executable specification. Use separate sorts for typed identifiers, terms, binders, domains, resources and observable event identities. Keep the arena immutable once built. Internal indices are local to one owner.

## Abstract syntax

```text
D      ::= range(lo,hi) | product(D,D) | target(g) | fixture(g) | queries
A,B    ::= Unit | Bool | Int | Float | Color | Text | Resource(k) | Enum(k)
         | A₁ × … × Aₙ | A → B | Field(D,A) | Opt(A) | Clip | Show
Array(A,n) = Field(range(0,n), A)
Signal(A)  = Field(product(queries,layoutPixels), A)
e      ::= x | literal | observe(k) | prim(k,e*) | if(e,e,e)
         | tuple(e*) | proj(i,e) | λ(x:A).e | app(e,e) | let x=e in e
         | tabulate(D,x.e) | at(e,i) | fold(D,z,(a,i).e) | scan(D,z,(a,i).e)
         | skip(A) | keep(e) | caseOpt(e,empty,x.body)
         | clip(identity,target,clock,signal) | layer(enabled,clips)
         | mix(signals) | show(output, retained, routes, transitions)
```

Use the same indexed family for finite arrays, fields and signals. An observation domain need not be enumerable. Only finite ordered domains support iteration, allocation and scans. The dependent bounds of D may mention outer variables. `layoutPixels` has stable logical fixture coordinates. Specialize the legal indices at the read site. A signal over an individual target uses its restricted coordinates. `observe` covers the current query, spatial information, bound resource data and explicit automation or live observations. A definition is an open term under its declared parameters, ordered signal arguments and observation signature. A program contains definitions shared by ID and one root. Keep addresses of dormant events and individual clips required by UI sampling, even when code is shared.

No project paths, syntax locations, e-classes, instruction choices, register numbers, execution stages, storage offsets, VM limits or backend handles occur in these types. Source attribution belongs to a separate relation from occurrences to source ranges. Typed project IDs resolve to local logical identities during construction. Geometry carries original coordinates and membership.

## Static and dynamic judgments

`Γ ⊢ e : A` requires all subterms to check under their lexical binders. `⟦e⟧ρ,q` uses an environment ρ conforming to Γ and a legal observation q. Substitution is capture avoiding. The equations below give construction premises and results. In each row, arguments on the right are their denotations in that environment.

| Term | Premises and result type | Observation |
| --- | --- | --- |
| x, literal, observe(k) | lookup in Γ, literal type, observation signature | bound value, literal, q[k] |
| prim(k,args) | arguments match one primitive signature | [primitive semantics](values.md) |
| if(b,t,f) | b Bool and both branches A, result A | evaluate the selected branch only |
| tuple, proj | product of component types, projection in range | pointwise product, selected component |
| λ(x:A).b | Γ,x:A ⊢ b:B, result A→B | v ↦ ⟦b⟧ρ[x↦v],q |
| app(f,a) | f:A→B and a:A, result B | apply f to a |
| let x=a in b | a:A and Γ,x:A ⊢ b:B | ⟦b⟧ρ[x↦a],q |
| tabulate(D,i.b) | Γ,i:D ⊢ b:A, result Field(D,A) | i ↦ ⟦b⟧ρ[i↦i],q |
| at(f,j) | f:Field(D,A), j in D, result A | f(j) |
| fold(D,z,step) | D finite ordered, z:A, A first-order, step:A×D→A | final state of the recurrence below |
| scan(D,z,step) | as fold, result Field(0..n+1,A) | field of states including seed |
| skip, keep, caseOpt | empty:A, x:B ⊢ body:A, scrutinee Opt(B) | select empty for Skip or body[x↦v] for Keep(v) |
| clip, layer, mix, show | [show rules](shows.md) | observe in time, layout and event history |

For D = (i₀,…,iₙ₋₁) let a₀=z and aⱼ₊₁=step(aⱼ,iⱼ). A fold returns aₙ. Fold and scan state must be first-order. No function can occur in the state, including inside products, fields, optional values or enumeration payloads. Higher-order helpers may compute a step or a seed when their result is first-order. The query context of user helpers comes from the invocation. Make it an explicit argument when lifting an open function. Functions are statically resolved, first-class during elaboration and rewriting, acyclic and erased before execution. No recursive bindings or runtime closures. A binding identifies a value. It imposes no evaluation count.

## Rust representation and obligations

Publish one reusable node functor `Term<C>` with typed payloads and ordered child references C. Use it with `ExprId` in a checked arena and with `egg::Id` inside the compiler through a local wrapper. Define child iteration and mapping once. Never mirror the operator list into a second enum. Signatures and domain witnesses belong to the checked constructors. Expose interned literals by value semantics so a hash collision cannot make two distinct values equal.

Use lexical binder IDs unique within the program, alpha-freshen imports, and never merge distinct free variables by spelling. Rewrites introducing a binder allocate a fresh ID and perform scoped substitution. Permit shared closed terms across scopes. For open terms include binder identity and admissible environment in matching. Reuse a definition across calls. Keep distinct call environments, clips and captures.

`Builder` constructs typed definitions and programs or returns a typed construction error. Readers traverse immutable views by ID. No raw constructors that admit malformed programs. The dev-only `donder-reference` reads only this representation and shared values. It directly applies the rows above, streams folds and computes only demanded coordinates. It must work with the compiler, egg, machine and runtime absent.
