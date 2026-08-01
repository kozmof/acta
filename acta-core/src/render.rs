//! The render policy named by [`RENDER_POLICY_VERSION`]. There is exactly one:
//! material comes from the tip's ancestor path, so what a producer sees is
//! what the trace records, and the store can reconstruct any historical
//! context by replaying this same function.

use crate::{
    block_schema, legal_target, parent_path, ActId, Artifact, BlockType, Context, Exhibit,
    ExhibitRole, FoldError, Move, Projection, TraceView,
};

use crate::RENDER_POLICY_VERSION;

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

/// Should `artifact` be exhibited to a producer being asked for `block`?
///
/// Derived from the block contract rather than restated: an artifact is shown
/// when it supplies material the block's precondition names. This is the same
/// table the pipeline type-checker reads, so a prompt cannot omit material a
/// pipeline was type-checked on the promise of.
fn relevant(block: BlockType, artifact: &Artifact) -> bool {
    // A Thought has no structural projection effect, so rendering is its only
    // channel to later blocks (see spec: Thought "reaches later blocks via
    // rendering"). Admit it for every block being produced so a Thought's
    // reasoning flows forward into each subsequent prompt. Thoughts are never
    // legal targets, so they always render as Background.
    if matches!(artifact, Artifact::Thought(_)) {
        return true;
    }
    let required = block.requires();
    // An unconditional block (Thought, Assumption, Aggregate) sees everything:
    // it has no precondition to select against.
    required.is_empty()
        || artifact
            .block()
            .supplies()
            .is_some_and(|material| required.contains(&material))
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
fn instruction(b: BlockType) -> &'static str {
    match b {
        BlockType::Thought => "Explore the current goal.",
        BlockType::Hypothesis => "Propose a testable explanation.",
        BlockType::Claim => "State a falsifiable claim.",
        BlockType::Assumption => "Make a premise and scope explicit.",
        BlockType::Critique => "Attack one exhibited active target.",
        BlockType::CounterExample => "Give a concrete refuting instance.",
        BlockType::Test => "Define a procedure and pass condition.",
        BlockType::Evidence => "Record observation, provenance, and verdict.",
        BlockType::Decision => "Commit a choice, rationale, resolved targets, and route.",
        BlockType::Aggregate => "Join sibling artifacts.",
        BlockType::Output => "Produce the final deliverable grounded in decisions.",
    }
}

fn frame(projection: &Projection, block: BlockType) -> Context {
    Context {
        goal: projection.goal().to_owned(),
        move_: Move {
            block,
            instruction: instruction(block).into(),
        },
        material: Vec::new(),
        obligations: block_schema(block),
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
