use crate::*;
use std::collections::{BTreeMap, BTreeSet};

pub trait TraceView {
    fn get(&self, id: &ActId) -> Option<&Actum>;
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
    Ok(parent_path(view, tip)?
        .iter()
        .fold(root.clone(), |p, a| apply_actum(&p, a)))
}
pub fn project_at<V: TraceView>(
    view: &V,
    root: &Projection,
    tip: &ActId,
    k: usize,
) -> Result<Projection, FoldError> {
    Ok(parent_path(view, tip)?
        .iter()
        .take(k)
        .fold(root.clone(), |p, a| apply_actum(&p, a)))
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
    Ok(parent_path(view, tip)?
        .iter()
        .filter(|a| !cone.contains(&a.id))
        .fold(root.clone(), |p, a| apply_actum(&p, a)))
}
pub fn vote_pivotality(a: &Aggregate) -> BTreeMap<ActId, bool> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for outcome in a.distribution.values() {
        *counts.entry(outcome).or_default() += 1;
    }
    let winner = counts.iter().max_by_key(|(_, n)| *n).map(|(k, _)| *k);
    a.distribution
        .iter()
        .map(|(id, removed)| {
            let mut c = counts.clone();
            if let Some(n) = c.get_mut(removed.as_str()) {
                *n -= 1;
            }
            let next = c.iter().max_by_key(|(_, n)| *n).map(|(k, _)| *k);
            (id.clone(), next != winner)
        })
        .collect()
}
