use crate::ActaStore;
use acta_core::{
    apply_actum, parent_path, proposal_input_hash, validate, ActId, Actum, BlockType, Context,
    Exhibit, ExhibitRole, FoldError, Metadata, Move, ProducerKind, Projection, Reject,
};

#[derive(Debug, thiserror::Error)]
pub enum MergeError {
    #[error(transparent)]
    Fold(#[from] FoldError),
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

pub fn rebase<S: ActaStore>(
    store: &S,
    mut onto: Projection,
    onto_tip: &ActId,
    suffix_tip: &ActId,
    suffix_after: &ActId,
) -> Result<Projection, MergeError> {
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
    let mut parent = onto_tip.clone();
    for actum in &suffix[start..] {
        if let Some(artifact) = &actum.artifact {
            let material = onto
                .material
                .iter()
                .map(|(id, value)| Exhibit {
                    id: id.clone(),
                    block: value.block(),
                    content: serde_json::to_string(value).expect("artifact serialization"),
                    role: ExhibitRole::TargetCandidate,
                })
                .chain(
                    matches!(artifact, acta_core::Artifact::Aggregate(_))
                        .then(|| artifact.references())
                        .into_iter()
                        .flatten()
                        .filter_map(|id| {
                            store
                                .get(&id)
                                .and_then(|a| a.artifact.as_ref())
                                .map(|value| Exhibit {
                                    id,
                                    block: value.block(),
                                    content: serde_json::to_string(value)
                                        .expect("artifact serialization"),
                                    role: ExhibitRole::TargetCandidate,
                                })
                        }),
                )
                .collect();
            let context = Context {
                goal: onto.goal.clone(),
                move_: Move {
                    block: artifact.block(),
                    instruction: "rebase validation".into(),
                },
                material,
                obligations: serde_json::Value::Null,
            };
            validate(artifact, artifact.block(), &context, &onto, store, &parent).map_err(
                |source| MergeError::Invalid {
                    actum: actum.id.clone(),
                    source,
                },
            )?;
        }
        let mut replayed = (**actum).clone();
        replayed.parent = parent.clone();
        onto = apply_actum(&onto, &replayed);
        parent = replayed.id;
    }
    Ok(onto)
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
            if left_block.commutes() && right_block.commutes() {
                continue;
            }
            let lr = apply_actum(&apply_actum(base, left_actum), right_actum);
            let rl = apply_actum(&apply_actum(base, right_actum), left_actum);
            let overlaps = left_actum
                .references
                .iter()
                .any(|id| right_actum.references.contains(id));
            if overlaps || lr != rl {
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
        let context = Context {
            goal: projection.goal.clone(),
            move_: Move {
                block: artifact.block(),
                instruction: "commuting merge validation".into(),
            },
            material: projection
                .material
                .iter()
                .map(|(id, value)| Exhibit {
                    id: id.clone(),
                    block: value.block(),
                    content: serde_json::to_string(value).expect("artifact serialization"),
                    role: ExhibitRole::TargetCandidate,
                })
                .collect(),
            obligations: serde_json::Value::Null,
        };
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
        let metadata = Metadata {
            producer: ProducerKind::Engine,
            model: Some("acta-store::merge_commuting_suffix".into()),
            ..Metadata::default()
        };
        let input_hash = proposal_input_hash(
            artifact.block(),
            &projection,
            &metadata,
            &("commuting-merge", &source_id),
        );
        let actum = Actum::success(parent, input_hash, artifact, None, metadata, 0);
        store.append(actum.clone())?;
        projection = apply_actum(&projection, &actum);
        parent = actum.id.clone();
        committed.push(actum);
    }
    Ok(committed)
}
