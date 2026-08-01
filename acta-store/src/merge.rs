use crate::ActaStore;
use acta_core::{
    apply_actum, identified, legal_target, parent_path, validate, ActId, Actum, BlockType,
    FoldError, InputKind, Metadata, ProducerKind, Projection, Reject,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The suffix to recommit, taken as shares so that releasing the read borrow
/// of the store — which the `&mut` append loop below requires — does not deep
/// -copy every artifact on the path.
fn suffix_after<S: ActaStore>(
    store: &S,
    suffix_tip: &ActId,
    suffix_after: &ActId,
) -> Result<Vec<Arc<Actum>>, MergeError> {
    let path = parent_path(store, suffix_tip)?;
    let start = if suffix_after == &ActId::root() {
        0
    } else {
        path.iter()
            .position(|actum| &actum.id == suffix_after)
            .map(|index| index + 1)
            .ok_or_else(|| MergeError::MissingBase(suffix_after.clone()))?
    };
    Ok(path[start..]
        .iter()
        .map(|actum| store.share_required(&actum.id))
        .collect::<Result<_, _>>()?)
}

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
    pub acta: Vec<Arc<Actum>>,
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
    let suffix = self::suffix_after(store, suffix_tip, suffix_after)?;
    let mut parent = onto_tip.clone();
    let mut remapped = BTreeMap::new();
    let mut committed = Vec::new();
    for source in &suffix {
        let Some(original) = &source.artifact else {
            continue;
        };
        let artifact = original.remap_references(&remapped);
        let context = acta_core::render_trace_budgeted(store, &onto, &parent, artifact.block(), 0)?;
        validate(&artifact, artifact.block(), &context, &onto, store, &parent).map_err(
            |source_error| MergeError::Invalid {
                actum: source.id.clone(),
                source: source_error,
            },
        )?;
        let (metadata, input_hash) = identified(
            Metadata {
                producer: ProducerKind::Engine,
                model: Some("acta-store::rebase".into()),
                ..Metadata::default()
            },
            InputKind::Rebase,
            artifact.block(),
            &onto,
            &context,
            &("rebase", &source.id),
        );
        let actum = Arc::new(Actum::success(
            parent.clone(),
            input_hash,
            artifact,
            None,
            metadata,
            source.timestamp_ms,
        ));
        store.append(Arc::clone(&actum))?;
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
        let left_block = left_actum.block_type();
        for right_actum in right {
            let right_block = right_actum.block_type();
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
            let (Ok(left_projection), Ok(right_projection)) = (
                apply_actum(base, left_actum),
                apply_actum(base, right_actum),
            ) else {
                conflicts.push(MergeConflict {
                    left: left_actum.id.clone(),
                    right: right_actum.id.clone(),
                    left_block,
                    right_block,
                });
                continue;
            };
            let right_after_left = applicable(&left_projection, right_actum);
            let left_after_right = applicable(&right_projection, left_actum);
            let (Ok(lr), Ok(rl)) = (
                apply_actum(&left_projection, right_actum),
                apply_actum(&right_projection, left_actum),
            ) else {
                conflicts.push(MergeConflict {
                    left: left_actum.id.clone(),
                    right: right_actum.id.clone(),
                    left_block,
                    right_block,
                });
                continue;
            };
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

/// Projection-level preconditions used by conflict analysis. The rule is read
/// from the block's target contract rather than restated here, so it cannot
/// drift from what `validate` enforces.
fn applicable(projection: &Projection, actum: &Actum) -> bool {
    let Some(artifact) = &actum.artifact else {
        return true;
    };
    let delegated = artifact.delegated();
    let block = delegated.block();
    if !block.target_contract().must_be_live() {
        return true;
    }
    delegated
        .targets()
        .into_iter()
        .all(|(_, id)| legal_target(projection, block, id))
}

/// Validate and commit a commuting suffix on top of another branch tip.
/// Source acta remain immutable; rebased acta receive new content addresses.
pub fn merge_commuting_suffix<S: ActaStore>(
    store: &mut S,
    root: &Projection,
    onto_tip: &ActId,
    suffix_tip: &ActId,
    suffix_after: &ActId,
) -> Result<Vec<Arc<Actum>>, MergeError> {
    let suffix = self::suffix_after(store, suffix_tip, suffix_after)?;
    // Only the artifact-bearing acta are recommitted; a failure is a fold
    // no-op and carries nothing to replay.
    let sources = suffix
        .iter()
        .filter(|actum| actum.artifact.is_some())
        .collect::<Vec<_>>();
    if let Some(source) = sources.iter().find(|actum| !actum.block_type().commutes()) {
        return Err(MergeError::NonCommuting(source.id.clone()));
    }

    let mut projection = acta_core::project(store, root, onto_tip)?;
    let mut parent = onto_tip.clone();
    let mut committed = Vec::with_capacity(sources.len());
    for source in sources {
        let Some(artifact) = source.artifact.clone() else {
            continue;
        };
        let context =
            acta_core::render_trace_budgeted(store, &projection, &parent, artifact.block(), 0)?;
        validate(
            &artifact,
            artifact.block(),
            &context,
            &projection,
            store,
            &parent,
        )
        .map_err(|reject| MergeError::Invalid {
            actum: source.id.clone(),
            source: reject,
        })?;
        let (metadata, input_hash) = identified(
            Metadata {
                producer: ProducerKind::Engine,
                model: Some("acta-store::merge_commuting_suffix".into()),
                ..Metadata::default()
            },
            InputKind::Merge,
            artifact.block(),
            &projection,
            &context,
            &("commuting-merge", &source.id),
        );
        let actum = Arc::new(Actum::success(
            parent, input_hash, artifact, None, metadata, 0,
        ));
        store.append(Arc::clone(&actum))?;
        projection = apply_actum(&projection, &actum)?;
        parent = actum.id.clone();
        committed.push(actum);
    }
    Ok(committed)
}
