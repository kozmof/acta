use acta_boundary::{render_trace_versioned, RenderTraceError};
use acta_core::{project, ActId, FoldError, Projection, TraceView};
use std::collections::BTreeSet;

pub fn visibility_cone<V: TraceView>(
    view: &V,
    root: &Projection,
    all: &[ActId],
    target: &ActId,
) -> Result<BTreeSet<ActId>, VisibilityError> {
    let mut cone = BTreeSet::from([target.clone()]);
    loop {
        let before = cone.len();
        for id in all {
            let Some(actum) = view.get(id) else { continue };
            if actum
                .references
                .iter()
                .any(|reference| cone.contains(reference))
            {
                cone.insert(id.clone());
                continue;
            }
            let Some(block) = actum.block() else { continue };
            let projection = project(view, root, &actum.parent)?;
            let context = render_trace_versioned(
                view,
                &projection,
                &actum.parent,
                block,
                &actum.metadata.stages.render,
                actum.metadata.token_budget.unwrap_or(0),
            )?;
            if context.material.iter().any(|item| cone.contains(&item.id)) {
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
