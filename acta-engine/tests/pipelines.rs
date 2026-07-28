use acta_boundary::{ProduceError, Propose};
use acta_core::*;
use acta_engine::*;
use acta_store::{MemoryStore, Session};
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

struct ContextProducer {
    calls: AtomicUsize,
    evidence_outcome: Outcome,
    evidence_calls: AtomicUsize,
}
impl ContextProducer {
    fn target(context: &Context, accepted: &[BlockType]) -> Result<ActId, ProduceError> {
        context
            .material
            .iter()
            .find(|item| {
                item.role == ExhibitRole::TargetCandidate && accepted.contains(&item.block)
            })
            .map(|item| item.id.clone())
            .ok_or_else(|| ProduceError::Other(format!("no target for {:?}", context.move_.block)))
    }
    fn artifact(&self, context: &Context, sample: Option<usize>) -> Result<Artifact, ProduceError> {
        let artifact = match context.move_.block {
            BlockType::Thought => Artifact::Thought(Thought {
                text: "exploration".into(),
            }),
            BlockType::Hypothesis => Artifact::Hypothesis(Hypothesis {
                explanation: "candidate".into(),
                predicts: "signal".into(),
            }),
            BlockType::Claim => Artifact::Claim(Claim {
                statement: "claim".into(),
                refuted_by: "counter".into(),
            }),
            BlockType::Assumption => Artifact::Assumption(Assumption {
                premise: "premise".into(),
                scope: "analysis".into(),
            }),
            BlockType::Critique => Artifact::Critique(Critique {
                target: Self::target(
                    context,
                    &[
                        BlockType::Claim,
                        BlockType::Hypothesis,
                        BlockType::Assumption,
                    ],
                )?,
                objection: "objection".into(),
                severity: Severity::Weakening,
            }),
            BlockType::CounterExample => Artifact::CounterExample(CounterExample {
                target: Self::target(context, &[BlockType::Claim, BlockType::Hypothesis])?,
                case: "case".into(),
            }),
            BlockType::Test => Artifact::Test(Test {
                target: Self::target(context, &[BlockType::Claim, BlockType::Hypothesis])?,
                procedure: format!("procedure-{}", sample.unwrap_or(0)),
                pass_condition: "signal".into(),
            }),
            BlockType::Evidence => Artifact::Evidence(Evidence {
                test: Self::target(context, &[BlockType::Test])?,
                observation: "signal".into(),
                source: "fixture".into(),
                outcome: if self.evidence_outcome == Outcome::Fail
                    && self.evidence_calls.fetch_add(1, Ordering::SeqCst) > 0
                {
                    Outcome::Pass
                } else {
                    self.evidence_outcome.clone()
                },
            }),
            BlockType::Decision => {
                let resolves = context
                    .material
                    .iter()
                    .filter(|item| item.role == ExhibitRole::TargetCandidate)
                    .filter(|item| matches!(item.block, BlockType::Claim | BlockType::Hypothesis))
                    .map(|item| item.id.clone())
                    .take(1)
                    .collect();
                Artifact::Decision(Decision {
                    question: "q".into(),
                    choice: sample.map_or_else(
                        || "chosen".into(),
                        |n| {
                            if n < 4 {
                                "chosen".into()
                            } else {
                                "other".into()
                            }
                        },
                    ),
                    rationale: "grounds".into(),
                    resolves,
                    route: Route::Continue,
                })
            }
            BlockType::Output => Artifact::Output(Output {
                deliverable: "answer".into(),
                grounds: context
                    .material
                    .iter()
                    .filter(|item| item.role == ExhibitRole::TargetCandidate)
                    .filter(|item| item.block == BlockType::Decision)
                    .map(|item| item.id.clone())
                    .collect(),
            }),
            BlockType::Aggregate => {
                let siblings: Vec<_> = context
                    .material
                    .iter()
                    .filter(|item| item.role == ExhibitRole::TargetCandidate)
                    .map(|item| item.id.clone())
                    .collect();
                Artifact::Aggregate(Aggregate {
                    strategy: Strategy::Synthesize,
                    result: Box::new(Artifact::Thought(Thought {
                        text: "synthesis".into(),
                    })),
                    distribution: siblings
                        .iter()
                        .cloned()
                        .map(|id| (id, "included".into()))
                        .collect(),
                    siblings,
                })
            }
        };
        Ok(artifact)
    }
}
#[async_trait]
impl Propose for ContextProducer {
    async fn propose(
        &self,
        context: &Context,
        sample: Option<usize>,
    ) -> Result<String, ProduceError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        serde_json::to_string(&self.artifact(context, sample)?)
            .map_err(|error| ProduceError::Other(error.to_string()))
    }
}

