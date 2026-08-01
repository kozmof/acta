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
    let root = ActId::root();
    let mut cursor = tip;
    let mut seen = BTreeSet::new();
    while cursor != &root {
        if !seen.insert(cursor) {
            return Err(FoldError::Cycle(cursor.clone()));
        }
        let actum = view
            .get(cursor)
            .ok_or_else(|| FoldError::Unknown(cursor.clone()))?;
        cursor = &actum.parent;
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
/// Index each actum by the ids it cites, so a cone can be grown by worklist
/// instead of by rescanning every candidate until a fixpoint settles.
pub(crate) fn referrers<'a, V: TraceView>(
    view: &'a V,
    all: &'a [ActId],
) -> BTreeMap<&'a ActId, Vec<&'a ActId>> {
    let mut index: BTreeMap<&ActId, Vec<&ActId>> = BTreeMap::new();
    for id in all {
        if let Some(actum) = view.get(id) {
            for reference in &actum.references {
                index.entry(reference).or_default().push(id);
            }
        }
    }
    index
}

/// Grow `cone` from `target` by following `edges` to a fixpoint. Each actum is
/// dequeued once and its dependents are visited once, so the walk is linear in
/// (acta + citations) rather than quadratic in a rescanning fixpoint.
pub fn reachable<'a>(
    target: &'a ActId,
    mut edges: impl FnMut(&ActId) -> Vec<&'a ActId>,
) -> BTreeSet<ActId> {
    let mut cone = BTreeSet::from([target.clone()]);
    let mut worklist = vec![target];
    while let Some(current) = worklist.pop() {
        for dependent in edges(current) {
            if cone.insert(dependent.clone()) {
                worklist.push(dependent);
            }
        }
    }
    cone
}

/// Grow a cone through an index that lends its adjacency lists.
///
/// This avoids allocating a new `Vec` for each visited node merely to pass
/// borrowed edges to the worklist.
pub fn reachable_borrowed<'a>(
    target: &'a ActId,
    mut edges: impl FnMut(&ActId) -> &'a [&'a ActId],
) -> BTreeSet<ActId> {
    let mut cone = BTreeSet::from([target.clone()]);
    let mut worklist = vec![target];
    while let Some(current) = worklist.pop() {
        for &dependent in edges(current) {
            if cone.insert(dependent.clone()) {
                worklist.push(dependent);
            }
        }
    }
    cone
}

/// Every actum that directly or transitively cites `target`, plus `target`.
pub fn structural_cone<V: TraceView>(view: &V, all: &[ActId], target: &ActId) -> BTreeSet<ActId> {
    let index = referrers(view, all);
    reachable_borrowed(target, |id| index.get(id).map(Vec::as_slice).unwrap_or(&[]))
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
/// Which siblings changed the outcome of a `Vote`. Delegates to
/// [`crate::analyze_vote`] so there is one leave-one-out implementation; a
/// non-`Vote` aggregate reports nothing pivotal.
pub fn vote_pivotality(a: &Aggregate) -> BTreeMap<ActId, bool> {
    crate::analyze_vote(a).pivotal
}
