use crate::{canonical_hash, ActId, Actum, Execution};

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum IntegrityError {
    #[error("actum id mismatch: stored={stored}, derived={derived}")]
    IdMismatch { stored: ActId, derived: ActId },
    #[error("actum references do not equal references derived from its artifact")]
    ReferencesMismatch,
    #[error("successful actum has no artifact")]
    SuccessWithoutArtifact,
    #[error("failed actum contains an artifact")]
    FailureWithArtifact,
    #[error("failed actum supersedes another actum")]
    FailedSupersedes,
    #[error("actum block does not match its artifact or failure tag")]
    BlockMismatch,
}

pub fn verify_actum(actum: &Actum) -> Result<(), IntegrityError> {
    let derived = match (&actum.execution, &actum.artifact) {
        (Execution::Success, Some(artifact)) => {
            if actum.block != artifact.block() {
                return Err(IntegrityError::BlockMismatch);
            }
            if actum.references != artifact.references() {
                return Err(IntegrityError::ReferencesMismatch);
            }
            ActId(
                canonical_hash(&serde_json::json!({
                    "parent": actum.parent,
                    "input_hash": actum.input_hash,
                    "artifact": artifact,
                    "supersedes": actum.supersedes,
                    "metadata": actum.metadata,
                    "timestamp_ms": actum.timestamp_ms,
                    "execution": "success"
                }))
                .into(),
            )
        }
        (Execution::Success, None) => return Err(IntegrityError::SuccessWithoutArtifact),
        (Execution::Failure { .. }, Some(_)) => return Err(IntegrityError::FailureWithArtifact),
        (Execution::Failure { block, .. }, None) => {
            if &actum.block != block {
                return Err(IntegrityError::BlockMismatch);
            }
            if actum.supersedes.is_some() {
                return Err(IntegrityError::FailedSupersedes);
            }
            if !actum.references.is_empty() {
                return Err(IntegrityError::ReferencesMismatch);
            }
            ActId(
                canonical_hash(&(
                    &actum.parent,
                    &actum.input_hash,
                    &actum.metadata,
                    actum.timestamp_ms,
                    &actum.execution,
                ))
                .into(),
            )
        }
    };
    if derived != actum.id {
        return Err(IntegrityError::IdMismatch {
            stored: actum.id.clone(),
            derived,
        });
    }
    Ok(())
}