fn budget() -> Budget {
    Budget::bounded(100, 0, Duration::from_secs(10)).unwrap()
}
async fn run(nodes: Vec<PipelineNode>, outcome: Outcome) -> (RunReport, Session, MemoryStore) {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: outcome,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes,
        budget: budget(),
        max_retries: 1,
    };
    let report = Scheduler::new(&mut store, &mut session, producer, &cache)
        .run("main", &pipeline)
        .await
        .unwrap();
    (report, session, store)
}

#[tokio::test]
async fn all_four_spec_pipelines_complete() {
    let simple = vec![
        PipelineNode::Block(BlockType::Thought),
        PipelineNode::Block(BlockType::Decision),
        PipelineNode::Block(BlockType::Output),
    ];
    assert_eq!(run(simple, Outcome::Pass).await.0.successful_acta, 3);

    let critical = vec![
        PipelineNode::Block(BlockType::Thought),
        PipelineNode::Block(BlockType::Claim),
        PipelineNode::Block(BlockType::Assumption),
        PipelineNode::Block(BlockType::Critique),
        PipelineNode::Block(BlockType::Decision),
        PipelineNode::Block(BlockType::Output),
    ];
    assert_eq!(run(critical, Outcome::Pass).await.0.successful_acta, 6);

    let research = vec![
        PipelineNode::Block(BlockType::Thought),
        PipelineNode::Block(BlockType::Claim),
        PipelineNode::Block(BlockType::Test),
        PipelineNode::Block(BlockType::Evidence),
        PipelineNode::Block(BlockType::Decision),
        PipelineNode::Block(BlockType::Output),
    ];
    assert_eq!(run(research, Outcome::Pass).await.0.successful_acta, 6);

    let debugging = vec![
        PipelineNode::Block(BlockType::Thought),
        PipelineNode::Block(BlockType::Hypothesis),
        PipelineNode::Block(BlockType::Test),
        PipelineNode::Block(BlockType::Evidence),
        PipelineNode::Block(BlockType::Decision),
    ];
    assert_eq!(run(debugging, Outcome::Pass).await.0.successful_acta, 5);
}

#[tokio::test]
async fn failed_evidence_forces_backtrack_but_remains_recorded() {
    let nodes = vec![
        PipelineNode::Block(BlockType::Thought),
        PipelineNode::Block(BlockType::Hypothesis),
        PipelineNode::Block(BlockType::Test),
        PipelineNode::Block(BlockType::Evidence),
        PipelineNode::Block(BlockType::Decision),
    ];
    let (report, _, store) = run(nodes, Outcome::Fail).await;
    assert_eq!(report.successful_acta, 7);
    assert_eq!(store.acta().count(), 7);
}

#[tokio::test]
async fn five_way_vote_reports_agreement_and_pivotality() {
    let nodes = vec![
        PipelineNode::Block(BlockType::Thought),
        PipelineNode::Block(BlockType::Claim),
        PipelineNode::FanOut {
            block: BlockType::Decision,
            samples: 5,
            strategy: Strategy::Vote,
        },
        PipelineNode::Block(BlockType::Decision),
        PipelineNode::Block(BlockType::Output),
    ];
    let (report, _, _) = run(nodes, Outcome::Pass).await;
    let vote = &report.vote_analyses[0];
    assert_eq!(vote.agreement_numerator, 4);
    assert_eq!(vote.agreement_denominator, 5);
    assert!(vote.used_margin_shortcut);
}

#[tokio::test]
async fn ill_typed_pipeline_spends_no_proposals() {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::Block(BlockType::Evidence)],
        budget: budget(),
        max_retries: 0,
    };
    let result = Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .run("main", &pipeline)
        .await;
    assert!(matches!(
        result,
        Err(EngineError::IllTyped(BlockType::Evidence))
    ));
    assert_eq!(producer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn rank_and_synthesize_fan_out_are_executable() {
    for strategy in [Strategy::Rank, Strategy::Synthesize] {
        let nodes = vec![PipelineNode::FanOut {
            block: BlockType::Thought,
            samples: 3,
            strategy: strategy.clone(),
        }];
        let (report, _, store) = run(nodes, Outcome::Pass).await;
        assert_eq!(report.successful_acta, 4);
        let aggregate = store
            .acta()
            .find_map(|actum| match actum.artifact.as_ref() {
                Some(Artifact::Aggregate(value)) => Some(value),
                _ => None,
            })
            .unwrap();
        assert_eq!(aggregate.strategy, strategy);
        assert_eq!(aggregate.siblings.len(), 3);
    }
}
