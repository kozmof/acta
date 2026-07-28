use crate::{ActId, Projection};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProjectionDiff {
    pub added_claims: BTreeSet<ActId>,
    pub removed_claims: BTreeSet<ActId>,
    pub added_hypotheses: BTreeSet<ActId>,
    pub removed_hypotheses: BTreeSet<ActId>,
    pub added_assumptions: BTreeSet<ActId>,
    pub removed_assumptions: BTreeSet<ActId>,
    pub newly_refuted: BTreeSet<ActId>,
    pub newly_resolved: BTreeSet<ActId>,
    pub outputs_added: BTreeSet<ActId>,
    pub route_changed: bool,
}

fn difference<'a>(
    left: impl Iterator<Item = &'a ActId>,
    right: impl Iterator<Item = &'a ActId>,
) -> BTreeSet<ActId> {
    let right: BTreeSet<_> = right.cloned().collect();
    left.filter(|id| !right.contains(*id)).cloned().collect()
}

pub fn diff_projection(before: &Projection, after: &Projection) -> ProjectionDiff {
    ProjectionDiff {
        added_claims: difference(after.active.claims.keys(), before.active.claims.keys()),
        removed_claims: difference(before.active.claims.keys(), after.active.claims.keys()),
        added_hypotheses: difference(
            after.active.hypotheses.keys(),
            before.active.hypotheses.keys(),
        ),
        removed_hypotheses: difference(
            before.active.hypotheses.keys(),
            after.active.hypotheses.keys(),
        ),
        added_assumptions: difference(
            after.active.assumptions.keys(),
            before.active.assumptions.keys(),
        ),
        removed_assumptions: difference(
            before.active.assumptions.keys(),
            after.active.assumptions.keys(),
        ),
        newly_refuted: difference(after.closed.refuted.iter(), before.closed.refuted.iter()),
        newly_resolved: difference(after.closed.resolved.iter(), before.closed.resolved.iter()),
        outputs_added: difference(after.outputs.keys(), before.outputs.keys()),
        route_changed: before.control.route != after.control.route,
    }
}
