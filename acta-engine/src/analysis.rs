use acta_boundary::{render_trace_versioned, UnsupportedRenderPolicy};
use acta_core::{project, ActId, Projection, TraceView};
use std::collections::BTreeSet;

pub fn visibility_cone<V: TraceView>(
    view: &V,
    root: &Projection,
    all: &[ActId],
    target: &ActId,
) -> Result<BTreeSet<ActId>, UnsupportedRenderPolicy> {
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
            let Ok(projection) = project(view, root, &actum.parent) else {
                continue;
            };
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
