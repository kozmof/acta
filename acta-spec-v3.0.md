# Acta — Specification v3.0

## Philosophy

Acta is an opinionated reasoning engine that **externalizes reasoning into explicit, typed acta** — singular *actum*: one recorded act of reasoning. The project is named for the record itself: a session's history is its acta.

Instead of treating reasoning as one opaque process:

```text
input
  ↓
think
  ↓
output
```

Acta models reasoning as a sequence of observable transformations:

```text
input
  ↓
actum
  ↓
actum
  ↓
actum
  ↓
output
```

Each actum produces a typed artifact that can be inspected, replayed, branched, aggregated, or evaluated.

---

## Core Principle

Reasoning itself is transient. Acta are persistent.

The system never relies on preserving hidden reasoning. It persists the structured artifacts generated during reasoning, and **derives everything else from them**.

---

## Terminology

Four nouns with different lifetimes, related like type / function / call record / return value:

| Term | What it is | Cardinality |
|---|---|---|
| **BlockType** | a name in the fixed vocabulary (`Claim`, `Critique`, …) with its contract: precondition, payload fiber `A_b`, Commutes flag | exactly 11, static |
| **Block** | the executable proposer for one BlockType: `propose_b = validate_b ∘ parse ∘ llm ∘ serialize ∘ render_b`, of shape `(Projection, TracePrefix) → M(A_b)`; the engine derives `step_b` by committing via `apply` | 11 implementations, versioned |
| **Actum** | the immutable envelope recording one execution: `id`, `parent`, derived `references`, metadata, execution status. Plural **acta** — the project's namesake | unbounded, grows per session |
| **Artifact** | the typed payload inside a successful actum: one fiber of `Σ b . A_b` | one per successful actum |

Pipelines are *written* in BlockTypes, *executed* as Blocks, and leave behind Acta containing Artifacts. Where earlier sections say "block" for the vocabulary entry, read BlockType.

Two notes on words:

* **"Record" is used only as a shape word** — a product of named fields, the shape of each fiber `A_b` and of the Projection — never as the name of an object. The produced payload is the *Artifact*; the log entry is the *Actum*. (Audited alternatives for Artifact: *Record* collides with both of the above; *Event* maps to the Actum in event-sourcing vocabulary, not the payload; *Move* is the accurate game-theoretic gloss but would cost the artifact-first banner.)
* **Informal gloss**: an artifact is a *reasoning move* — the typed unit a producer proposes at a position, which the engine checks and commits. The game register (positions, game record, legal moves, variations) is a faithful reading of the formalism and may be used in documentation; the formal names stay Artifact / Trace / validate / branches.

---

## Formal Model

The entire design follows from one signature choice.

Naive reasoning is an endofunction on a space of reasoning contexts:

```text
r : S → S
```

Iterating `r` destroys history: the intermediate contexts are consumed by composition, and only the final one survives. This is the hidden-reasoning model.

Acta splits the step into two primitives with different characters:

```text
propose_b : (S, TracePrefix) → M(A_b) -- effectful, stochastic; trace access is read-only
apply     : S × A → S         -- pure, total: the engine commits its effect

step_b(s, t) = ((apply(s, a), t · a), a)  where a ← propose_b(s, t)     -- DERIVED, not primitive
```

where:

* `S` — the **projection type**; the symbols `S`, `s₀`, `sₖ` denote projections throughout
* `TracePrefix` — the addressed parent-path trace available read-only to rendering
* `P = (S, TracePrefix)` — the full position supplied to a proposer
* `A` — an artifact (an actum record)
* `M` — the effect of execution (LLM sampling, tool IO); a proposal is a *distribution* over artifacts, and a session records one sample from it

Producers *propose artifacts*; only the engine *commits projections*, and it commits exclusively through `apply`. This is event sourcing's **decide/evolve** split (`decide : State → [Event]`, `evolve : State × Event → State`, in that literature's vocabulary) with a stochastic decide — and it is the proposal-distribution/checker division of labor stated as a signature: the LLM proposes into a rule-shaped slot, the engine adjudicates and commits.

The product `S × A` survives only as the **derived** step's output — the package the unfold/Writer formalism below wants — where its components are coupled by construction (`s' = apply(s, a)`, always). As a primitive it would be too big: it admits pairs whose projection disagrees with its own artifact, exactly the values the fold law forbids.

**Terminology.** What transition-system and operational-semantics literature calls the *state* (`s →ᵃ s'`) is, in Acta, the **projection** (see Projection): a lossy, derived image of the trace, rebuilt from the log and never edited directly. This spec uses the literature's notation but not its noun.

Each step returns a pair with two different destinies:

* the **projection** flows *forward* — it is the input to the next step, and it is transient
* the **artifact** is emitted *sideways* — it is appended to a persistent log and never mutated

### The fold law

The projection is not stored; it is **defined** as a fold over the effective trace. At a position, normalize its parent path by omitting any ancestor named by a later actum's `supersedes`; the superseding actum itself remains in order. The original actum remains immutable and still projects normally at positions before the revision. Encountering a superseding actum therefore requires refolding the normalized prefix; local incremental `apply_actum` is valid only for non-superseding appends:

```text
projection = fold(apply, s₀, effective(trace))
```

where `apply : S × A → S` reproduces each artifact's effect (defined normatively per block in the Projection section — the schema of `S` is exactly what `apply` maintains). Consequences:

