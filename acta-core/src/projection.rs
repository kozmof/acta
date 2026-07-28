use crate::{ActId, Artifact, Route};
use im::{OrdMap, OrdSet};
use serde::{Deserialize, Serialize};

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
    pub budget_remaining: Option<u64>,
    pub route: Option<Route>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Projection {
    pub goal: String,
    pub active: Active,
    pub closed: Closed,
    pub pending_tests: OrdMap<ActId, ActId>,
    pub passed_tests: OrdSet<ActId>,
    pub inconclusive_tests: OrdSet<ActId>,
    pub aggregations: OrdMap<ActId, Artifact>,
    pub outputs: OrdMap<ActId, String>,
    pub completable: bool,
    pub material: OrdMap<ActId, Artifact>,
    pub control: Control,
}
impl Projection {
    pub fn new(goal: impl Into<String>) -> Self {
        Self {
            goal: goal.into(),
            ..Self::default()
        }
    }
    pub fn contains_active(&self, id: &ActId) -> bool {
        self.active.claims.contains_key(id)
            || self.active.assumptions.contains_key(id)
            || self.active.hypotheses.contains_key(id)
            || self.pending_tests.contains_key(id)
    }
}
