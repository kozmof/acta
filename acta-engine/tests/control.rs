use acta_core::BlockType;
use acta_engine::{Budget, EngineError, ExecutablePipeline, PipelineNode};
use std::time::Duration;

#[test]
fn unbounded_or_empty_budget_is_unconstructible() {
    assert!(matches!(
        Budget::bounded(0, 0, Duration::from_secs(1)),
        Err(EngineError::InvalidBudget)
    ));
    assert!(matches!(
        Budget::bounded(1, 0, Duration::ZERO),
        Err(EngineError::InvalidBudget)
    ));
}

#[test]
fn symbolic_type_check_rejects_before_execution() {
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::Block(BlockType::Evidence)],
        budget: Budget::bounded(1, 0, Duration::from_secs(1)).unwrap(),
        max_retries: 0,
    };
    assert!(matches!(
        pipeline.validate(),
        Err(EngineError::IllTyped(BlockType::Evidence))
    ));
}

#[test]
fn symbolic_type_check_enforces_claim_and_hypothesis_inputs() {
    for block in [BlockType::Claim, BlockType::Hypothesis] {
        let pipeline = ExecutablePipeline {
            nodes: vec![PipelineNode::Block(block)],
            budget: Budget::bounded(1, 0, Duration::from_secs(1)).unwrap(),
            max_retries: 0,
        };
        assert!(
            matches!(pipeline.validate(), Err(EngineError::IllTyped(actual)) if actual == block)
        );
    }
}
