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

#[test]
fn pipeline_graph_topologically_orders_dependencies_and_rejects_cycles() {
    use acta_engine::{PipelineGraph, PipelineGraphNode};
    use std::collections::BTreeSet;
    let graph = PipelineGraph {
        nodes: vec![
            PipelineGraphNode {
                id: "decision".into(),
                node: PipelineNode::Block(BlockType::Decision),
                after: BTreeSet::from(["thought".into()]),
            },
            PipelineGraphNode {
                id: "thought".into(),
                node: PipelineNode::Block(BlockType::Thought),
                after: BTreeSet::new(),
            },
        ],
    };
    let ordered = graph.linearize().unwrap();
    assert!(matches!(
        ordered[0],
        PipelineNode::Block(BlockType::Thought)
    ));

    let cyclic = PipelineGraph {
        nodes: vec![
            PipelineGraphNode {
                id: "a".into(),
                node: PipelineNode::Block(BlockType::Thought),
                after: BTreeSet::from(["b".into()]),
            },
            PipelineGraphNode {
                id: "b".into(),
                node: PipelineNode::Block(BlockType::Thought),
                after: BTreeSet::from(["a".into()]),
            },
        ],
    };
    assert!(matches!(
        cyclic.linearize(),
        Err(EngineError::InvalidPipelineGraph(_))
    ));
}

#[test]
fn decision_requires_prior_reasoning_material() {
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::Block(BlockType::Decision)],
        budget: Budget::bounded(1, 0, Duration::from_secs(1)).unwrap(),
        max_retries: 0,
    };
    assert!(matches!(
        pipeline.validate(),
        Err(EngineError::IllTyped(BlockType::Decision))
    ));
}

#[test]
fn decision_rejects_unrelated_assumption_material() {
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Assumption),
            PipelineNode::Block(BlockType::Decision),
        ],
        budget: Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
        max_retries: 0,
    };
    assert!(matches!(
        pipeline.validate(),
        Err(EngineError::IllTyped(BlockType::Decision))
    ));
}

#[test]
fn decision_accepts_hypothesis_material() {
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Hypothesis),
            PipelineNode::Block(BlockType::Decision),
        ],
        budget: Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
        max_retries: 0,
    };
    pipeline.validate().unwrap();
}

#[test]
fn replicated_subpipeline_inherits_outer_projection_contracts() {
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Claim),
            PipelineNode::FanOutPipeline {
                nodes: vec![
                    PipelineNode::Block(BlockType::Test),
                    PipelineNode::Block(BlockType::Evidence),
                ],
                samples: 3,
                strategy: acta_core::Strategy::Synthesize,
            },
        ],
        budget: Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
        max_retries: 0,
    };
    pipeline.validate().unwrap();
}

#[test]
fn evidence_postcondition_is_not_assumed_to_preserve_pending_test() {
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Claim),
            PipelineNode::Block(BlockType::Test),
            PipelineNode::Block(BlockType::Evidence),
            PipelineNode::Block(BlockType::Evidence),
        ],
        budget: Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
        max_retries: 0,
    };
    assert!(matches!(
        pipeline.validate(),
        Err(EngineError::IllTyped(BlockType::Evidence))
    ));
}

#[test]
fn fan_out_strategy_contracts_are_checked_before_execution() {
    let vote = ExecutablePipeline {
        nodes: vec![PipelineNode::FanOut {
            block: BlockType::Thought,
            samples: 3,
            strategy: acta_core::Strategy::Vote,
        }],
        budget: Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
        max_retries: 0,
    };
    assert!(matches!(
        vote.validate(),
        Err(EngineError::IllTyped(BlockType::Thought))
    ));

    let union = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::FanOut {
                block: BlockType::Claim,
                samples: 3,
                strategy: acta_core::Strategy::Union,
            },
        ],
        budget: Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
        max_retries: 0,
    };
    assert!(matches!(
        union.validate(),
        Err(EngineError::IllTyped(BlockType::Claim))
    ));
}

#[test]
fn independent_graph_nodes_are_rejected_until_branch_aware_execution_exists() {
    use acta_engine::{PipelineGraph, PipelineGraphNode};
    use std::collections::BTreeSet;
    let graph = PipelineGraph {
        nodes: vec![
            PipelineGraphNode {
                id: "a".into(),
                node: PipelineNode::Block(BlockType::Thought),
                after: BTreeSet::new(),
            },
            PipelineGraphNode {
                id: "b".into(),
                node: PipelineNode::Block(BlockType::Assumption),
                after: BTreeSet::new(),
            },
        ],
    };
    assert!(matches!(
        ExecutablePipeline::from_graph(
            &graph,
            Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
            0
        ),
        Err(EngineError::InvalidPipelineGraph(_))
    ));
}

#[test]
fn destructive_steps_do_not_guarantee_targets_for_later_blocks() {
    let cases = [
        vec![
            BlockType::Thought,
            BlockType::Claim,
            BlockType::Critique,
            BlockType::Test,
        ],
        vec![
            BlockType::Thought,
            BlockType::Hypothesis,
            BlockType::CounterExample,
            BlockType::Test,
        ],
        vec![
            BlockType::Thought,
            BlockType::Claim,
            BlockType::Decision,
            BlockType::Test,
        ],
    ];
    for blocks in cases {
        let pipeline = ExecutablePipeline {
            nodes: blocks.into_iter().map(PipelineNode::Block).collect(),
            budget: Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
            max_retries: 0,
        };
        assert!(matches!(
            pipeline.validate(),
            Err(EngineError::IllTyped(BlockType::Test))
        ));
    }
}

#[test]
fn graph_contracts_are_checked_per_dependency_path() {
    use acta_engine::{PipelineGraph, PipelineGraphNode};
    use std::collections::BTreeSet;
    let graph = PipelineGraph {
        nodes: vec![PipelineGraphNode {
            id: "invalid-root".into(),
            node: PipelineNode::Block(BlockType::Hypothesis),
            after: BTreeSet::new(),
        }],
    };
    assert!(matches!(
        graph.validate_contracts(&Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(), 0),
        Err(EngineError::IllTyped(BlockType::Hypothesis))
    ));
}
