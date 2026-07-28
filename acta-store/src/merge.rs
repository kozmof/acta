use crate::ActaStore;
use acta_core::{apply_actum, parent_path, ActId, Actum, BlockType, FoldError, Projection};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeConflict {
    pub left: ActId,
    pub right: ActId,
    pub block: BlockType,
}

pub fn rebase<S: ActaStore>(
    store: &S,
    onto: Projection,
    suffix_tip: &ActId,
    suffix_after: &ActId,
) -> Result<Projection, FoldError> {
    let suffix = parent_path(store, suffix_tip)?;
    let start = suffix
        .iter()
        .position(|actum| &actum.id == suffix_after)
        .map_or(0, |index| index + 1);
    Ok(suffix[start..]
        .iter()
        .fold(onto, |projection, actum| apply_actum(&projection, actum)))
}

pub fn merge_conflicts(left: &[Actum], right: &[Actum]) -> Vec<MergeConflict> {
    left.iter()
        .filter_map(|left_actum| {
            let block = left_actum.block()?;
            if block.commutes() {
                return None;
            }
            right.iter().find_map(|right_actum| {
                (right_actum.block() == Some(block)).then(|| MergeConflict {
                    left: left_actum.id.clone(),
                    right: right_actum.id.clone(),
                    block,
                })
            })
        })
        .collect()
}
