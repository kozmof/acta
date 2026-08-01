use acta_boundary::{render_trace_versioned, RenderTraceError};
use acta_core::{ActId, FoldError, Projection, TraceView};
use std::collections::{BTreeMap, BTreeSet};

/// Every actum that could have seen `target`, structurally or through its
/// rendered context.
///
/// The fixpoint re-examines each candidate until the cone stops growing, so
/// the exhibited ids of each actum are reconstructed once and reused across
/// iterations instead of re-folding and re-rendering the whole trace every
/// round.
pub fn visibility_cone<V: TraceView>(
    view: &V,
    root: &Projection,
    all: &[ActId],
    target: &ActId,
) -> Result<BTreeSet<ActId>, VisibilityError> {
    let mut exhibited = BTreeMap::<&ActId, BTreeSet<ActId>>::new();
    for id in all {
        let Some(actum) = view.get(id) else { continue };
        let projection = view.project_to(root, &actum.parent)?;
        let context = render_trace_versioned(
            view,
            &projection,
            &actum.parent,
            actum.block_type(),
            &actum.metadata.stages.render,
            actum.metadata.token_budget.unwrap_or(0),
        )?;
        exhibited.insert(
            id,
            context.material.into_iter().map(|item| item.id).collect(),
        );
    }
    let mut cone = BTreeSet::from([target.clone()]);
    loop {
        let before = cone.len();
        for id in all {
            let Some(actum) = view.get(id) else { continue };
            let saw_it = actum
                .references
                .iter()
                .any(|reference| cone.contains(reference))
                || exhibited
                    .get(id)
                    .is_some_and(|material| material.iter().any(|item| cone.contains(item)));
            if saw_it {
                cone.insert(id.clone());
            }
        }
        if cone.len() == before {
            return Ok(cone);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum VisibilityError {
    #[error(transparent)]
    Fold(#[from] FoldError),
    #[error(transparent)]
    Render(#[from] RenderTraceError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use acta_core::{Actum, BlockType, TraceView};

    #[test]
    fn visibility_cone_propagates_fold_failures() {
        let missing = ActId("missing".into());
        let actum = acta_core::Actum::failure(
            missing.clone(),
            "input".into(),
            BlockType::Thought,
            acta_core::Reject {
                rule: "x".into(),
                field: "x".into(),
                detail: "x".into(),
            },
            acta_core::Metadata::default(),
            0,
        );
        struct OneTrace {
            actum: Actum,
        }
        impl TraceView for OneTrace {
            fn get(&self, id: &ActId) -> Option<&Actum> {
                (id == &self.actum.id).then_some(&self.actum)
            }
        }
        let id = actum.id.clone();
        let error = visibility_cone(
            &OneTrace { actum },
            &Projection::new("goal"),
            &[id],
            &ActId("target".into()),
        )
        .unwrap_err();
        assert!(
            matches!(error, VisibilityError::Fold(FoldError::Unknown(value)) if value == missing)
        );
    }
}
