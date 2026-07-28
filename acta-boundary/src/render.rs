use crate::{instruction, obligations};
use acta_core::{
    ActId, Artifact, BlockType, Context, Exhibit, ExhibitRole, Move, Projection,
};
use std::collections::BTreeSet;

pub const RENDER_POLICY_VERSION: &str = "naive-active-v1";
pub const SERIALIZE_TEMPLATE_VERSION: &str = "json-context-v1";
pub const PARSE_VERSION: &str = "serde-json-v1";
pub const VALIDATE_VERSION: &str = "spec-v3.0-v1";

fn exhibit(id: ActId, artifact: &Artifact, target: bool) -> Exhibit {
    Exhibit {
        id,
        block: artifact.block(),
        content: serde_json::to_string(artifact).expect("artifact serialization"),
        role: if target {
            ExhibitRole::TargetCandidate
        } else {
            ExhibitRole::Background
        },
    }
}

pub fn render_active(projection: &Projection, block: BlockType) -> Context {
    let target_types: BTreeSet<BlockType> = match block {
        BlockType::Critique => [
            BlockType::Claim,
            BlockType::Assumption,
            BlockType::Hypothesis,
        ]
        .into_iter()
        .collect(),
        BlockType::CounterExample | BlockType::Test => {
            [BlockType::Claim, BlockType::Hypothesis]
                .into_iter()
                .collect()
        }
        BlockType::Evidence => [BlockType::Test].into_iter().collect(),
        BlockType::Decision => [
            BlockType::Claim,
            BlockType::Hypothesis,
            BlockType::Evidence,
        ]
        .into_iter()
        .collect(),
        BlockType::Output => [BlockType::Decision].into_iter().collect(),
        _ => BTreeSet::new(),
    };
    let mut material = Vec::new();
    for map in [
        &projection.active.claims,
        &projection.active.assumptions,
        &projection.active.hypotheses,
        &projection.active.evidence,
        &projection.active.decisions,
    ] {
        material.extend(map.iter().filter(|(id, _)| !(block == BlockType::Output && projection.aggregations.contains_key(*id))).map(|(id, artifact)| {
            exhibit(
                id.clone(),
                artifact,
                target_types.contains(&artifact.block()),
            )
        }));
    }
    // Tests are indexed separately from the active artifact maps. Their ids
    // remain legal target candidates; the Evidence renderer can dereference
    // the target relation from the projection.
    if block == BlockType::Evidence {
        material.extend(projection.pending_tests.iter().map(|(test, target)| Exhibit {
            id: test.clone(),
            block: BlockType::Test,
            content: format!("pending test targeting {target}"),
            role: ExhibitRole::TargetCandidate,
        }));
    }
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
