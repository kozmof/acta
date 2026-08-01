use crate::{instruction, obligations};
use acta_core::{
    legal_target, parent_path, ActId, Artifact, BlockType, Context, Exhibit, ExhibitRole,
    FoldError, Move, Projection, TraceView,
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

fn relevant(block: BlockType, artifact: &Artifact) -> bool {
    // A Thought has no structural projection effect, so rendering is its only
    // channel to later blocks (see spec: Thought "reaches later blocks via
    // rendering"). Admit it for every block being produced so a Thought's
    // reasoning flows forward into each subsequent prompt. This mirrors the
    // pipeline type-checker, whose Decision precondition already accepts a
    // prior Thought. Thoughts are never legal targets, so they always render
    // as Background.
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

/// Every artifact a projection still holds, lent rather than cloned. Callers
/// only ever serialize these, so deep-copying the tree (including a boxed
/// `Aggregate` result) was pure waste.
fn projection_artifacts(projection: &Projection) -> impl Iterator<Item = (&ActId, &Artifact)> {
    projection
        .active
        .claims
        .iter()
        .chain(projection.active.assumptions.iter())
        .chain(projection.active.hypotheses.iter())
        .chain(projection.active.evidence.iter())
        .chain(projection.active.decisions.iter())
        .chain(projection.aggregations.iter())
}

fn exhibit(projection: &Projection, block: BlockType, id: &ActId, artifact: &Artifact) -> Exhibit {
    Exhibit {
        id: id.clone(),
        block: artifact.block(),
        content: serde_json::to_string(artifact).expect("artifact serialization"),
        role: if legal_target(projection, block, id) {
            ExhibitRole::TargetCandidate
        } else {
            ExhibitRole::Background
        },
    }
}

/// The prompt frame for a block, without material. Both render policies fill
/// the same frame; only their exhibit selection differs.
fn frame(projection: &Projection, block: BlockType) -> Context {
    Context {
        goal: projection.goal().to_owned(),
        move_: Move {
            block,
            instruction: instruction(block).into(),
        },
        material: Vec::new(),
        obligations: obligations(block),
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
    let material = projection_artifacts(projection)
        .filter(|(_, artifact)| relevant(block, artifact))
        .filter(|(id, _)| seen.insert(*id))
        .map(|(id, artifact)| exhibit(projection, block, id, artifact))
        .collect();
    Context {
        material: limit_material(material, token_budget),
        ..frame(projection, block)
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
    // estimate. Exhibits are atomic: slicing their serialized artifacts would
    // make `content` malformed and could expose an id without the fields a
    // producer needs to reason about it.
    let mut remaining = token_budget.saturating_mul(4) as usize;
    let mut selected = Vec::new();
    for item in material {
        if remaining == 0 {
            break;
        }
        if item.content.len() > remaining {
            continue;
        }
        remaining -= item.content.len();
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
    let material = parent_path(view, tip)?
        .into_iter()
        .filter_map(|actum| {
            actum
                .artifact
                .as_ref()
                .map(|artifact| (&actum.id, artifact))
        })
        .filter(|(_, artifact)| relevant(block, artifact))
        .map(|(id, artifact)| exhibit(projection, block, id, artifact))
        .collect();
    Ok(Context {
        material: limit_material(material, token_budget),
        ..frame(projection, block)
    })
}

/// Add the sibling exhibits that make an `Aggregate` context complete. The
/// engine builds this when it commits a join and the store rebuilds it when it
/// re-verifies one; keeping the construction here is what stops the two from
/// drifting apart on a digest they must both reproduce.
pub fn extend_with_siblings<'a>(
    context: &mut Context,
    siblings: impl IntoIterator<Item = (&'a ActId, &'a Artifact)>,
) {
    context
        .material
        .extend(siblings.into_iter().map(|(id, artifact)| Exhibit {
            id: id.clone(),
            block: artifact.block(),
            content: serde_json::to_string(artifact).expect("artifact serialization"),
            role: ExhibitRole::TargetCandidate,
        }));
}

/// Reconstruct a historical context using the policy recorded on an actum.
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
