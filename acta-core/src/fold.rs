use crate::*;
use std::collections::{BTreeMap, BTreeSet};

pub trait TraceView {
    fn get(&self, id: &ActId) -> Option<&Actum>;

    /// Fold the effective parent path of `tip` onto `root`. The default is a
    /// full fold; a store that owns its acta overrides this to memoize, which
    /// is what keeps repeated folds off the quadratic path. Prefer this over
    /// calling [`project`] directly.
    fn project_to(&self, root: &Projection, tip: &ActId) -> Result<Projection, FoldError>
    where
        Self: Sized,
    {
        project(self, root, tip)
    }
}
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum FoldError {
    #[error("unknown actum {0}")]
    Unknown(ActId),
    #[error("cycle in parent path at {0}")]
    Cycle(ActId),
}
pub fn parent_path<'a, V: TraceView>(
    view: &'a V,
    tip: &ActId,
) -> Result<Vec<&'a Actum>, FoldError> {
    if tip == &ActId::root() {
        return Ok(vec![]);
    }
    let mut path = vec![];
    let mut cursor = tip.clone();
    let mut seen = BTreeSet::new();
    while cursor != ActId::root() {
        if !seen.insert(cursor.clone()) {
            return Err(FoldError::Cycle(cursor));
        }
        let actum = view
            .get(&cursor)
            .ok_or_else(|| FoldError::Unknown(cursor.clone()))?;
        cursor = actum.parent.clone();
        path.push(actum);
    }
    path.reverse();
    Ok(path)
}
pub fn project<V: TraceView>(
    view: &V,
    root: &Projection,
    tip: &ActId,
) -> Result<Projection, FoldError> {
    let path = parent_path(view, tip)?;
    let superseded: BTreeSet<_> = path
        .iter()
        .filter_map(|actum| actum.supersedes.clone())
        .collect();
    let projection = path
        .iter()
        .filter(|actum| !superseded.contains(&actum.id))
        .fold(root.clone(), |p, a| apply_effective_actum(&p, a));
    Ok(mark_superseded(&projection, superseded))
}
pub fn project_at<V: TraceView>(
    view: &V,
    root: &Projection,
    tip: &ActId,
    k: usize,
) -> Result<Projection, FoldError> {
    let prefix: Vec<_> = parent_path(view, tip)?.into_iter().take(k).collect();
    let superseded: BTreeSet<_> = prefix
        .iter()
        .filter_map(|actum| actum.supersedes.clone())
        .collect();
    let projection = prefix
        .into_iter()
        .filter(|actum| !superseded.contains(&actum.id))
        .fold(root.clone(), |p, a| apply_effective_actum(&p, a));
    Ok(mark_superseded(&projection, superseded))
}
pub fn structural_cone<V: TraceView>(view: &V, all: &[ActId], target: &ActId) -> BTreeSet<ActId> {
    let mut cone = BTreeSet::from([target.clone()]);
    loop {
        let before = cone.len();
        for id in all {
            if let Some(a) = view.get(id) {
                if a.references.iter().any(|r| cone.contains(r)) {
                    cone.insert(id.clone());
                }
            }
        }
        if cone.len() == before {
            return cone;
        }
    }
}
pub fn project_ablated<V: TraceView>(
    view: &V,
    root: &Projection,
    tip: &ActId,
    cone: &BTreeSet<ActId>,
) -> Result<Projection, FoldError> {
    let path = parent_path(view, tip)?;
    let superseded: BTreeSet<_> = path
        .iter()
        .filter(|actum| !cone.contains(&actum.id))
        .filter_map(|actum| actum.supersedes.clone())
        .collect();
    let projection = path
        .iter()
        .filter(|a| !cone.contains(&a.id) && !superseded.contains(&a.id))
        .fold(root.clone(), |p, a| apply_effective_actum(&p, a));
    Ok(mark_superseded(&projection, superseded))
}
pub fn vote_winner(distribution: &BTreeMap<ActId, String>) -> Option<&str> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for outcome in distribution.values() {
        *counts.entry(outcome).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by(|left, right| left.1.cmp(&right.1).then_with(|| right.0.cmp(left.0)))
        .map(|(outcome, _)| outcome)
}
/// Which siblings changed the outcome of a `Vote`. Delegates to
/// [`crate::analyze_vote`] so there is one leave-one-out implementation; a
/// non-`Vote` aggregate reports nothing pivotal.
pub fn vote_pivotality(a: &Aggregate) -> BTreeMap<ActId, bool> {
    crate::analyze_vote(a).pivotal
}
