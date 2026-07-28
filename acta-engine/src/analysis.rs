use acta_boundary::render_active;
use acta_core::{project, ActId, Projection, TraceView};
use std::collections::BTreeSet;

pub fn visibility_cone<V: TraceView>(
    view: &V,
    root: &Projection,
    all: &[ActId],
    target: &ActId,
) -> BTreeSet<ActId> {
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
            let context = render_active(&projection, block);
            if context.material.iter().any(|item| cone.contains(&item.id)) {
                cone.insert(id.clone());
            }
        }
        if cone.len() == before {
            return cone;
        }
    }
}
