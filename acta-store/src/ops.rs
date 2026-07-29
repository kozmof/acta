use crate::{ActaStore, Session, StoreError};
use acta_core::{apply_version, canonical_hash, project, ActId, FoldError, Projection, TraceView};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub at: ActId,
    pub projection: Projection,
    pub projection_hash: String,
    pub apply_version: String,
}

impl Snapshot {
    pub fn create<V: TraceView>(view: &V, root: &Projection, at: ActId) -> Result<Self, FoldError> {
        let projection = project(view, root, &at)?;
        Ok(Self {
            projection_hash: canonical_hash(&projection),
            projection,
            at,
            apply_version: apply_version(),
        })
    }

    pub fn verify<V: TraceView>(&self, view: &V, root: &Projection) -> Result<bool, FoldError> {
        if self.apply_version != apply_version() {
            return Ok(false);
        }
        let rebuilt = project(view, root, &self.at)?;
        Ok(rebuilt == self.projection && canonical_hash(&rebuilt) == self.projection_hash)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Archive {
    pub session: Session,
    #[serde(default)]
    pub snapshots: BTreeMap<ActId, Snapshot>,
}

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("unknown branch: {0}")]
    UnknownBranch(String),
    #[error("apply version mismatch: trace={trace}, runtime={runtime}")]
    Version { trace: String, runtime: String },
    #[error(transparent)]
    Fold(#[from] FoldError),
}

pub fn replay_checked<V: TraceView>(
    session: &Session,
    view: &V,
    tip: &ActId,
) -> Result<Projection, ReplayError> {
    let runtime = apply_version();
    if session.apply_version != runtime {
        return Err(ReplayError::Version {
            trace: session.apply_version.clone(),
            runtime,
        });
    }
    Ok(project(view, &session.root, tip)?)
}

pub fn verify_all_heads<S: ActaStore>(
    session: &Session,
    store: &S,
) -> Result<BTreeMap<ActId, Projection>, ReplayError> {
    store
        .heads()
        .into_iter()
        .map(|head| replay_checked(session, store, &head).map(|projection| (head, projection)))
        .collect()
}

pub fn checkout<S: ActaStore>(
    session: &mut Session,
    store: &S,
    branch: &str,
) -> Result<Projection, ReplayError> {
    let tip = session
        .branches
        .get(branch)
        .ok_or_else(|| ReplayError::UnknownBranch(branch.to_owned()))?;
    replay_checked(session, store, tip)
}

pub fn advance_branch(session: &mut Session, branch: &str, actum: &acta_core::Actum) {
    session.branches.insert(branch.to_owned(), actum.id.clone());
    session.frontier.remove(&actum.parent);
    session.frontier.insert(actum.id.clone());
}

pub fn append_to_branch<S: ActaStore>(
    session: &mut Session,
    store: &mut S,
    branch: &str,
    actum: acta_core::Actum,
) -> Result<(), StoreError> {
    store.bind_root_projection(session.root.clone())?;
    store.append(actum.clone())?;
    session.record(&actum);
    advance_branch(session, branch, &actum);
    Ok(())
}

/// Move a branch cursor without losing the abandoned suffix from the trace.
pub fn move_branch_cursor(
    session: &mut Session,
    branch: &str,
    from: &ActId,
    to: ActId,
) -> Result<(), StoreError> {
    if to != ActId::root() && !session.acta.contains(&to) {
        return Err(StoreError::UnknownPosition(to));
    }
    session.branches.insert(branch.to_owned(), to.clone());
    session.frontier.remove(from);
    session.frontier.insert(to);
    Ok(())
}
