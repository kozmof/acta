use crate::{instruction, obligations};
use acta_core::{Artifact, BlockType, Context, Exhibit, ExhibitRole, Move, Projection};
use std::collections::BTreeSet;

pub const RENDER_POLICY_VERSION: &str = "ancestor-material-v3-budgeted";
pub const SERIALIZE_TEMPLATE_VERSION: &str = "artifact-wire-json-v2";
pub const PARSE_VERSION: &str = "serde-json-v2";
pub const VALIDATE_VERSION: &str = "spec-v3.0-v2";

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("unsupported render policy version: {0}")]
pub struct UnsupportedRenderPolicy(pub String);

fn legal_target(projection: &Projection, block: BlockType, id: &acta_core::ActId) -> bool {
    match block {
        BlockType::Critique => projection.contains_active(id),
        BlockType::CounterExample | BlockType::Test => {
            projection.active.claims.contains_key(id)
                || projection.active.hypotheses.contains_key(id)
        }
        BlockType::Evidence => projection.pending_tests.contains_key(id),
        BlockType::Decision => {
            projection.active.claims.contains_key(id)
                || projection.active.hypotheses.contains_key(id)
        }
        BlockType::Output => projection.active.decisions.contains_key(id),
        _ => false,
    }
}

fn relevant(block: BlockType, artifact: &Artifact) -> bool {
    match block {
        BlockType::Thought | BlockType::Assumption => true,
        BlockType::Hypothesis => matches!(artifact, Artifact::Thought(_)),
        BlockType::Claim => matches!(artifact, Artifact::Thought(_) | Artifact::Evidence(_)),
        BlockType::Critique => matches!(
            artifact,
            Artifact::Claim(_) | Artifact::Assumption(_) | Artifact::Hypothesis(_)
        ),
        BlockType::CounterExample | BlockType::Test => {
            matches!(artifact, Artifact::Claim(_) | Artifact::Hypothesis(_))
        }
        BlockType::Evidence => matches!(artifact, Artifact::Test(_)),
        BlockType::Decision => matches!(
            artifact,
            Artifact::Claim(_)
                | Artifact::Hypothesis(_)
                | Artifact::Evidence(_)
                | Artifact::Critique(_)
        ),
        BlockType::Aggregate => true,
        BlockType::Output => matches!(artifact, Artifact::Decision(_)),
    }
}

pub fn render_active(projection: &Projection, block: BlockType) -> Context {
    render_active_budgeted(projection, block, 0)
}

pub fn render_active_budgeted(
    projection: &Projection,
    block: BlockType,
    token_budget: u64,
) -> Context {
    let mut seen = BTreeSet::new();
    let material = projection
        .material
        .iter()
        .filter(|(_, artifact)| relevant(block, artifact))
        .filter(|(id, _)| seen.insert((*id).clone()))
        .map(|(id, artifact)| Exhibit {
            id: id.clone(),
            block: artifact.block(),
            content: serde_json::to_string(artifact).expect("artifact serialization"),
            role: if legal_target(projection, block, id) {
                ExhibitRole::TargetCandidate
            } else {
                ExhibitRole::Background
            },
        })
        .collect::<Vec<_>>();
    let material = limit_material(material, token_budget);
    Context {
        goal: projection.goal.clone(),
        move_: Move {
            block,
            instruction: instruction(block).into(),
        },
        material,
        obligations: obligations(block),
    }
}

fn limit_material(mut material: Vec<Exhibit>, token_budget: u64) -> Vec<Exhibit> {
    if token_budget == 0 {
        return material;
    }
    material.sort_by_key(|item| match item.role {
        ExhibitRole::TargetCandidate => 0,
        ExhibitRole::Background => 1,
    });
    let mut remaining = token_budget.saturating_mul(4) as usize;
    let mut selected = Vec::new();
    for mut item in material {
        if remaining == 0 {
            break;
        }
        if item.content.len() > remaining {
            item.content.truncate(remaining);
        }
        remaining = remaining.saturating_sub(item.content.len());
        selected.push(item);
    }
    selected
}

/// Reconstruct a historical context using the policy recorded on an actum.
pub fn render_active_versioned(
    projection: &Projection,
    block: BlockType,
    version: &str,
    token_budget: u64,
) -> Result<Context, UnsupportedRenderPolicy> {
    match version {
        RENDER_POLICY_VERSION => Ok(render_active_budgeted(projection, block, token_budget)),
        other => Err(UnsupportedRenderPolicy(other.to_owned())),
    }
}
