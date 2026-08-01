# Acta

Acta is an auditable reasoning pipeline for immutable, content-addressed records. Pipelines produce typed artifacts; the trusted kernel validates them, folds them into projections, and the store persists a replayable trace.

## Workspace architecture

- `acta-core`: pure domain model, contracts, validation, integrity, folding, and deterministic render policy; no I/O or async runtime.
- `acta-boundary`: producer interfaces, LLM adapters, parsing, and aggregation policies.
- `acta-store`: memory and JSONL persistence, replay, snapshots, branches, merge, and rebase.
- `acta-engine`: checked pipelines, scheduling, budgets, retries, fan-out, control flow, and ablation.
- `acta-cli`: operational command-line interface.
- `lector`: trace inspection utility.

The dependency direction is `core <- store`, `core <- boundary`, and `store + boundary <- engine`. Historical context rendering lives in `acta-core`, so storage verification does not depend on a network or producer boundary.

## Core invariants

- Every `Actum` is immutable and content-addressed.
- `BlockType` is the single source of preconditions, products, invalidations, and target contracts.
- `Budget::bounded` and `ExecutablePipeline::new` reject invalid state before execution.
- Stores verify envelope integrity, policy versions, input identity, references, and artifact semantics before append.
- Projections use persistent collections and shared immutable values; traversal borrows graph records and clones IDs only when an owned result requires them.

## Minimal use

Create a `Session`, bind a store to `session.root()`, construct a bounded `Budget`, and create a checked `ExecutablePipeline`. Run it through `Scheduler` with a producer and cache. See the guide below for the complete proposal-to-commit path.

The CLI accepts `heads`, `fold`, `ablate`, `visibility-ablate`, `diff`, `branch`, `pivotality`, and `run`. Run `acta` without arguments for exact forms. Real runs use `ACTA_API_KEY`, `ACTA_MODEL`, and `ACTA_ENDPOINT`; token-price environment variables are optional.

## Persistence and concurrency

`MemoryStore` is process-local. `JsonlStore` refreshes records appended by other writers and validates under the append lock, syncs data, and rolls back a torn write to the prior length. Multiple writers are serialized and validate against the latest committed suffix. A handle used only for reading remains a snapshot; reopen it to discover records appended by another process. Session JSON and trace JSONL are separate files, so callers must persist the session after operations that commit records, including error paths.

Normal open revalidates current boundary semantics. `open_trusted_historical` is an explicit migration mode that checks envelope and graph integrity without rerunning historical boundary semantics. Do not use it for untrusted input.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Learning path

1. Read `ActId`, `Actum`, `Artifact`, and `BlockType` in `acta-core`.
2. Follow the block contracts into `validate`, `apply`, and `project`.
3. Read `MemoryStore::validate_candidate` and memoized folding.
4. Study symbolic pipeline validation and then `Scheduler::run`.
5. Finish with aggregation, merge/rebase, and visibility ablation.

## Pipeline-to-LLM guide

# How an Acta Pipeline Calls an LLM

A normal pipeline is a sequence of typed block positions. Each `PipelineNode::Block` produces one successful actum by rendering the current trace into a prompt, calling the configured producer, parsing and validating its response, and committing the resulting artifact.

```text
pipeline node
  → reconstruct projection at the branch cursor
  → render a block-specific Context
  → serialize Context as pretty JSON
  → call the LLM
  → parse JSON response
  → decode the expected artifact fiber
  → validate the artifact
  → append an immutable actum
  → advance to the next pipeline position
```

For a simple pipeline:

```text
Thought → Claim → Test → Evidence → Decision → Output
```

there is normally one LLM call per block. The artifact committed by one block becomes available to the render policy for later blocks.

## 1. Pipeline validation happens first

Before any model call, Acta symbolically checks that the block contracts compose. Examples include:

- `Hypothesis` requires a prior `Thought`.
- `Claim` requires a prior `Thought` or `Evidence`.
- `Critique` requires an active `Claim`, `Hypothesis`, or `Assumption`.
- `Test` requires a `Claim` or `Hypothesis`.
- `Evidence` requires a pending `Test`.
- `Output` requires a `Decision`.

An ill-typed pipeline is rejected before tokens or model cost are spent.

## 2. The projection is reconstructed at the cursor

For each block, the scheduler starts at the current branch cursor and replays its effective parent path:

```text
projection = fold(apply, root_projection, effective(parent_path(cursor)))
```

The projection is derived data. It is not a hidden conversation and is not passed directly to the model. It is used together with the addressed parent-path trace to select the material placed in `Context`.

## 3. Rendering creates the Context

The model receives a serialized `Context` with this shape:

```text
Context {
  goal
  move {
    block
    instruction
  }
  material [
    Exhibit {
      id
      block
      content
      role
    }
  ]
  obligations
}
```

The fields mean:

- `goal`: the session goal.
- `move.block`: the block currently being produced, such as `claim` or `decision`.
- `move.instruction`: the built-in instruction for that block.
- `material`: selected artifacts from the cursor’s parent path.
- `obligations`: the generated JSON Schema for the expected artifact payload.

Each exhibit contains:

- `id`: the `ActId` the response may legally reference.
- `block`: the exhibited artifact’s type.
- `content`: the complete artifact serialized as a JSON string.
- `role`: either `target_candidate` or `background`.

