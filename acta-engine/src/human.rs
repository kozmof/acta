use acta_boundary::{human_artifact, render_trace_budgeted};
use acta_core::{identified, Actum, BlockType, InputKind, ProducerKind};
use acta_store::{append_to_branch, replay_checked, ActaStore, Session};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn inject_human<S: ActaStore>(
    store: &mut S,
    session: &mut Session,
    branch: &str,
    block: BlockType,
    raw: &str,
) -> Result<Arc<Actum>, super::EngineError> {
    let parent = session
        .branches
        .get(branch)
        .cloned()
        .ok_or_else(|| super::EngineError::UnknownBranch(branch.to_owned()))?;
    let projection = replay_checked(session, store, &parent)
        .map_err(|error| super::EngineError::System(error.to_string()))?;
    let context = render_trace_budgeted(store, &projection, &parent, block, 0)?;
    let (artifact, mut metadata) =
        human_artifact(raw, block, &context, &projection, store, &parent)?;
    metadata.producer = ProducerKind::Human;
    // `identified` attaches the identity and derives the hash together, so
    // there is no window in which the hash could be taken without one.
    let (metadata, input_hash) = identified(
        metadata,
        InputKind::Human,
        block,
        &projection,
        &context,
        &raw,
    );
    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let actum = Arc::new(Actum::success(
        parent,
        input_hash,
        artifact,
        None,
        metadata,
        timestamp_ms,
    ));
    append_to_branch(session, store, branch, Arc::clone(&actum))?;
    Ok(actum)
}
