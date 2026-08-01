use crate::{ActId, Artifact, Route};
use im::{OrdMap, OrdSet};
use serde::{Deserialize, Serialize};
use std::ops::Deref;
use std::sync::Arc;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReadOnly<T>(T);
impl<T> ReadOnly<T> {
    pub(crate) fn get_mut(&mut self) -> &mut T {
        &mut self.0
    }
}
impl<T> Deref for ReadOnly<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Active {
    pub claims: OrdMap<ActId, Artifact>,
    pub assumptions: OrdMap<ActId, Artifact>,
    pub hypotheses: OrdMap<ActId, Artifact>,
    pub evidence: OrdMap<ActId, Artifact>,
    pub decisions: OrdMap<ActId, Artifact>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Closed {
    pub contested: OrdSet<ActId>,
    pub refuted: OrdSet<ActId>,
    pub resolved: OrdSet<ActId>,
    pub superseded: OrdSet<ActId>,
    pub failed_tests: OrdSet<ActId>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Control {
    pub pipeline_position: usize,
    pub iteration_counters: OrdMap<String, u64>,
    pub route: Option<Route>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Projection {
    /// Shared rather than owned: `apply` clones the whole projection once per
    /// fold step, and the `im` collections make that O(1). The goal is the one
    /// field that would otherwise allocate on every step, even though it is
    /// identical in every projection of a session.
    pub(crate) goal: Arc<str>,
    pub active: ReadOnly<Active>,
    pub closed: ReadOnly<Closed>,
    pub pending_tests: ReadOnly<OrdMap<ActId, ActId>>,
    pub passed_tests: ReadOnly<OrdSet<ActId>>,
    pub inconclusive_tests: ReadOnly<OrdSet<ActId>>,
    pub aggregations: ReadOnly<OrdMap<ActId, Artifact>>,
    pub outputs: ReadOnly<OrdMap<ActId, String>>,
    pub(crate) completable: bool,
    pub control: ReadOnly<Control>,
}
impl Projection {
    pub fn new(goal: impl AsRef<str>) -> Self {
        Self {
            goal: Arc::from(goal.as_ref()),
            ..Self::default()
        }
    }
    pub fn contains_active(&self, id: &ActId) -> bool {
        self.active.claims.contains_key(id)
            || self.active.assumptions.contains_key(id)
            || self.active.hypotheses.contains_key(id)
            || self.pending_tests.contains_key(id)
    }
    pub fn goal(&self) -> &str {
        &self.goal
    }
    pub fn is_completable(&self) -> bool {
        self.completable
    }
}
