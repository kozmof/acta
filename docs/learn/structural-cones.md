# Structural Cones in Acta

A structural cone is the set of acta that must be removed when an actum is ablated because they directly or transitively reference it.

## Definition

Starting with the ablation target `k`:

```text
cone₀ = {k}

coneₙ₊₁ = coneₙ ∪ {
  actum a |
  a.references intersects coneₙ
}
```

Repeat until the set stops growing. The result is the structural cone of `k`.

## Example

Consider this trace:

```text
Thought
  ↓ parent
Claim A
  ↓ parent
Test B ──references──▶ Claim A
  ↓ parent
Evidence C ──references──▶ Test B
  ↓ parent
Decision D
```

Ablating `Claim A` gives:

```text
structural cone = {Claim A, Test B, Evidence C}
```

`Test B` is included because its payload names `Claim A`. `Evidence C` is included transitively because it names `Test B`. `Decision D` is included only if its payload references something already in the cone.

## Why the cone is removed

Acta references must satisfy reference closure:

```text
refs(artifact) ⊆ ids(context.material)
```

After removing `Claim A`, replaying the original `Test B` would preserve a target that is no longer in its ancestor path, rendered context, or active projection. The artifact would fail closure or target-lifecycle validation.

Re-proposing `Test B` would also change the meaning of structural ablation. It would create new reasoning instead of measuring the original record with explicitly dependent acts removed. Therefore every actum in the structural cone is removed, regardless of whether its original producer was stochastic or deterministic.

## Structural cone versus visibility cone

The structural cone follows explicit payload references. The visibility cone additionally includes acta whose producer saw something in the cone, even if the resulting payload did not reference it.

For example:

```text
Claim A was shown to Decision D
Decision D did not reference Claim A
```

Then `Decision D` is outside the structural cone but inside the visibility cone.

The corresponding policies are:

- Structural-cone acta are removed.
- Visibility-only deterministic artifacts are recommitted when they remain valid.
- Visibility-only stochastic artifacts are re-proposed because their original output may have been influenced by the removed material.
- A deterministic aggregate is free only when its sibling inputs remain valid. If the sibling proposals were visibility-invalidated, the family must be regenerated before the deterministic join is recomputed.

These policies answer two different questions:

- Structural ablation: “What changes if this actum and everything explicitly built on it are removed?”
- Visibility ablation: “What changes if downstream producers had never seen it?”