A `target_candidate` is legal for a reference-bearing field of the current block. Background material may inform the answer but is not necessarily a legal target.

## 4. What material each block sees

Rendering is block-specific:

| Producing | Selected prior material |
|---|---|
| `Thought` | prior Thoughts and other relevant background |
| `Hypothesis` | Thoughts |
| `Claim` | Thoughts and Evidence |
| `Assumption` | prior material, including Thoughts |
| `Critique` | Claims, Assumptions, Hypotheses, and Thoughts as background |
| `CounterExample` | Claims, Hypotheses, and Thoughts as background |
| `Test` | Claims, Hypotheses, and Thoughts as background |
| `Evidence` | Tests and Thoughts as background |
| `Decision` | Thoughts, Claims, Hypotheses, Evidence, and Critiques |
| `Aggregate` | relevant trace material plus its sibling family |
| `Output` | Decisions and Thoughts as background |

Thoughts have no structural projection effect, so rendering is how their reasoning reaches every later block. They are always background rather than legal reference targets.

The renderer can apply a token budget. A budget of `0` means no material limit. A positive budget uses an approximate four-UTF-8-bytes-per-token limit, prioritizing target candidates before background material.

## 5. The literal LLM prompt

`serialize` currently pretty-prints the entire `Context` as JSON. The actual untyped boundary is therefore:

```text
llm : string → string
```

A simplified Decision prompt looks like:

```json
{
  "goal": "Choose a storage strategy",
  "move_": {
    "block": "decision",
    "instruction": "Commit a choice, rationale, resolved targets, and route."
  },
  "material": [
    {
      "id": "<claim-act-id>",
      "block": "claim",
      "content": "{\"block\":\"claim\",\"payload\":{\"statement\":\"Use event sourcing\",\"refuted_by\":\"Replay cannot reconstruct state\"}}",
      "role": "target_candidate"
    },
    {
      "id": "<thought-act-id>",
      "block": "thought",
      "content": "{\"block\":\"thought\",\"payload\":{\"text\":\"Compare replay and mutation semantics\"}}",
      "role": "background"
    }
  ],
  "obligations": {
    "type": "object",
    "properties": {
      "question": {},
      "choice": {},
      "rationale": {},
      "resolves": {},
      "route": {}
    }
  }
}
```

The real `obligations` value is the complete generated JSON Schema, not the abbreviated example above.

## 6. What the LLM must return

The response must be valid JSON. It may use either of two forms.

A bare payload for the requested fiber:

```json
{
  "question": "Which storage strategy should we use?",
  "choice": "Event sourcing",
  "rationale": "The trace remains authoritative and projections are replayable.",
  "resolves": ["<claim-act-id>"],
  "route": { "kind": "continue" }
}
```

Or a tagged `Artifact` envelope:

```json
{
  "block": "decision",
  "payload": {
    "question": "Which storage strategy should we use?",
    "choice": "Event sourcing",
    "rationale": "The trace remains authoritative and projections are replayable.",
    "resolves": ["<claim-act-id>"],
    "route": { "kind": "continue" }
  }
}
```

If a tagged response names the wrong block, tag-coherence validation rejects it.

## 7. Parsing and validation

After the call, Acta:

1. Parses the response as JSON.
2. Decodes it as the fiber required by `move.block`.
3. Checks required text fields for non-empty content.
4. Checks enum values such as `severity`, `outcome`, `strategy`, and `route`.
5. Checks reference closure:

   ```text
   refs(artifact) ⊆ ids(context.material)
   ```

6. Checks target type and lifecycle state, such as whether a Test target is an active Claim or Hypothesis.
7. Checks block-specific rules, such as `GoTo` naming a parent-path ancestor.

The model proposes an artifact; it never edits the projection directly. Only the engine commits the validated artifact through `apply`.

## 8. Success, failure, retries, and caching

On success, Acta records an immutable actum containing the artifact, parent, references, input hash, producer/model metadata, stage versions, cost, latency, and tool calls.

On parse or validation failure:

- a failure actum is recorded with the rejected raw response;
- the projection is unchanged;
- the scheduler may retry up to the pipeline’s configured retry limit.

Normal non-fan-out proposals are cached by a key covering the block, input projection, rendered context, producer/model settings, render budget, stage versions, and typed variation. A cache hit skips the model call but still decodes, validates, and commits the cached proposal.

Fan-out samples carry sample indices and bypass normal cache reuse so the draws remain fresh. Replica calls can run concurrently, after which an `Aggregate` joins them.

## 9. Paths that do not call the LLM

Not every pipeline operation invokes a model:

- `InjectedBlock` decodes and validates pipeline-supplied JSON without an LLM call.
- `Aggregate(vote)`, `Aggregate(rank)`, and `Aggregate(union)` compute their join in the engine.
- `Aggregate(synthesize)` calls the LLM.
- Human, tool, replay, rebase, and merge paths record their own producer identity and use the applicable validation and commit machinery.

The default flow is therefore:

```text
Block → render Context → serialize JSON → LLM → parse → validate → commit
```

with explicit deterministic or externally supplied paths replacing the LLM stage when appropriate.