* Any intermediate projection `sₖ` is addressable as `fold` of `effective([a₁ … aₖ])`.
* The trace is a sufficient statistic for the projection; the projection is a lossy compression of history. This is why Acta persists the trace and treats the projection as a disposable, reconstructible cache.
* Because `apply` is the **sole projection constructor**, the fold law holds *by construction* for the engine — no code path can produce a projection except by applying artifacts. The CI check (Invariant 1) remains, but its job narrows: guarding persisted data against corruption and foreign writers, not policing the engine's own discipline. Divergence now means storage damage or an out-of-band writer, not a design leak.
* The signature is also the escape from bounded context: `S` is finite (a model's context is limited, so a deterministic endofunction on it must eventually reach a fixed point or cycle), but the trace grows unboundedly outside it. Long-running reasoning is not "a big S" — it is a small `S` plus an unbounded, addressable trace, with any part of history re-materializable on demand.

### Closure

Closure is stated over the *derived* step. `step_b : P → M(P × A_b)`; a pipeline of steps composes to `P → M(P × [A])` — the same shape, with artifacts accumulated. Therefore:

* a **block's step** is a step
* a **pipeline** of blocks is a step
* a **session** is a step

Composition is closed at every scale. Sub-pipelines can be nested, reused, replicated, and packaged as if they were single blocks. (`propose` alone is not closed under composition — proposals don't chain without `apply` in between; the derived step is precisely the unit that composes.)

### The string boundary

The underlying primitive is untyped and unchanged by Acta:

```text
llm : str → M(str)
```

The LLM never sees a `Claim` or a `Test`; it sees strings. Blocks are typed because the engine enforces a protocol at the string boundary — the same way typed functions sit on an untyped CPU, or JSON sits on raw bytes. An LLM-backed block's `propose` is the composition:

```text
propose_b = validate_b ∘ parse ∘ llm ∘ serialize ∘ render_b     -- : (Projection, TracePrefix) → M(A_b)

render_b    : Projection × TracePrefix → Context -- selection and dereferencing: WHAT the block sees
serialize   : Context → str             -- formatting: HOW it is laid out (shared, per model)
parse       : str → Raw | reject                          -- string → structure (shared)
validate_b  : Raw × Context × Projection → A_b | reject   -- contract check (per block)

encode = serialize ∘ render             -- : Projection × TracePrefix × BlockType → str
decode = validate ∘ parse               -- : str → A | reject
```

`validate_b` takes more than the raw output because two of its checks reach outside it: **ref closure** needs the context (`refs(a) ⊆ ids(context.material)`) and **ref integrity** needs the projection (the target exists, has BlockType `T`, is in `active`). It remains pure, with wider inputs; in the composition above it closes over the same `(projection, context)` that produced the call.

The symmetry is deliberate: on each side, one stage is **structural** (`render_b`/`validate_b` — per block, carrying reasoning semantics) and one is **syntactic** (`serialize`/`parse` — largely shared across blocks, carrying model-specific formatting). Because the vocabulary is fixed, the entire boundary is a finite inventory: eleven renderers, eleven validators, and (typically) one shared `serialize` and `parse`.

Consequences of the split:

* **Model portability** — `render_b` encodes what a block needs to see, which survives a model swap; `serialize` encodes how a particular model likes its prompts, which does not. Migrating models retunes one shared stage; the eleven selection policies carry over.
* **Separate optimization loops** — `render_b` is evolved against slow downstream signals (survival under critique, branch outcomes); `serialize` against a fast local one (parse and validation success rate at `decode`).
* **Stage-level regression localization** — trace diffing can attribute a behavioral change not just to a step but to a stage: different content seen, or same content dressed differently.

A `decode` rejection fails the actum (recorded, not erased) and may trigger a bounded retry; it never silently coerces malformed output into an artifact.

---

## Opinionated Blocks

Acta provides a fixed vocabulary of reasoning blocks. Users compose pipelines from these blocks but do not define arbitrary block schemas. This keeps every reasoning trace comparable across projects.

| Block | Consumes | Produces | Commutes | Purpose |
|---|---|---|---|---|
| `Thought` | any context | free-form reasoning note | yes | open exploration of the current projection |
| `Hypothesis` | Thought(s) | a candidate explanation | yes | proposes; must be testable |
| `Claim` | Thought / Evidence | a falsifiable statement | no | asserts; must state what would refute it |
| `Assumption` | any context | an explicitly held premise | yes | makes a dependency visible |
| `Critique` | a specific Claim / Assumption / Hypothesis | an objection referencing its target | no | attacks a specific prior actum |
| `CounterExample` | a specific Claim / Hypothesis | a concrete refuting case | no | falsifies a specific prior actum |
| `Test` | a Claim / Hypothesis | a pass condition + procedure | no | defines how to check |
| `Evidence` | a Test / tool result | an observation with provenance | **yes** | records what was found |
| `Decision` | Thought / Claims / Hypotheses / Evidence / Critiques | a committed choice + rationale | **no** | resolves; acts as a synchronization barrier |
| `Aggregate` | a **list** of sibling artifacts | one artifact | no | joins replicas (see Fan-out) |
| `Output` | Decision(s) | the final deliverable | no | terminal deliverable (does not implicitly halt) |

Contract rules:

* Each block declares what it consumes and produces; a pipeline is valid only if these types compose (see Pipeline).
* `Critique`, `CounterExample`, and `Test` **must reference** the actum they target.
* The **Commutes** flag declares whether two acta of this type, produced independently, can be merged order-insensitively. `Evidence` from independent sources commutes (merge = union). `Decision` never commutes (merge = conflict). The executor uses this flag for parallelization and merge (see Merging).

Tool invocations (search, code execution, retrieval) are **not blocks**. A block may call tools during execution; the tool's result enters the system only as part of that block's artifact (typically `Evidence`), with provenance recorded.

**Blocks are the standard producers of artifacts, not the only ones.** Every producer has the same shape — `propose_b : (Projection, TracePrefix) → M(A_b)` — and none outputs a projection. LLM-backed blocks are one producer family; a human intervention is a human-valued `propose` (a human-authored `Critique` is a `Critique`), folded by the same `apply` case; other proposers (other models, deterministic checkers) are admissible the same way. Producer identity is recorded in envelope metadata and is evaluation-relevant.

Future versions may extend this vocabulary, but extensions are additions to the fixed set by specification revision, never by user declaration. The fixedness is load-bearing: it is what keeps the `apply` table total, the boundary inventory finite, the artifact sum closed, and traces comparable across projects.

---

## Actum

Every block execution produces one actum — an immutable record:

```rust
Actum {
    id            // content-addressed hash
    block         // BlockType — DERIVED and denormalized; integrity verification requires it to equal tag(artifact)
    parent        // id of the position this actum extends (fold flow;
                  // exactly one — an Aggregate's parent is the pre-fan-out node)
    references    // DERIVED: union of all ActIds in the artifact payload,
                  // denormalized for graph queries. Typed, role-carrying
                  // references live in the payload (see Artifact Schemas)
    input_hash    // hash of (block, input projection, rendered-context digest, stage versions, typed variation digest) — the memoization key
    artifact      // the typed payload: one fiber of Σ b . A_b
                  // (absent when execution = failure)
    supersedes    // optional id of an actum this one revises
    metadata      // producer identity (llm | human | tool | engine | injected | mock); typed input-identity kind + variation digest; model + sampling
                  // parameters (llm stage); selection policy version + token
                  // budget (render stage); template version (serialize stage);
                  // parse/validate versions (decode stage); raw rejected string
                  // on failure; tool calls + pinned results; cost; latency
    timestamp
    execution     // success | failure (failures are recorded, not erased)
}
```

Rules:

* Acta are **immutable**. Revision is expressed by a *new* actum whose `supersedes` field points at the old one; the old actum remains in the trace.
* The DAG has **two kinds of edges with different semantics**:
  * **Parent edges** carry **fold flow**: "this actum extends that position," and along these edges the fold is computed. Every actum has exactly one parent, so the parents of any node form a *path* back to `s₀` — the fold is always over a totally ordered sequence, and no order-ambiguity arises even at joins.
  * **Reference edges** carry provenance: "this `Critique` attacks that `Claim`," "this `Aggregate` consumed those five siblings." Referenced content reaches a block through rendering, never through the fold.
* Causal structure is explicit, so questions like "which claims survived critique?" are graph queries.
* The artifact must be **self-contained**: it carries enough information for `apply` to reproduce its effect without re-running the block. Anything needed for replay, branching, or evaluation lives in the artifact; anything that is merely working context may live in the projection.
* An artifact serves **two consumers with different needs**: `apply` reads its ids and structural effects; downstream `render` reads its content. A schema must satisfy both — an artifact that satisfies `apply` but has lost the prose `render` needs downstream is a schema bug.

---

## Artifact Schemas (normative)

Artifact is the **dependent sum over the BlockType vocabulary**:

```text
Artifact  ≅  Σ (b : BlockType) . A_b
```

An artifact is a pair — a tag from the vocabulary plus a payload whose type is the fiber `A_b` at that tag.

### What "fiber" means

**Fiber = variant = `A_b`** — one thing, three vantage points. The word comes from the bundle picture: lay the BlockTypes out as a base line of index points; over each point sits its payload type; the whole stack is `Artifact`, and the *fiber over `b`* is the single column above it — the preimage `tag⁻¹(b)`, isomorphic to `A_b`:

```text
        A_Thought      A_Claim          A_Critique          ⋯    A_Output
        ┌────────┐   ┌────────────┐   ┌────────────────┐       ┌────────────┐
        │ text   │   │ statement  │   │ target         │       │ deliverable│   ← the FIBERS
        │        │   │ refuted_by │   │ objection      │       │ grounds    │     (one column each)
        └────┬───┘   └─────┬──────┘   │ severity       │       └─────┬──────┘
             │             │          └───────┬────────┘             │
             ┆             ┆                  ┆              tag ↓   ┆
    ─────────●─────────────●──────────────────●───────── ⋯ ─────────●─────────
          Thought        Claim             Critique               Output
                              BlockType — the index (base)

    Artifact  =  everything above the line, all eleven columns together
```

Three equivalent presentations of the same data, used interchangeably in this spec:

1. **A family of definitions** — `A : BlockType → Type`, eleven standalone record types (how "The eleven fibers" below is written).
2. **One total type with a projection** — `Artifact = Σ b . A_b`, a value being a pair like `(Claim, {statement: …, refuted_by: …})`, with `tag : Artifact → BlockType`. The fiber over `b` is the slice of `Artifact` whose tag is `b`.
3. **The Rust enum** — each variant is a fiber; the discriminant is `tag`.

For a finite, closed index the dependent sum **coincides with the plain tagged union** `A_Thought + … + A_Output`; the Σ form earns its keep exactly where fields *correlate through the tag* — `Aggregate`'s inner `result : A_b` matching its `siblings : [ActId⟨b⟩]`, and typed references `ActId⟨T⟩` throughout. That dependent residue is precisely what a host compiler cannot enforce statically, so the enforcement splits: **plain-sum structure → compiler; dependent structure → `validate_b` runtime checks** (referential integrity, ref closure, tag matching). Producers are typed into their fibers (`propose_b : (Projection, TracePrefix) → M(A_b)`; a `Critique` block cannot emit a `Decision` payload, by type), `validate_b` lands in its fiber, and `apply` dispatches on the tag. The word "fiber" is preferred over "variant" because it keeps the *index* in view: `render_b`, `validate_b`, the `apply` case, and the audit table are all assigned column by column over the same eleven points.

Failed executions live **outside the sum**: there is deliberately no `Rejected` variant — a failed actum has no artifact, the fold skips it, the scheduler reacts to it, and `apply` stays total over actual artifacts. Dually, the boundary implementations form the **product** `Π (b : BlockType) . (renderer_b, validator_b)`: for every variant the sum admits, the product must supply a handler — the completeness obligation that vocabulary fixedness makes finite.

### Definition of a fiber

**`A_b` is the minimal record type satisfying all of its consumers' contracts.** Four consumers contribute fields:

1. **`apply`** — whatever the transition table's case for `b` reads must be a field ("Decision closes the claims it resolves" forces `resolves`).
2. **downstream `render`** — whatever later renderers dereference must be a field (a `Decision` renderer reads critiques' `objection`).
3. **`validate_b`** — the block's prose obligations, made checkable ("must state what would refute it" becomes `refuted_by`, required non-empty).
4. **evaluation** — fields that metrics read from the trace (`Aggregate.distribution`).

Minimality is the other half: **no field without a consumer.** A field none of the four reads is dead weight and a place for hidden information to accumulate.

### Field grammar (meta-schema — every fiber conforms)

**This is not the definition of any `A_b`.** It is a grammar the concrete fibers are *shown to inhabit*: a classification of the kinds of fields a fiber may contain, where `*` reads "zero or more fields of this kind":

```text
every A_b conforms to:
        { refs    : (name : ActId⟨T⟩)*     -- typed references; T constrains the target's BlockType
          control : (name : FiniteEnum)*    -- severity, route, strategy — machine-dispatched
          content : (name : str)* }         -- statement, objection, rationale — LLM-judged
```

Two readings to avoid: the layers are **tags on flat fields, not containers** — `A_Critique` is `{target, objection, severity}`, not `{refs: […], control: […], content: […]}` (think column types in a database schema, not a struct layout); and the fibers are not "turned into" this shape — they remain the definitions, and Appendix A's **Layer column is the conformance proof**, assigning every concrete field to exactly one kind (with `Aggregate.result` and `distribution` as the two flagged exceptions).

The layers exist because each kind has a different checker and different permitted consumers: `refs` get referential-integrity and ref-closure validation (the id exists; its actum has BlockType `T`; it appears in the context's exhibits); `control` gets exact enum parsing, and **only control fields may be read by the scheduler**; `content` gets only presence checks — its *quality* is judged by later blocks (`Critique`, `Test`), never by `validate`. Structure at the skeleton, prose at the leaves: the engine checks everything mechanical and delegates everything semantic to the reasoning process itself. Normatively, the grammar is the design checklist for any new field: *which layer?* mechanically determines its validate rule and consumers; a field fitting no layer must be flagged as a deliberate exception.

The implementation payoff of conformance: the layer-dispatched machinery — integrity + closure checks, enum parsing, presence checks, the scheduler discipline — is written once **per layer**, not once per fiber; three checkers cover all thirty-one fields.

### The eleven fibers

```rust
Artifact =
  | Thought        { text }
  | Hypothesis     { explanation, predicts }                  // predicts: the observation that would confirm/refute it
  | Claim          { statement, refuted_by }                  // refuted_by: falsifiability, made a field
  | Assumption     { premise, scope }                         // scope: what depends on it
  | Critique       { target: ActId⟨Claim ∨ Assumption ∨ Hypothesis⟩,
                     objection,
                     severity: Weakening | Fatal }            // Fatal is the scheduler's backtrack signal
  | CounterExample { target: ActId⟨Claim ∨ Hypothesis⟩,
                     case: { instance, contradiction } }       // a concrete instance and how it refutes the target
  | Test           { target: ActId⟨Claim ∨ Hypothesis⟩,
                     procedure, pass_condition }
  | Evidence       { test: ActId⟨Test⟩, observation,
                     source: [ToolCallId | URL | Dataset],
                     outcome: Pass | Fail | Inconclusive }    // the verdict — what the scheduler and apply dispatch on
  | Decision       { question, choice, rationale,
                     resolves: [ActId⟨Claim ∨ Hypothesis⟩],   // the targets it closes — apply needs these ids
                     route: Continue | GoTo(ActId) | Halt }   // GoTo target must be an ancestor on the parent path
  | Aggregate      = Σ (b : BlockType) .
                     { strategy, result: A_b,                 // the one recursive fiber; apply delegates to result
                       siblings: [ActId⟨b⟩],                  // constrained to the replicated type b
                       distribution: siblings → OutcomeClass }// per-sibling equivalence class → agreement rate derivable
  | Output         { deliverable, grounds: [ActId⟨Decision⟩] }
```

Notes on the corrections this version bakes in:

* **`Evidence.outcome`** is a control-layer field: the verdict of comparing `observation` to the test's `pass_condition`. Without it, "a failed `Test`" was undetectable — the scheduler cannot dispatch on prose.
* **Hypothesis lifecycle is closed**: a hypothesis can now be critiqued, refuted by counterexample, and resolved by a decision — previously it entered `active.hypotheses` and could never leave.
* **`Aggregate` delegation**: `apply(s, Aggregate{result}) = apply(s, result)` — applied as if tagged with the inner `b` — plus recording the aggregation. A vote over `Decision` draws thereby commits a choice, closes targets, and routes, which a plain `result : str` could not do. This retroactively grounds the v2.1 rule "aggregate applies only its own artifact": its own artifact *contains* a first-class inner artifact.
* **`GoTo(ActId)`** is restricted to ancestors on the parent path (backtracking). A jump into another branch would be a merge smuggled past merge semantics.
* **`Assumption` is deliberately non-dischargeable**: it can be refuted (Fatal critique) but no block positively closes it — assumptions persist as standing premises for the session. This is a decision, not an omission; if practice demands discharge, the fix is widening `Decision.resolves`, recorded here so it is changed knowingly.
* The three-layer grammar predicted these shapes: every new field the *scheduler* dispatches on (`outcome`, like `severity` and `route`) landed in the control layer as an enum. The scheduler never reads prose.

### Coupled-triple rule

`A_b`, the `apply` case for `b`, and `validate_b` form a **coupled triple** — they change together, never separately. The normative format for each fiber is a field-by-field audit table: *field / layer / who consumes it / validate rule / apply effect*. "Is this schema right?" is then mechanical: every field has a consumer; every consumer's need has a field. The full tables are **Appendix A**; the fibers above plus the transition table determine their contents, and the appendix is derived — if it ever disagrees with the fibers or the `apply` table, the appendix is wrong.

### Role taxonomy

The eleven fibers fall into five dialogical roles — useful for reading pipelines at a glance and for evaluation grouping:

| Role | Fibers | Character |
|---|---|---|
| **Generative** | `Thought`, `Hypothesis` | open the space: explore, conjecture; commute; low validation burden |
| **Committing** | `Claim`, `Assumption` | put something on the table that later moves can target; enter `active` sets |
| **Adversarial** | `Critique`, `CounterExample` | attack a specific prior commitment; mandatory typed target; drive statuses toward `contested`/`refuted` |
| **Empirical** | `Test`, `Evidence` | define and report checks; the tool-facing pair; `Evidence.outcome` is the scheduler's empirical signal |
| **Resolving** | `Decision`, `Aggregate`, `Output` | close and commit: end deliberation, join replicas, deliver; never commute; synchronization barriers |

Reading a pipeline as roles makes its epistemic shape visible: *generate → commit → attack → check → resolve* is the full critical loop; a pipeline with no adversarial or empirical role is pure generation and should be trusted accordingly (a fact evaluation can exploit across projects).

### Target lifecycles

Committing artifacts create lifecycle targets; adversarial, empirical, and resolving artifacts move them through statuses. The machines, with artifacts as transition labels:

```text
Claim / Hypothesis:
  active ──Critique(Weakening)──► contested
  active | contested ──CounterExample | Critique(Fatal)──► closed.refuted
  active | contested ──Decision.resolves──► closed.resolved

Assumption:
  active ──Critique(Weakening)──► contested
  active | contested ──Critique(Fatal)──► closed.refuted
  (no positive discharge — deliberate; see Open Questions)

Test:
  pending ──Evidence(Pass)──► passed
  pending ──Evidence(Fail)──► closed.failed_tests   (backtrack trigger)
  pending ──Evidence(Inconclusive)──► pending        (marked; actum committed, pipeline position repeats)
```

This is a consistency cross-check, not new mechanism: **the `apply` table is exactly the union of these labeled transition systems** — every arrow above is an `apply` row, and every status is a projection field. If a future fiber change adds an arrow with no `apply` row (or vice versa), one of the two is wrong.

### Producer profile

Fibers differ in who typically proposes them — recorded per actum in metadata, but worth stating as expectations:

| Fiber | Typical producer | Note |
|---|---|---|
| `Thought`, `Hypothesis`, `Claim`, `Critique`, `Decision` | LLM | the core sampled moves |
| `Assumption`, `Critique` | LLM or human | the natural human-injection points |
| `Test` | LLM (procedure design) | may be authored once and reused |
| `Evidence` | tool-backed | observation from pinned tool results; `outcome` may be machine-computed when `pass_condition` is executable |
| `Aggregate` (`vote`/`rank`/`union`) | **engine — deterministic** | no LLM call: counting, argmax, union are computed; `propose` here is a pure function, `M` degenerate |
| `Aggregate` (`synthesize`) | LLM | a genuine reasoning actum |
| `Output` | LLM | assembled from `grounds` |
| any fiber (**injected**) | **pipeline author — deterministic** | the skip-LLM producer: a precomputed artifact supplied by the pipeline, folded with **no model call**. Decoded and validated on the same path as a proposal, so it still satisfies the block's precondition and `validate_b`; only the content source differs. Producer kind recorded as `Injected` |

The `Aggregate` and injected rows make a general point concrete: `propose_b : (Projection, TracePrefix) → M(A_b)` never promised an LLM — deterministic producers (engine-computed *or* pipeline-supplied) are just proposals whose distribution is a point mass, and they are the cheapest, most reliable moves in the system. Which producer runs a given node is a per-node choice, recorded in the actum's metadata.

---

## Session Model

A session is a rooted DAG of acta:

```rust
Session {
    goal
    apply_version     // pins the apply/fiber semantics this trace was written under
    root              // s₀ (the initial projection)
    acta       // DAG: parent edges (fold flow) + reference edges (provenance)
    branches          // named pointers: (name → actum id)
    frontier          // cursor position(s): where the scheduler executes next
    snapshots         // optional projection cache (see Projection)
}
```

The session contains no hidden reasoning. It stores generated artifacts, execution history, decisions, evidence, failed attempts, and outputs — everything else (including every intermediate projection) is derived.

A **branch** is not a copy; it is a named pointer to a position in the DAG, git-style. Acta are commits; checkout is a fold.

### Cursor and scheduler

There is no global "current projection." The engine always executes *at* a position — the **cursor** — and the projection it executes against is `project(cursor)` (see Projection). Any talk of "the current projection" is shorthand for `project(tip(current_branch))`.

**Chronology is not causality.** The projection at a position folds only that position's parent-path ancestors. An actum on another branch is never folded in merely for being recent — that would leak one branch's conclusions into another. (Git: HEAD's working tree comes from HEAD's ancestry, not from whichever branch was committed to last.)

Cursor movement is scheduler policy:

* **Append** (default) — the cursor stays at the branch tip; each new actum's parent is the previous tip. For a linear session this recovers the "latest actum" intuition exactly.
* **Backtrack** — a failed `Test` or fatal `Critique` moves the cursor to a prefix address (the position before the invalidated actum).
* **Branch** — a counterfactual or human fork sets the cursor to any addressed position and starts a new suffix.
* **Search** — not one cursor but a **frontier**: the top-k positions under a value function; the policy chooses which frontier node to expand next. Fan-out is the special case of n cursors created at once from one parent.

Cursor movement determines behavior, so it must be recoverable from the record: routing lives in `Decision` artifacts, branch tips in the session's named pointers, and each actum's `parent` field pins where it was executed. Given the trace, every projection *and* every cursor position the scheduler took can be reconstructed.

---

## Projection

The derived layer was historically called "state" — retired in v2.10 as this spec's only alias, because the name connotes a mutable, authoritative object, the opposite of what this is; the word survives only here, as a tombstone, and in the adjective *stateless*. Acta separates the notion into three layers with different lifetimes. Since the derived object is whatever `apply` constructs, defining `apply` (below) fixes its schema exactly.

```text
Trace  ──project──►  Projection  ──render──►  Context  ──serialize──►  str
(persistent)         (derived)                (ephemeral)              (the prompt)
        ▲                                                                 │
        └────── llm runs, decode = validate ∘ parse, actum emitted ◄─┘
```

### Layer 1 — Trace (persistent)

The actum DAG. The only authoritative, persistent representation of reasoning.

### Layer 2 — Projection (derived, canonical)

A **structured record**, not prose and not a token sequence — a read model over the DAG, in the event-sourcing sense:

```rust
Projection {
    goal
    active:  { claims, assumptions, hypotheses, evidence, decisions }
    closed:  { contested, refuted, resolved, superseded, failed_tests }
    tests:   { pending, passed, inconclusive }
    aggregations
    outputs, completable
    control: { pipeline_position, iteration_counters, route }
}
```

Properties:

* **Per position, by path fold.** For any position `v` in the DAG:

  ```text
  project(v) = fold(apply, s₀, effective(parent path from s₀ to v))
  ```

  Every position names a projection; there is no single global one. Since parent edges form a path, the fold is always over a totally ordered sequence.
* Projections are deterministic, replayable, diffable — and lossy: many traces project to the same record. That asymmetry is the design: the trace is a sufficient statistic for the projection; the projection is a compression of history. Persist the trace, derive the projection.
* **Replay-visible control fields are inside the fold.** Pipeline position, loop counters, and routing are derived from trace structure or set by recorded artifacts. Operational budget consumption is derived from all actum envelopes (including failures) by the scheduler and is not a Projection field.
* Implementations may **snapshot** projections every k acta as a cache to avoid refolding from `s₀`. Snapshots are an optimization only: any snapshot must be verifiable against `project` of its position, and the trace remains the source of truth.
* **All projection changes enter through artifacts — including human ones.** A human correction is injected as an actum (e.g., a human-authored `Critique` or `Assumption`), never as a direct edit. Direct edits silently break the fold law and invalidate every downstream address.

### The `apply` transition table (normative)

`apply : Projection × A → Projection` is a per-block pattern match. The projection schema is exactly the set of fields this table maintains.

| Actum | Effect on the projection |
|---|---|
| `Thought` | nothing structural (reaches later blocks via rendering, not via projection fields) |
| `Hypothesis` | insert into `active.hypotheses` |
| `Claim` | insert into `active.claims` |
| `Assumption` | insert into `active.assumptions` |
| `Critique` | `Weakening`: mark its target contested; `Fatal`: move it to `closed.refuted` |
| `CounterExample` | move the referenced target (claim or hypothesis) from `active` to `closed.refuted` |
| `Test` | register a pending test linked to its target |
| `Evidence` | insert into the evidence index, linked to its `Test`; on `outcome = Fail`, move that test to `closed.failed_tests` |
| `Decision` | commit the choice; close the targets in `resolves` (claims or hypotheses); set routing in `control` |
| `Aggregate` | delegate: `apply(s, result)` as if tagged with the inner `b`, then record the aggregation; its parent is the pre-fan-out node (see Fan-out) |
| `Output` | record the deliverable; mark session-completable |
| any with `supersedes` | effective-trace normalization omits the named ancestor before folding the replacement; old moves to `closed.superseded` |

### Layer 3 — Context (ephemeral)

The structured intermediate between the projection and the literal prompt (see The string boundary):

```text
render    : Projection × TracePrefix × BlockType → Context -- selection + trace dereference
serialize : Context → str                        -- formatting
```

A `Context` is not a token string; it is the selected material for one call. Its shape is normative:

```rust
Context {
    goal        : str                          // why this session exists
    move        : { block : BlockType,
                    instruction : str }        // the task of this move
    material    : [ Exhibit ]                  // the selected, dereferenced acta
    obligations : Schema(A_b)                  // expected output shape — DERIVED from move.block
}

Exhibit {
    id      : ActId                            // the id vocabulary of the move (see ref closure)
    block   : BlockType                        // what kind of thing this is
    content : str                              // the dereferenced serialized artifact (including its prose fields)
    role    : TargetCandidate | Background     // why it was selected (serialization ordering hint)
}
```

`serialize` turns this into the prompt (ordering, delimiters, examples, output framing). `obligations` is derived data — computable from `move.block` and the fiber definition — included so the producer sees its output contract; whether `render` populates it or `serialize` computes it is an implementation choice. (`Raw`, `parse`'s output, is deliberately *not* schematized: it is untyped structured data whose whole role is to be pre-validation.)

**Why a product where Artifact is a sum.** Context has essentially one consumer, `serialize` — and `serialize` is *shared* across all eleven blocks (the model-portability payoff). A single function can only consume a single shape, so Context has b-dependent **values** but a b-independent **shape**. Artifact's consumer (`apply`) dispatches on the tag; Context's consumer must not — if Context were a sum, `serialize` would fracture into eleven templates and the portability argument would collapse.

**Ref closure.** Half the fibers contain refs (`Critique.target`, `Decision.resolves`, …), so a proposal must emit `ActId`s — and its only source of legal ids is the context. The material therefore defines the **id vocabulary of the move**, and `validate_b` enforces:

```text
refs(a) ⊆ ids(context.material)
```

This is stronger than referential integrity alone: a hallucinated id fails closure even if it happens to collide with a real actum, and **render policy becomes the visibility scope of a move** — a block can only target what its renderer showed it. (Deterministic producers — engine-computed Aggregates — take their ids from the fan-out machinery directly; closure governs proposals that pass through a context, i.e., LLM and human ones.)

**Ancestor-only-references lemma.** A corollary of closure: proposed references can only reach **parent-path ancestors**. A proposal's refs come from its exhibits; exhibits come from `render` over the projection; the projection folds only parent-path ancestors — so a reference edge can never cross branches. The one exception is engine-provided: `Aggregate.siblings` points at cousins within its own fan-out family, which is local by construction. Consequence: ablation cones (see Ablation) are exactly a subtree plus at most its join — closed, local, computable.

* Selection ("which active claims does a `Critique` block see?") and compression are **render policy**; layout and phrasing are **serialize policy**. The bounded-context-window problem lives only in these stages: the projection stays within budget while the trace grows unboundedly outside it. Referenced acta (a Critique's target, an Aggregate's siblings) reach the block here: `render` dereferences the addressed parent-path trace without copying that history into Projection.
* Both stages are **pure functions**: `render` of the projection plus addressed trace prefix, `serialize` of the context.
* Stage parameters are recorded in the actum's metadata, attached to their stage — selection policy version and token budget belong to `render`; template version belongs to `serialize`. Neither the context nor the prompt is stored, because both are reconstructible.
* `render_b` is a partial function, defined only on projections satisfying block `b`'s precondition; pipeline type-checking guarantees it is never invoked outside its domain.

### Statelessness rule

**Each block call is stateless given its encoded input.** The prompt is fully determined by `encode(projection, tracePrefix, blockType) = serialize(render_b(projection, tracePrefix))` — nothing else may influence it. No latent or conversational carryover between calls outside the log. If accumulated context is worth keeping, compression is made an actum — a summarization step whose artifact enters the trace — so "soft" memory is materialized, replayable, and critiquable like everything else.

### Litmus test

At any moment, delete every projection and snapshot and refold from the trace. If anything behaviorally relevant is lost — a counter, a summary, a nuance the next block depended on — it was living in an illegal place: an `apply` case that forgot a field, or a render input that was not the projection.

---

## Pipeline

A pipeline is a composition of blocks whose contracts type-check. There is one projection schema (see Projection); block contracts are **refinement predicates** on its fields — e.g., `Evidence` requires a pending `Test` in the projection, `Critique` requires a non-empty `active` set (a Claim, Hypothesis, or Assumption). Type-checking a pipeline means verifying that each block's precondition is guaranteed by the postconditions of the blocks before it. An ill-typed pipeline (e.g., `Evidence` before any `Test`) is rejected before execution — before any tokens are spent.

Simple:

```text
Input → Thought → Decision → Output
```

Critical analysis:

```text
Input → Thought → Claim → Assumption → Critique → Decision → Output
```

Research:

```text
Input → Thought → Claim → Test → Evidence → Decision → Output
```

Debugging:

```text
Input → Thought → Hypothesis → Test → Evidence → Decision
```

**Skipping the LLM.** Any node may be declared **injected**: instead of sampling from a model, it folds a precomputed artifact supplied by the pipeline (a fixed `Assumption`, a canned `Thought`, a replayed result). An injected node is type-checked and `validate_b`-checked exactly like its sampled counterpart — same precondition, same postcondition — so injection supplies *content*, never a bypass of the pipeline contract. It is a point-mass producer (see Producer profile), recorded with producer kind `Injected`. Injection is not permitted inside a fan-out, where independent identical draws would be meaningless.

### Fan-out and joins

Pipelines are DAGs. Replication syntax runs a block (or, by closure, an entire sub-pipeline) n times as independent samples and joins them:

```text
Decision ×5 → Aggregate(vote)
Research-pipeline ×3 → Aggregate(synthesize)
```

`n` may be dynamic — an adaptive policy can widen it when siblings disagree (see Fan-out).

### Control flow on failure

* A failed `Test` — concretely, an `Evidence` actum with `outcome = Fail` — or a `Critique` with `severity = Fatal` routes control to a **backtrack**: execution resumes from the projection at the position before the invalidated actum (a prefix address). The failed branch remains recorded. (`severity = Weakening` advances normally; `outcome = Inconclusive` records the Evidence and advances the branch cursor but leaves `pipeline_position` unchanged, so the Evidence position repeats.)
* A `Decision` block routes via its `route` field — `Continue`, `GoTo(ancestor ActId on the parent path)` (bounded by an iteration budget), or `Halt`.
* Every pipeline runs under an explicit **budget**: max acta, cost ceiling, wall-clock limit, or a halting `Decision`. There is no unbounded reasoning.

---

## Branching

Because every position addresses a projection (`project(v)`), branching requires no snapshots:

* **Branch** = a new suffix of acta appended after position k of an existing trace. Traces become a prefix-closed set — a tree; with joins, a DAG.
* **Counterfactuals** — re-run actum k+1 from `sₖ` with a different block, prompt, or sample. Sibling subtrees differ in exactly one edge, so downstream divergence is attributable to that edge (edge-level credit assignment).
* **Backtracking** — resume from the prefix before a refuted actum; the dead end stays in the trace as data.
* **Search** — hold a frontier of the top-k positions at each depth under a value function and expand only those: beam search over reasoning. A linear pipeline is chain-of-thought; branching over middle positions is tree-of-thought; joins extend this to graph-of-thought. All three come from one mechanism.

---

## Ablation

Because `apply` is pure, the fold supports a counterfactual that costs nothing: refold a parent path **omitting** an actum.

```text
project(v \ k) = fold(apply, s₀, effective(parent path of v) with k and its cascade removed)
```

Ablation answers "what did this move actually change?" — as opposed to counterfactual branching's "what would a different move have done?" — and it needs zero LLM calls in its pure form. (Precedent: Redux DevTools' "skip action," which re-reduces the action log without a chosen action.)

### Cascade: two cones, two policies

Removing `k` alone can orphacta that depend on it. There are two dependency notions, hence two ablation policies:

* **Structural ablation** (the ref cone) — remove `k` and everything **ref-closed** on it: acta whose payload refs reach `k` directly or transitively. Free and pure; measures *structural* contribution — what `k`'s committed effects and the moves built on them changed. A lower bound on influence, with the rest of the record held fixed.
* **Visibility ablation** (the visibility cone) — additionally invalidate every actum **whose context exhibited `k`**, whether or not it emitted `k`'s id. Computable: exhibits are reconstructible from recorded render parameters over the projection, so "did `j` see `k`" is a derivable predicate. The structural ref cone is still removed. Within the additional visibility-only cone, deterministic artifacts that remain valid are recommitted, while stochastic producers are re-proposed. Visibility ablation therefore becomes partial re-execution exactly when that cone reaches a stochastic producer — it measures what `k`'s *presence* changed, at the cost of fresh samples.

The gap between the cones is real: later acta were sampled with `k` in view even when they never referenced it. Structural ablation deliberately ignores that; visibility ablation prices it in.

By the ancestor-only-references lemma (see Context), both cones are **local**: exactly a subtree of `k`'s descendants, plus at most the join of `k`'s fan-out family when `k` is a replica draw.

### Closedness criterion

An ablation is **closed** — pure, free, deterministic — iff every recomputation in its visibility-only cone can reuse retained inputs or hits only **deterministic producers**. An actum in the structural ref cone is removed regardless of producer because its payload refers directly or transitively to an omitted actum. An injected actum that merely saw the omitted actum is deterministically recommitted. `vote`, `rank`, and `union` are deterministic functions of fixed siblings; however, when a visibility ablation invalidates those sibling proposals, the executor must regenerate the family before applying the deterministic join, and the run inherits the siblings' sampling variance. At the first stochastic producer (`synthesize`, an invalidated replica draw, or any other stochastic re-proposal), the ablation degrades into partial re-execution. The purity boundary is the deterministic-producer boundary together with the validity of its retained inputs.

---

## Fan-out and Aggregation

A proposal is stochastic; fan-out exploits this deliberately. Instead of drawing one sample from `propose_b(s)`, draw n independent samples — an empirical approximation of the proposal distribution. Independence means the draws run in parallel for free (and each draw carries its sample index in the memo key, bypassing the cache by construction).

The join is the `Aggregate` block, the one block whose input is a **list**:

```text
Aggregate : S × [A] → S × A
```

Strategies (a parameter of the block):

| Strategy | Mechanism | Known practice |
|---|---|---|
| `vote` | majority over sibling Decisions | self-consistency |
| `rank` | argmax under a value function | best-of-n / verifier reranking |
| `synthesize` | an LLM actum reads all n and writes one | ensemble synthesis |
| `union` | monoidal merge of commuting artifacts | evidence pooling |

Rules and consequences:

* The `Aggregate` payload carries **`siblings` (all n, including the losers of a vote) and `distribution` (per-sibling outcome)**. Outvoted samples are retained — they are evaluation data (was the minority right?) — and agreement rate is readable off the artifact itself, in the trace, not an out-of-band statistic.
* **Pivotality** — leave-one-out over replicas: remove sibling `i`, re-aggregate, compare. For `vote`/`rank`/`union` the aggregate is a deterministic producer, so re-aggregation is a pure recomputation — per-replica pivotality is **free** (LOO on votes is essentially the Banzhaf power measure). **Margin shortcut**: for `vote`, if the winning margin in `distribution` is ≥ 2, no single sibling is pivotal — no refold needed at all. For `synthesize`, re-aggregation is an LLM call: pivotality costs one sample per sibling and inherits its variance (see Ablation, closedness).
* **Agreement rate is the confidence metric.** 9/10 draws agreeing is measured stability under resampling; a 5/5 split is measured instability. Self-reported model confidence is not used. Disagreement is a routing signal: proceed on high agreement, widen n on moderate disagreement, escalate a split to a deeper pipeline (insert Critique/Test segments).
* An `Aggregate`'s **parent is the pre-fan-out node**; the n siblings are references, not parents — constrained to the replicated type `b`, matching the inner `result : A_b`. Its output projection is `apply` of only its own artifact to the parent's projection, where `apply` **delegates to the inner result** (a vote over Decisions commits a choice, closes targets, routes) — the parent path stays a path even at joins. If sibling content matters downstream, the `synthesize` strategy is responsible for pulling it into `result`. This keeps `apply` and the fold law simple. (Recorded as a deliberate decision; see Open Questions.)
* Cost: fan-out multiplies the replicated segment's cost by n, with diminishing returns; n defaults should be budget-aware (n = 5–10 captures most of the gain for vote-style aggregation).
* Replicas are the *easy* join: siblings share prefix and block, contradiction between them is expected, and aggregation is total. No conflict semantics are needed (contrast with Merging).

---

## Merging Divergent Branches

Joining branches with *different* suffixes is harder than joining replicas.

* **Rebase**: replay branch A's suffix artifacts onto branch B's tip projection — `fold(apply, project(tip_B), suffix_A)`. Well-defined only when each replayed artifact still validly applies in the new context.
* **Conflict**: a replayed artifact that no longer applies. Formally, a failure of commutativity — the two suffixes do not produce the same projection in either order.
* The per-block **Commutes** flag drives auto-merge: commuting acta (independent `Evidence`) merge by union without conflict; non-commuting acta (`Decision` on the same question) surface as conflicts requiring a human actum or a resolving `Aggregate`/`Decision`.
* The same flags define **parallel-execution eligibility** and synchronization barriers. Execution is parallel only where the pipeline explicitly declares independent work (fan-out or independent DAG nodes); a linear pipeline remains ordered because each proposal may depend on the preceding projection. Non-commuting blocks are always barriers.

The current executor runs independent replica draws concurrently and concurrently prefetches independent commuting block calls within a heterogeneous DAG layer; commits remain deterministic in topological order. Broader DAG scheduling is an optimization permitted by these semantics, not a replay-visible requirement.

---

## Tools and Effects

Blocks may invoke external tools. Tool results become artifacts (with provenance), never hidden reasoning.

* Every tool call and its result are recorded in the actum's metadata (**pinned**).
* Pinning enables **reasoning regression tests**: freeze a session's tool results, re-run the pipeline after changing a prompt, block implementation, or model, and diff the traces. The first divergent actum localizes the behavioral change to a single step.

---

## Replay vs Re-execution

These are distinct operations, and the spec guarantees only the first:

* **Replay** — recompute `project(v)` along normalized effective parent paths for every position (equivalently, one fold per branch tip, sharing prefixes). Deterministic; requires no model or tool access; reconstructs every projection exactly. Correctness criterion: `fold ∘ apply = id` on projections.
* **Version discipline** — the fold is deterministic *given `apply`*, and `apply` evolves with the spec (the coupled triple). Replay therefore requires the `apply` matching the session's `apply_version`, or an explicit trace migration (upcasting old artifacts to the new fibers). Refolding an old trace under new semantics without migration is undefined behavior, not replay. A store may expose an explicitly trusted historical/migration mode for unsupported boundary versions; ordinary loading must re-run all supported semantic and integrity checks.
* **Re-execution** — run the pipeline again: a fresh sample from the trace distribution. Nondeterministic. With pinned tool results it becomes a controlled experiment (see Tools); without them it is a new session.

---

## Evaluation

Individual acta are the evaluation units. Metrics, in order of grounding:

* **agreement rate** across replicas, read from `Aggregate.distribution` in the trace (empirical confidence — see Fan-out)
* **downstream usefulness** — how often later acta reference this artifact; whether branches containing it outperform siblings
* **execution success** and Test pass rates
* **credit assignment, a cost-ordered three-rung ladder** — (1) *structural ablation*: `project(v \ k)` over the ref cone — free, pure, "what did this move's commitments change, record held fixed"; (2) *visibility ablation*: also invalidate everything that saw `k`, deterministically recommitting valid point-mass results and re-proposing stochastic results — partial re-execution, "what did its presence change"; (3) *counterfactual branching*: resample from the prefix — full cost, "what would a different move have done." Pivotality from `Aggregate.distribution` is rung 0: often free of even the refold
* cost and latency

Self-reported confidence is neither part of the normative artifact schemas nor treated as calibrated; empirical agreement is the recorded confidence signal.

Boundary stages are evaluated on their own signals: `serialize` and `parse` against decode success rates (fast, local); `render_b` policies against downstream metrics (slow, global). Stage versions in metadata make both measurable per actum.

Traces are process-level training data by construction: each actum yields a `(projection, block, artifact, downstream outcome)` tuple — the input format of process reward models. Evolutionary optimization of blocks and pipelines consumes these per-block fitness signals directly.

Because the vocabulary is fixed, traces are comparable **across projects**: e.g., "do pipelines containing a Critique block show fewer downstream Test failures?" is a well-formed query over any corpus of sessions.

---

## Execution Engine

* **Long-running reasoning** = repeated bounded steps: load session → run next actum → store artifact → run tools → store observations → continue. No single model invocation is assumed to complete the reasoning.
* **Memoization**: the cache sits on `propose_b` alone — `hash(b, input projection, rendered-context digest, stage versions, typed variation digest) → A_b` — where the key covers render policy, serialize template, model + sampling parameters, parse/validate versions, and the render token budget, since the proposal distribution depends on all of them. `apply` is pure and cheap; it is never cached. Same complete key reuses the stored artifact instead of re-invoking the model. Editing a mid-trace actum invalidates only its downstream suffix; the upstream prefix is cache-valid by construction (build-system semantics).
* **Termination**: every executable pipeline carries a finite actum-count and wall-clock budget (with an optional cost ceiling), and a `Decision` may halt earlier. `Output` marks the projection completable but does not implicitly halt; later declared nodes may still run. Fixed-point detection is not implemented.

---

## Invariants (normative)

1. **Fold law**: at every position, the live projection equals `project(v)` — the fold of the normalized effective parent path. Holds by construction inside the engine (`apply` is the sole projection constructor); verified in CI to guard persisted data against corruption and out-of-band writers.
2. **Artifacts-only mutation**: no projection change — machine or human — bypasses the actum log.
3. **Immutability**: acta are never edited or deleted; revision uses `supersedes`, failure is recorded.
4. **Self-containment**: every artifact carries what `apply` needs *and* what downstream `render` needs; replay never requires model or tool access.
5. **Two edge kinds**: the fold flows only along parent edges — each actum has exactly one parent, so parents form a path to `s₀`; provenance flows only along reference edges (critique→claim, aggregate→siblings, evidence→test), and referenced content reaches blocks via rendering, never via the fold.
6. **Bounded execution**: no pipeline runs without a budget or halting predicate.
7. **Stateless block calls**: by type — `propose_b` outputs no projection, and its prompt is a pure function of `(projection, addressed trace prefix, blockType)`, via `encode = serialize ∘ render` with both stages pure and their versions recorded in metadata; inter-call memory exists solely as acta. ("Stateless" survives the v2.10 purge as an adjective: it names a property of calls, not the derived object.)
8. **Schema coherence**: `act.block = tag(act.artifact)` (derived and integrity-verified on load/append); every `A_b` field has a consumer among `apply`/`render`/`validate`/evaluation; `A_b`, `apply`'s case, and `validate_b` version together (the coupled triple).
9. **Ref closure**: every `ActId` in a proposed artifact appears among its context's exhibits — `refs(a) ⊆ ids(context.material)`. A move can only target what its renderer showed it; hallucinated ids are rejected at `validate` regardless of collision.

Invariants 1, 2, and 7 share one operational check: delete every projection and snapshot, refold from the trace, and verify behavior is unchanged (the litmus test in Projection).

---

## Design Goals

* Externalize reasoning into explicit, causally linked artifacts.
* Keep the vocabulary small, opinionated, and contract-checked.
* Make composition closed: blocks, pipelines, and sessions share one signature.
* Support long-running reasoning through iterative bounded acta.
* Make sessions replayable, branchable, mergeable, and comparable.
* Ground confidence in resampling agreement, not self-report.
* Treat hidden reasoning as ephemeral and the actum DAG as the persistent representation of reasoning.

---

## Known Limitations

Artifacts record *what* was concluded, not necessarily *why*: a model can emit a tidy `Evidence → Decision` chain that post-hoc rationalizes a conclusion reached otherwise. Acta guarantees inspectability and reproducibility of the recorded process, not faithfulness of that process to the model's internal computation. Replica agreement and adversarial blocks (`Critique`, `CounterExample`, `Test`) mitigate but do not eliminate this.

## Open Questions

* **Confluence** — under what conditions do divergent branches provably reconverge; which pipeline shapes guarantee normalization.
* **Aggregate projection semantics** — v2 fixed "aggregate applies only its own artifact to its parent's projection," and v2.4.1 grounded it via delegation to the inner `result : A_b`; revisit if synthesis proves too lossy in practice.
* **Assumption discharge** — assumptions are currently refutable but not positively dischargeable (they persist as standing premises). Deliberate; if practice demands discharge, widen `Decision.resolves`.
* **Cache keying under nondeterminism** — v2.3 fixes *what* the hash covers (all stage versions); still open is *when* reuse is desirable: a memo hit deliberately freezes a stochastic step, which is correct for replay-like reuse but wrong under fan-out, where fresh samples are the point. Likely resolution: fan-out draws bypass the cache by construction (each draw is keyed with its sample index).
* **Commutativity granularity** — whether the Commutes flag needs refinement from per-block-type to per-instance (two Evidence acta about the *same* fact may conflict).
* **Structured claims** — whether `Claim.statement` should admit a machine-readable form (e.g., quantitative claims) so that some `Test.pass_condition`s become executable checks rather than LLM judgments. Prose-with-typed-skeleton is the sound default; this is an extension, not a gap.
* **Render policies as visibility scopes** — the default selection policy per block remains the main empirical design surface, now with sharper stakes: under ref closure, tuning `render_b` is tuning *what a move can legally target*, not just what fits the token budget.
* **Trace migration** — `apply_version` pins semantics per session; still open is the migration story for long-lived traces across spec versions (event-sourcing upcasting: rewrite old artifacts into new fibers, or maintain versioned `apply` implementations side by side).

---

## Appendix A — Fiber Audit Tables (normative, derived)

One row per field. Layer: **R** = refs (referential integrity), **C** = control (exact enum), **T** = content (presence only; quality judged by later blocks). Consumers: `apply` / `render↓` (downstream renderers) / `sched` (scheduler) / `eval` (metrics). Every field must have ≥1 consumer; every `apply`-table read must have a field.

| Fiber | Field | Layer | Consumers | Validate | `apply` effect |
|---|---|---|---|---|---|
| Thought | `text` | T | render↓ | non-empty | — |
| Hypothesis | `explanation` | T | render↓ | non-empty | insert into `active.hypotheses` |
| Hypothesis | `predicts` | T | render↓ (Test design), eval | non-empty | — |
| Claim | `statement` | T | render↓ | non-empty | insert into `active.claims` |
| Claim | `refuted_by` | T | render↓ (Critique/Test design) | non-empty (falsifiability) | — |
| Assumption | `premise` | T | render↓ | non-empty | insert into `active.assumptions` |
| Assumption | `scope` | T | render↓, eval | non-empty | — |
| Critique | `target` | R | apply | resolves; BlockType ∈ {Claim, Assumption, Hypothesis}; target in `active` | mark target `contested` (if Weakening) |
| Critique | `objection` | T | render↓ (Decision) | non-empty | — |
| Critique | `severity` | C | apply, sched | ∈ {Weakening, Fatal} | Fatal: move target to `closed.refuted`; sched: backtrack |
| CounterExample | `target` | R | apply | resolves; BlockType ∈ {Claim, Hypothesis}; target in `active` | move target to `closed.refuted` |
| CounterExample | `case.instance` | T | render↓, eval | non-empty concrete instance | — |
| CounterExample | `case.contradiction` | T | render↓, eval | non-empty explanation of how the instance contradicts the target | — |
| Test | `target` | R | apply, render↓ (Evidence) | resolves; BlockType ∈ {Claim, Hypothesis} | register pending test linked to target |
| Test | `procedure` | T | render↓ (Evidence execution) | non-empty | — |
| Test | `pass_condition` | T | render↓, eval (outcome audit) | non-empty | — |
| Evidence | `test` | R | apply | resolves; BlockType = Test; test pending | link observation to test |
| Evidence | `observation` | T | render↓ (Decision) | non-empty | insert into evidence index |
| Evidence | `source` | T | eval (provenance audit) | non-empty, unique typed tool-call id / URL / dataset references; cited tool calls must be pinned and every pinned successful tool call must be cited | — |
| Evidence | `outcome` | C | apply, sched | ∈ {Pass, Fail, Inconclusive} | Fail: move test to `closed.failed_tests`; sched: backtrack |
| Decision | `question` | T | render↓, eval | non-empty | — |
| Decision | `choice` | T | render↓ (Output) | non-empty | commit choice |
| Decision | `rationale` | T | render↓, eval | non-empty | — |
| Decision | `resolves` | R | apply | each resolves; BlockType ∈ {Claim, Hypothesis}; in `active`/`contested` | move each to `closed.resolved` |
| Decision | `route` | C | apply, sched | ∈ {Continue, GoTo(ActId), Halt}; GoTo target is a parent-path ancestor | set `control` routing |
| Aggregate | `strategy` | C | apply, eval | ∈ {vote, rank, synthesize, union} | recorded with aggregation |
| Aggregate | `result` | (A_b) | apply (delegation) | valid `A_b`; tag = siblings' BlockType | `apply(s, result)` as inner `b` |
| Aggregate | `siblings` | R | apply, eval | each resolves; all BlockType = b; all children of Aggregate's parent | recorded; losers retained |
| Aggregate | `distribution` | (data) | eval, sched (adaptive n) | total map siblings → OutcomeClass | — (agreement rate derived) |
| Output | `deliverable` | T | user, eval | non-empty | record deliverable; mark session-completable |
| Output | `grounds` | R | eval, render↓ (audit) | each resolves; BlockType = Decision | — |

Notes:

* Two cells fall outside the three-layer grammar by design: `Aggregate.result` is the recursive fiber (checked as a full `A_b`), and `Aggregate.distribution` is derived data (checked for totality). Both were flagged when introduced.
* The `sched` consumer appears only on control-layer fields (`severity`, `outcome`, `route`, and `distribution` for adaptive n) — the invariant that the scheduler never reads prose, visible as a column pattern.
* Rows with `apply` effect "—" contribute no projection transition; their consumers are rendering and evaluation. Deleting any such field must be justified against those consumers (minimality audit).
