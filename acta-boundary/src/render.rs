use crate::{instruction, obligations};
use acta_core::{
    parent_path, ActId, Artifact, BlockType, Context, Exhibit, ExhibitRole, FoldError, Move,
    Projection, TraceView,
};
use std::collections::BTreeSet;

pub use acta_core::{
    PARSE_VERSION, RENDER_POLICY_VERSION, SERIALIZE_TEMPLATE_VERSION, VALIDATE_VERSION,
};

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("unsupported render policy version: {0}")]
pub struct UnsupportedRenderPolicy(pub String);

#[derive(Debug, thiserror::Error)]
pub enum RenderTraceError {
    #[error(transparent)]
    Policy(#[from] UnsupportedRenderPolicy),
    #[error(transparent)]
    Fold(#[from] FoldError),
}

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
    // A Thought has no structural projection effect, so rendering is its only
    // channel to later blocks (see spec: Thought "reaches later blocks via
    // rendering"). Admit it for every block being produced so a Thought's
    // reasoning flows forward into each subsequent prompt. This mirrors the
    // pipeline type-checker, whose Decision precondition already accepts a
    // prior Thought (`p.thought`, scheduler.rs). Thoughts are never legal
    // targets, so they always render as Background.
    if matches!(artifact, Artifact::Thought(_)) {
        return true;
    }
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

fn projection_artifacts(projection: &Projection) -> Vec<(ActId, Artifact)> {
    projection
        .active
        .claims
        .iter()
        .chain(projection.active.assumptions.iter())
        .chain(projection.active.hypotheses.iter())
        .chain(projection.active.evidence.iter())
        .chain(projection.active.decisions.iter())
        .chain(projection.aggregations.iter())
        .map(|(id, artifact)| (id.clone(), artifact.clone()))
        .collect()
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
    let material = projection_artifacts(projection)
        .into_iter()
        .filter(|(_, artifact)| relevant(block, artifact))
        .filter(|(id, _)| seen.insert(id.clone()))
        .map(|(id, artifact)| Exhibit {
            id: id.clone(),
            block: artifact.block(),
            content: serde_json::to_string(&artifact).expect("artifact serialization"),
            role: if legal_target(projection, block, &id) {
                ExhibitRole::TargetCandidate
            } else {
                ExhibitRole::Background
            },
        })
        .collect::<Vec<_>>();
    let material = limit_material(material, token_budget);
    Context {
        goal: projection.goal().to_owned(),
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
    // This policy uses an explicitly approximate four UTF-8-byte token
    // estimate. Always cut at a character boundary so arbitrary model text
    // cannot panic the pure renderer.
    let mut remaining = token_budget.saturating_mul(4) as usize;
    let mut selected = Vec::new();
    for mut item in material {
        if remaining == 0 {
            break;
        }
        if item.content.len() > remaining {
            let boundary = item
                .content
                .char_indices()
                .map(|(index, _)| index)
                .take_while(|index| *index <= remaining)
                .last()
                .unwrap_or(0);
            item.content.truncate(boundary);
        }
        remaining = remaining.saturating_sub(item.content.len());
        selected.push(item);
    }
    selected
}

pub fn render_trace_budgeted<V: TraceView>(
    view: &V,
    projection: &Projection,
    tip: &ActId,
    block: BlockType,
    token_budget: u64,
) -> Result<Context, FoldError> {
    let mut context = render_active_budgeted(projection, block, 0);
    context.material = parent_path(view, tip)?
        .into_iter()
        .filter_map(|actum| {
            actum
                .artifact
                .as_ref()
                .map(|artifact| (actum.id.clone(), artifact))
        })
        .filter(|(_, artifact)| relevant(block, artifact))
        .map(|(id, artifact)| Exhibit {
            role: if legal_target(projection, block, &id) {
                ExhibitRole::TargetCandidate
            } else {
                ExhibitRole::Background
            },
            id,
            block: artifact.block(),
            content: serde_json::to_string(artifact).expect("artifact serialization"),
        })
        .collect();
    context.material = limit_material(context.material, token_budget);
    Ok(context)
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

pub fn render_trace_versioned<V: TraceView>(
    view: &V,
    projection: &Projection,
    tip: &ActId,
    block: BlockType,
    version: &str,
    token_budget: u64,
) -> Result<Context, RenderTraceError> {
    match version {
        RENDER_POLICY_VERSION => Ok(render_trace_budgeted(
            view,
            projection,
            tip,
            block,
            token_budget,
        )?),
        other => Err(UnsupportedRenderPolicy(other.to_owned()).into()),
    }
}
