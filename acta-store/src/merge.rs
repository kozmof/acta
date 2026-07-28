use crate::ActaStore;
use acta_core::{
    apply_actum, parent_path, validate, ActId, Actum, BlockType, Context, Exhibit, ExhibitRole,
    FoldError, Move, Projection, Reject,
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
