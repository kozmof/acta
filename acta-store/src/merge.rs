use crate::ActaStore;
use acta_core::{
    apply_actum, input_hash, parent_path, validate, ActId, Actum, BlockType, FoldError,
    InputIdentity, InputKind, Metadata, ProducerKind, Projection, Reject,
};
use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error)]
pub enum MergeError {
    #[error(transparent)]
    Fold(#[from] FoldError),
    #[error(transparent)]
    Incremental(#[from] acta_core::IncrementalApplyError),
    #[error("artifact {actum} is invalid on the destination branch: {source}")]
    Invalid {
        actum: ActId,
        #[source]
        source: Reject,
    },
    #[error("suffix base {0} is not on the suffix path")]
    MissingBase(ActId),
    #[error("non-commuting artifact cannot be auto-merged: {0}")]
    NonCommuting(ActId),
    #[error(transparent)]
    Store(#[from] crate::StoreError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeConflict {
    pub left: ActId,
    pub right: ActId,
    pub left_block: BlockType,
    pub right_block: BlockType,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebaseResult {
    pub projection: Projection,
    pub acta: Vec<Actum>,
}

/// Validate and commit a suffix on a new parent, remapping references to
/// earlier recommitted suffix acta. Source acta remain immutable.
pub fn rebase<S: ActaStore>(
    store: &mut S,
    mut onto: Projection,
    onto_tip: &ActId,
    suffix_tip: &ActId,
    suffix_after: &ActId,
) -> Result<RebaseResult, MergeError> {
    let suffix = parent_path(store, suffix_tip)?
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    let start = if suffix_after == &ActId::root() {
        0
    } else {
        suffix
            .iter()
            .position(|actum| &actum.id == suffix_after)
            .map(|index| index + 1)
            .ok_or_else(|| MergeError::MissingBase(suffix_after.clone()))?
    };
    let mut parent = onto_tip.clone();
    let mut remapped = BTreeMap::new();
    let mut committed = Vec::new();
    for source in &suffix[start..] {
        let Some(original) = &source.artifact else {
            continue;
        };
        let artifact = original.remap_references(&remapped);
        let context =
            acta_boundary::render_trace_budgeted(store, &onto, &parent, artifact.block(), 0)?;
        validate(&artifact, artifact.block(), &context, &onto, store, &parent).map_err(
            |source_error| MergeError::Invalid {
                actum: source.id.clone(),
                source: source_error,
            },
        )?;
        let variation = ("rebase", &source.id);
        let metadata = Metadata {
            producer: ProducerKind::Engine,
            model: Some("acta-store::rebase".into()),
            input_identity: Some(InputIdentity::new(InputKind::Rebase, &context, &variation)),
            ..Metadata::default()
        };
        let input_hash = input_hash(artifact.block(), &onto, &metadata).expect("input identity");
        let actum = Actum::success(
            parent.clone(),
            input_hash,
            artifact,
            None,
            metadata,
            source.timestamp_ms,
        );
        store.append(actum.clone())?;
        onto = apply_actum(&onto, &actum)?;
        remapped.insert(source.id.clone(), actum.id.clone());
        parent = actum.id.clone();
        committed.push(actum);
    }
    Ok(RebaseResult {
        projection: onto,
        acta: committed,
    })
}

pub fn merge_conflicts(base: &Projection, left: &[Actum], right: &[Actum]) -> Vec<MergeConflict> {
    let mut conflicts = Vec::new();
    for left_actum in left {
        let Some(left_block) = left_actum.block() else {
            continue;
        };
        for right_actum in right {
            let Some(right_block) = right_actum.block() else {
                continue;
            };
            if left_actum.supersedes.is_some() || right_actum.supersedes.is_some() {
                conflicts.push(MergeConflict {
                    left: left_actum.id.clone(),
                    right: right_actum.id.clone(),
                    left_block,
                    right_block,
                });
                continue;
            }
            let left_first = applicable(base, left_actum);
            let right_first = applicable(base, right_actum);
            let left_projection = apply_actum(base, left_actum).expect("revision handled above");
            let right_projection = apply_actum(base, right_actum).expect("revision handled above");
            let right_after_left = applicable(&left_projection, right_actum);
            let left_after_right = applicable(&right_projection, left_actum);
            let lr = apply_actum(&left_projection, right_actum).expect("revision handled above");
            let rl = apply_actum(&right_projection, left_actum).expect("revision handled above");
            let overlaps = left_actum
                .references
                .iter()
                .any(|id| right_actum.references.contains(id));
            if !left_first
                || !right_first
                || !right_after_left
                || !left_after_right
                || overlaps
                || lr != rl
            {
                conflicts.push(MergeConflict {
                    left: left_actum.id.clone(),
                    right: right_actum.id.clone(),
                    left_block,
                    right_block,
                });
            }
        }
    }
    conflicts
}

/// Projection-level preconditions used by conflict analysis.
fn applicable(projection: &Projection, actum: &Actum) -> bool {
    let Some(artifact) = &actum.artifact else {
        return true;
    };
    match artifact.delegated() {
        acta_core::Artifact::Critique(value) => projection.contains_active(&value.target),
        acta_core::Artifact::CounterExample(value) => {
            projection.active.claims.contains_key(&value.target)
                || projection.active.hypotheses.contains_key(&value.target)
        }
        acta_core::Artifact::Test(value) => {
            projection.active.claims.contains_key(&value.target)
                || projection.active.hypotheses.contains_key(&value.target)
        }
        acta_core::Artifact::Evidence(value) => projection.pending_tests.contains_key(&value.test),
        acta_core::Artifact::Decision(value) => value
            .resolves
            .iter()
            .all(|id| projection.contains_active(id)),
        _ => true,
    }
}

/// Validate and commit a commuting suffix on top of another branch tip.
/// Source acta remain immutable; rebased acta receive new content addresses.
pub fn merge_commuting_suffix<S: ActaStore>(
    store: &mut S,
    root: &Projection,
    onto_tip: &ActId,
    suffix_tip: &ActId,
    suffix_after: &ActId,
) -> Result<Vec<Actum>, MergeError> {
    let suffix = parent_path(store, suffix_tip)?;
    let start = if suffix_after == &ActId::root() {
        0
    } else {
        suffix
            .iter()
            .position(|actum| &actum.id == suffix_after)
            .map(|index| index + 1)
            .ok_or_else(|| MergeError::MissingBase(suffix_after.clone()))?
    };
    let artifacts = suffix[start..]
        .iter()
        .filter_map(|actum| {
            actum
                .artifact
                .clone()
                .map(|artifact| (actum.id.clone(), artifact))
        })
        .collect::<Vec<_>>();
    if let Some((id, _)) = artifacts
        .iter()
        .find(|(_, artifact)| !artifact.block().commutes())
    {
        return Err(MergeError::NonCommuting(id.clone()));
    }

    let mut projection = acta_core::project(store, root, onto_tip)?;
    let mut parent = onto_tip.clone();
    let mut committed = Vec::with_capacity(artifacts.len());
    for (source_id, artifact) in artifacts {
        let context =
            acta_boundary::render_trace_budgeted(store, &projection, &parent, artifact.block(), 0)?;
        validate(
            &artifact,
            artifact.block(),
            &context,
            &projection,
            store,
            &parent,
        )
        .map_err(|source| MergeError::Invalid {
            actum: source_id.clone(),
            source,
        })?;
        let variation = ("commuting-merge", &source_id);
        let metadata = Metadata {
            producer: ProducerKind::Engine,
            model: Some("acta-store::merge_commuting_suffix".into()),
            input_identity: Some(InputIdentity::new(InputKind::Merge, &context, &variation)),
            ..Metadata::default()
        };
        let input_hash =
            input_hash(artifact.block(), &projection, &metadata).expect("input identity");
        let actum = Actum::success(parent, input_hash, artifact, None, metadata, 0);
        store.append(actum.clone())?;
        projection = apply_actum(&projection, &actum)?;
        parent = actum.id.clone();
        committed.push(actum);
    }
    Ok(committed)
}
