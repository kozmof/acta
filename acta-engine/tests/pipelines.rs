use acta_boundary::{render_trace_budgeted, ProduceError, Propose, StringProposal, StringPropose};
use acta_core::*;
use acta_engine::*;
use acta_store::{ActaStore, MemoryStore, Session};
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
                case: ConcreteCase {
                    instance: "case".into(),
                    contradiction: "contradicts target".into(),
                },
            }),
            BlockType::Test => Artifact::Test(Test {
                target: Self::target(context, &[BlockType::Claim, BlockType::Hypothesis])?,
                procedure: format!("procedure-{}", sample.unwrap_or(0)),
                pass_condition: "signal".into(),
            }),
            BlockType::Evidence => Artifact::Evidence(Evidence {
                test: Self::target(context, &[BlockType::Test])?,
                observation: "signal".into(),
                source: vec![EvidenceSource::Dataset {
                    name: "fixture".into(),
                }],
                outcome: match self.evidence_outcome {
                    Outcome::Fail | Outcome::Inconclusive
                        if self.evidence_calls.fetch_add(1, Ordering::SeqCst) > 0 =>
                    {
                        Outcome::Pass
                    }
                    _ => self.evidence_outcome,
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
        .unwrap()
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
    let (report, session, store) = run(nodes, Outcome::Fail).await;
    assert_eq!(report.successful_acta, 7);
    assert_eq!(store.acta().count(), 7);
    assert_eq!(session.frontier.len(), 1);
    assert!(session.frontier.contains(&report.tip));
}

#[tokio::test]
async fn inconclusive_evidence_repeats_the_evidence_position() {
    let nodes = vec![
        PipelineNode::Block(BlockType::Thought),
        PipelineNode::Block(BlockType::Hypothesis),
        PipelineNode::Block(BlockType::Test),
        PipelineNode::Block(BlockType::Evidence),
        PipelineNode::Block(BlockType::Decision),
    ];
    let (report, _, store) = run(nodes, Outcome::Inconclusive).await;
    assert_eq!(report.successful_acta, 6);
    let outcomes = store
        .acta()
        .filter_map(|actum| match actum.artifact.as_ref() {
            Some(Artifact::Evidence(value)) => Some(value.outcome),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(outcomes.contains(&Outcome::Inconclusive));
    assert!(outcomes.contains(&Outcome::Pass));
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
        .unwrap()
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
            strategy,
        }];
        let (report, session, store) = run(nodes, Outcome::Pass).await;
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
        let aggregate_actum = store
            .acta()
            .find(|actum| matches!(actum.artifact, Some(Artifact::Aggregate(_))))
            .unwrap();
        let input_projection =
            acta_store::replay_checked(&session, &store, &aggregate_actum.parent).unwrap();
        assert_eq!(
            aggregate_actum.input_hash,
            input_hash(
                BlockType::Aggregate,
                &input_projection,
                &aggregate_actum.metadata,
            )
            .unwrap()
        );
    }
}

struct WidenToThree;
impl AdaptiveFanOut for WidenToThree {
    fn additional_samples(&self, _: &VoteAnalysis, current: usize) -> usize {
        3_usize.saturating_sub(current)
    }
}

#[tokio::test]
async fn adaptive_vote_widens_with_fresh_samples() {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Claim),
            PipelineNode::FanOut {
                block: BlockType::Decision,
                samples: 2,
                strategy: Strategy::Vote,
            },
        ],
        budget: budget(),
        max_retries: 0,
    };
    let report = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .with_adaptive_fan_out(Arc::new(WidenToThree))
        .run("main", &pipeline)
        .await
        .unwrap();
    assert_eq!(report.vote_analyses[0].agreement_denominator, 3);
    let aggregate = store
        .acta()
        .find_map(|actum| match actum.artifact.as_ref() {
            Some(Artifact::Aggregate(value)) => Some(value),
            _ => None,
        })
        .unwrap();
    assert_eq!(aggregate.siblings.len(), 3);
}

#[tokio::test]
async fn nested_subpipeline_executes_as_one_composable_pipeline() {
    let nodes = vec![PipelineNode::SubPipeline(vec![
        PipelineNode::Block(BlockType::Thought),
        PipelineNode::SubPipeline(vec![PipelineNode::Block(BlockType::Decision)]),
        PipelineNode::Block(BlockType::Output),
    ])];
    assert_eq!(run(nodes, Outcome::Pass).await.0.successful_acta, 3);
}

struct ConcurrentNotes {
    active: AtomicUsize,
    max_active: AtomicUsize,
}

#[async_trait]
impl Propose for ConcurrentNotes {
    async fn propose(&self, context: &Context, _: Option<usize>) -> Result<String, ProduceError> {
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(active, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(10)).await;
        self.active.fetch_sub(1, Ordering::SeqCst);
        let artifact = match context.move_.block {
            BlockType::Thought => Artifact::Thought(Thought {
                text: "note".into(),
            }),
            BlockType::Assumption => Artifact::Assumption(Assumption {
                premise: "premise".into(),
                scope: "scope".into(),
            }),
            other => return Err(ProduceError::Other(format!("unexpected {other:?}"))),
        };
        serde_json::to_string(&artifact).map_err(|error| ProduceError::Other(error.to_string()))
    }
}

#[tokio::test]
async fn commuting_steps_are_committed_from_their_actual_parent_projection() {
    let producer = Arc::new(ConcurrentNotes {
        active: AtomicUsize::new(0),
        max_active: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Assumption),
        ],
        budget: budget(),
        max_retries: 0,
    };
    Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();
    assert_eq!(producer.max_active.load(Ordering::SeqCst), 1);
    let tip = session.branches["main"].clone();
    let second = store.get(&tip).unwrap();
    let first = store.get(&second.parent).unwrap();
    assert_eq!(first.parent, ActId::root());
}

#[tokio::test]
async fn frontier_search_selects_the_highest_scoring_positions() {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut session = Session::new("goal");
    let mut store = MemoryStore::with_root(session.root().clone());
    let thought_context = render_trace_budgeted(
        &store,
        session.root(),
        &ActId::root(),
        BlockType::Thought,
        0,
    )
    .unwrap();
    let thought_metadata = Metadata {
        input_identity: Some(InputIdentity::new(
            InputKind::Proposal,
            &thought_context,
            &"fixture-thought",
        )),
        ..Metadata::default()
    };
    let thought_hash = input_hash(BlockType::Thought, session.root(), &thought_metadata).unwrap();
    let thought = Actum::success(
        ActId::root(),
        thought_hash,
        Artifact::Thought(Thought { text: "t".into() }),
        None,
        thought_metadata,
        1,
    );
    let claim_context =
        render_trace_budgeted(&store, session.root(), &ActId::root(), BlockType::Claim, 0).unwrap();
    let claim_metadata = Metadata {
        input_identity: Some(InputIdentity::new(
            InputKind::Proposal,
            &claim_context,
            &"fixture-claim",
        )),
        ..Metadata::default()
    };
    let claim_hash = input_hash(BlockType::Claim, session.root(), &claim_metadata).unwrap();
    let claim = Actum::success(
        ActId::root(),
        claim_hash,
        Artifact::Claim(Claim {
            statement: "c".into(),
            refuted_by: "x".into(),
        }),
        None,
        claim_metadata,
        2,
    );
    store.append(Arc::new(thought.clone())).unwrap();
    store.append(Arc::new(claim.clone())).unwrap();
    session.record(&thought);
    session.record(&claim);
    session.frontier = [thought.id.clone(), claim.id.clone()].into_iter().collect();
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Thought),
        ],
        budget: budget(),
        max_retries: 0,
    };
    let reports = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_frontier("search", 1, &pipeline, |p| p.active.claims.len() as i64)
        .await
        .unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(store.get(&reports[0].tip).unwrap().parent, claim.id);
}

#[tokio::test]
async fn running_records_budget_consumption_in_the_trace() {
    let (_, session, store) =
        run(vec![PipelineNode::Block(BlockType::Thought)], Outcome::Pass).await;
    assert_eq!(session.acta.len(), 1);
    let tip = session.branches["main"].clone();
    assert!(store.get(&tip).is_some());
}

#[test]
fn default_ranker_ignores_content_fields() {
    let ranker = ControlRankValue;
    let short = Artifact::Thought(Thought { text: "x".into() });
    let long = Artifact::Thought(Thought {
        text: "x".repeat(10_000),
    });
    assert_eq!(ranker.score(&short), ranker.score(&long));
}

struct ToolRecordingProducer;
#[async_trait]
impl StringPropose for ToolRecordingProducer {
    async fn propose_str(&self, prompt: &str, _: Option<usize>) -> Result<String, ProduceError> {
        let context: Context =
            serde_json::from_str(prompt).map_err(|error| ProduceError::Other(error.to_string()))?;
        let artifact = match context.move_.block {
            BlockType::Thought => Artifact::Thought(Thought {
                text: "calculate a fact".into(),
            }),
            BlockType::Claim => Artifact::Claim(Claim {
                statement: "six times seven is forty-two".into(),
                refuted_by: "calculator returns another value".into(),
            }),
            BlockType::Test => Artifact::Test(Test {
                target: context
                    .material
                    .iter()
                    .find(|item| item.role == ExhibitRole::TargetCandidate)
                    .unwrap()
                    .id
                    .clone(),
                procedure: "calculate 6 * 7".into(),
                pass_condition: "result equals 42".into(),
            }),
            BlockType::Evidence => Artifact::Evidence(Evidence {
                test: context
                    .material
                    .iter()
                    .find(|item| item.role == ExhibitRole::TargetCandidate)
                    .unwrap()
                    .id
                    .clone(),
                observation: "calculator returned 42".into(),
                source: vec![EvidenceSource::ToolCall {
                    id: "call-1".into(),
                }],
                outcome: Outcome::Pass,
            }),
            other => return Err(ProduceError::Other(format!("unexpected block {other:?}"))),
        };
        serde_json::to_string(&artifact).map_err(|error| ProduceError::Other(error.to_string()))
    }
    async fn propose_with_metadata(
        &self,
        prompt: &str,
        sample: Option<usize>,
    ) -> Result<StringProposal, ProduceError> {
        let context: Context =
            serde_json::from_str(prompt).map_err(|error| ProduceError::Other(error.to_string()))?;
        Ok(StringProposal {
            raw: self.propose_str(prompt, sample).await?,
            cost_micros: 37,
            tool_calls: if matches!(
                context.move_.block,
                BlockType::Thought | BlockType::Evidence
            ) {
                vec![ToolCall {
                    id: "call-1".into(),
                    name: "calculator".into(),
                    input: "6 * 7".into(),
                    pinned_result: "42".into(),
                }]
            } else {
                vec![]
            },
        })
    }
}

#[tokio::test]
async fn producer_tool_calls_are_pinned_in_the_actum() {
    let producer = Arc::new(ToolRecordingProducer);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::InjectedBlock {
                block: BlockType::Thought,
                raw: serde_json::to_string(&Artifact::Thought(Thought {
                    text: "calculate a fact".into(),
                }))
                .unwrap(),
            },
            PipelineNode::Block(BlockType::Claim),
            PipelineNode::Block(BlockType::Test),
            PipelineNode::Block(BlockType::Evidence),
        ],
        budget: budget(),
        max_retries: 0,
    };
    let report = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();
    let actum = store.get(&report.tip).unwrap();
    assert_eq!(actum.metadata.tool_calls.len(), 1);
    assert_eq!(actum.metadata.cost_micros, 37);
    assert_eq!(report.cost_micros, 111);
    assert_eq!(actum.metadata.tool_calls[0].pinned_result, "42");
    assert_eq!(
        actum.input_hash,
        input_hash(
            BlockType::Evidence,
            &project(&store, session.root(), &actum.parent).unwrap(),
            &actum.metadata,
        )
        .unwrap()
    );
}

#[tokio::test]
async fn composed_step_is_persisted_as_a_verifiable_pipeline_path() {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Claim),
        ],
        budget: budget(),
        max_retries: 0,
    };
    let composed = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_composed_step(ActId::root(), 7, &pipeline)
        .await
        .unwrap();
    assert_eq!(composed.acta.len(), 2);
    assert!(matches!(composed.result, Artifact::Claim(_)));
    for (position, id) in composed.acta.iter().enumerate() {
        let frame = store
            .get(id)
            .unwrap()
            .metadata
            .composed_step
            .as_ref()
            .unwrap();
        assert_eq!(frame.base, ActId::root());
        assert_eq!(frame.sample_index, 7);
        assert_eq!(frame.position, position);
        assert_eq!(frame.length, 2);
    }
    assert_eq!(store.get(&composed.tip).unwrap().parent, composed.acta[0]);
}

#[test]
fn human_injection_is_registered_in_the_session_trace() {
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let raw = serde_json::to_string(&Artifact::Thought(Thought {
        text: "human note".into(),
    }))
    .unwrap();

    let actum = inject_human(&mut store, &mut session, "main", BlockType::Thought, &raw).unwrap();
    assert!(session.acta.contains(&actum.id));
    assert_eq!(session.branches["main"], actum.id);
    assert_eq!(
        actum.input_hash,
        input_hash(
            BlockType::Thought,
            &Projection::new("goal"),
            &actum.metadata,
        )
        .unwrap()
    );
}

#[tokio::test]
async fn reported_cost_over_ceiling_is_recorded_as_failure() {
    let producer = Arc::new(ToolRecordingProducer);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::Block(BlockType::Thought)],
        budget: Budget::bounded(10, 10, Duration::from_secs(1)).unwrap(),
        max_retries: 0,
    };

    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run("main", &pipeline)
        .await;
    assert!(matches!(result, Err(EngineError::BudgetExhausted)));
    assert_eq!(store.acta().count(), 1);
    let failed = store.acta().next().unwrap();
    assert!(matches!(
        &failed.execution,
        Execution::Failure { rule, .. } if rule == "budget.exhausted"
    ));
    assert_eq!(failed.metadata.cost_micros, 37);
    assert_eq!(failed.metadata.tool_calls.len(), 1);
    assert_eq!(failed.metadata.tool_calls[0].pinned_result, "42");
    assert!(failed.metadata.raw_rejected.is_some());
    assert!(session.acta.contains(&failed.id));
    assert_eq!(session.branches["main"], ActId::root());
}

#[tokio::test]
async fn heterogeneous_graph_nodes_execute_on_independent_branches() {
    use std::collections::BTreeSet;
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let graph = PipelineGraph {
        nodes: vec![
            PipelineGraphNode {
                id: "thought".into(),
                node: PipelineNode::Block(BlockType::Thought),
                after: BTreeSet::new(),
            },
            PipelineGraphNode {
                id: "assumption".into(),
                node: PipelineNode::Block(BlockType::Assumption),
                after: BTreeSet::new(),
            },
        ],
    };
    let report = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_graph("main", &graph, &budget(), 0)
        .await
        .unwrap();
    assert_eq!(report.branches.len(), 2);
    for (node, tip) in report.branches {
        assert_eq!(store.get(&tip).unwrap().parent, ActId::root(), "{node}");
        assert_eq!(session.branches[&format!("main-{node}")], tip);
    }
}

#[tokio::test]
async fn execution_and_human_injection_reject_unknown_branches() {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::Block(BlockType::Thought)],
        budget: budget(),
        max_retries: 0,
    };
    let error = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run("typo", &pipeline)
        .await
        .unwrap_err();
    assert!(matches!(error, EngineError::UnknownBranch(branch) if branch == "typo"));
    let raw = serde_json::to_string(&Artifact::Thought(Thought {
        text: "human".into(),
    }))
    .unwrap();
    let error =
        inject_human(&mut store, &mut session, "typo", BlockType::Thought, &raw).unwrap_err();
    assert!(matches!(error, EngineError::UnknownBranch(branch) if branch == "typo"));
    assert!(!session.branches.contains_key("typo"));
}

#[tokio::test]
async fn visibility_ablation_reproposes_seen_descendants_on_a_new_branch() {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Claim),
        ],
        budget: budget(),
        max_retries: 0,
    };
    Scheduler::new(&mut store, &mut session, producer.clone(), &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();
    let original_tip = session.branches["main"].clone();
    let original_path = parent_path(&store, &original_tip).unwrap();
    let target = original_path[0].id.clone();
    let original_claim = original_path[1].id.clone();
    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_visibility_ablation(&original_tip, &target, "without-thought", &budget(), 0)
        .await
        .unwrap();
    assert!(result.invalidated.contains(&target));
    assert!(result.invalidated.contains(&original_claim));
    assert_eq!(result.reproposed.len(), 1);
    assert_eq!(store.get(&result.tip).unwrap().parent, ActId::root());
    assert_ne!(result.tip, original_claim);
    assert_eq!(session.branches["main"], original_tip);
}

#[tokio::test]
async fn visibility_ablation_removes_the_structural_reference_cone() {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Claim),
            PipelineNode::Block(BlockType::Test),
        ],
        budget: budget(),
        max_retries: 0,
    };
    Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();
    let original_tip = session.branches["main"].clone();
    let path = parent_path(&store, &original_tip).unwrap();
    let thought = path[0].id.clone();
    let claim = path[1].id.clone();
    let test = path[2].id.clone();

    let result = Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .run_visibility_ablation(&original_tip, &claim, "without-claim", &budget(), 0)
        .await
        .unwrap();

    assert!(result.invalidated.contains(&claim));
    assert!(result.invalidated.contains(&test));
    assert_eq!(result.tip, thought);
    assert!(result.reproposed.is_empty());
    assert!(result.recommitted.is_empty());
    assert_eq!(producer.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn visibility_ablation_reruns_aggregate_families() {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::FanOut {
                block: BlockType::Thought,
                samples: 2,
                strategy: Strategy::Union,
            },
        ],
        budget: budget(),
        max_retries: 0,
    };
    Scheduler::new(&mut store, &mut session, producer.clone(), &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();
    let original_tip = session.branches["main"].clone();
    let target = parent_path(&store, &original_tip).unwrap()[0].id.clone();
    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_visibility_ablation(&original_tip, &target, "without-family", &budget(), 0)
        .await
        .unwrap();
    assert_eq!(result.reproposed.len(), 1);
    assert!(matches!(
        store
            .get(&result.tip)
            .and_then(|actum| actum.artifact.as_ref()),
        Some(Artifact::Aggregate(_))
    ));
}

#[tokio::test]
async fn visibility_ablation_reproposes_thought_visible_suffix() {
    let producer = Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: Outcome::Pass,
        evidence_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Decision),
            PipelineNode::Block(BlockType::Output),
        ],
        budget: budget(),
        max_retries: 0,
    };
    Scheduler::new(&mut store, &mut session, producer.clone(), &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();
    let original_tip = session.branches["main"].clone();
    let original_path = parent_path(&store, &original_tip).unwrap();
    let target = original_path[0].id.clone();
    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_visibility_ablation(&original_tip, &target, "without-thought", &budget(), 0)
        .await
        .unwrap();
    assert_eq!(result.reproposed.len(), 2);
    assert!(result.recommitted.is_empty());
    let output = store.get(&result.tip).unwrap();
    let Artifact::Output(value) = output.artifact.as_ref().unwrap() else {
        panic!("output")
    };
    assert_eq!(value.grounds, vec![result.reproposed[0].clone()]);
    assert_eq!(output.parent, result.reproposed[0]);
    assert_eq!(session.branches["main"], original_tip);
}

#[tokio::test]
async fn whole_subpipeline_can_be_replicated_and_joined() {
    let nodes = vec![PipelineNode::FanOutPipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Decision),
        ],
        samples: 3,
        strategy: Strategy::Vote,
    }];
    let (report, _, store) = run(nodes, Outcome::Pass).await;
    assert_eq!(report.successful_acta, 7);
    let aggregate = store
        .acta()
        .find_map(|actum| match actum.artifact.as_ref() {
            Some(Artifact::Aggregate(value)) => Some(value),
            _ => None,
        })
        .unwrap();
    assert_eq!(aggregate.siblings.len(), 3);
    assert!(aggregate.siblings.iter().all(|id| {
        store
            .composed_step_of(id)
            .is_some_and(|step| step.position + 1 == step.length)
    }));
}

struct ConcurrentGraphProducer {
    active: AtomicUsize,
    max_active: AtomicUsize,
}

#[async_trait]
impl StringPropose for ConcurrentGraphProducer {
    async fn propose_str(
        &self,
        prompt: &str,
        _sample_index: Option<usize>,
    ) -> Result<String, ProduceError> {
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(active, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(25)).await;
        self.active.fetch_sub(1, Ordering::SeqCst);
        let context: Context = serde_json::from_str(prompt).unwrap();
        let artifact = match context.move_.block {
            BlockType::Thought => Artifact::Thought(Thought { text: "t".into() }),
            BlockType::Assumption => Artifact::Assumption(Assumption {
                premise: "p".into(),
                scope: "s".into(),
            }),
            BlockType::Claim => Artifact::Claim(Claim {
                statement: "c".into(),
                refuted_by: "counter".into(),
            }),
            other => return Err(ProduceError::Other(format!("unexpected {other:?}"))),
        };
        Ok(serde_json::to_string(&artifact).unwrap())
    }
}

#[tokio::test]
async fn independent_graph_block_calls_overlap() {
    let producer = Arc::new(ConcurrentGraphProducer {
        active: AtomicUsize::new(0),
        max_active: AtomicUsize::new(0),
    });
    let graph = PipelineGraph {
        nodes: vec![
            PipelineGraphNode {
                id: "thought".into(),
                node: PipelineNode::Block(BlockType::Thought),
                after: std::collections::BTreeSet::new(),
            },
            PipelineGraphNode {
                id: "assumption".into(),
                node: PipelineNode::Block(BlockType::Assumption),
                after: std::collections::BTreeSet::new(),
            },
        ],
    };
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .run_graph("main", &graph, &budget(), 0)
        .await
        .unwrap();
    assert!(producer.max_active.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn non_commuting_graph_block_calls_are_barriers() {
    let producer = Arc::new(ConcurrentGraphProducer {
        active: AtomicUsize::new(0),
        max_active: AtomicUsize::new(0),
    });
    let graph = PipelineGraph {
        nodes: vec![
            PipelineGraphNode {
                id: "thought".into(),
                node: PipelineNode::Block(BlockType::Thought),
                after: std::collections::BTreeSet::new(),
            },
            PipelineGraphNode {
                id: "claim-a".into(),
                node: PipelineNode::Block(BlockType::Claim),
                after: std::collections::BTreeSet::from(["thought".into()]),
            },
            PipelineGraphNode {
                id: "claim-b".into(),
                node: PipelineNode::Block(BlockType::Claim),
                after: std::collections::BTreeSet::from(["thought".into()]),
            },
        ],
    };
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .run_graph("main", &graph, &budget(), 0)
        .await
        .unwrap();
    assert_eq!(producer.max_active.load(Ordering::SeqCst), 1);
}

struct ConcurrentReplicaProducer {
    active: AtomicUsize,
    max_active: AtomicUsize,
}

#[async_trait]
impl StringPropose for ConcurrentReplicaProducer {
    async fn propose_str(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
    ) -> Result<String, ProduceError> {
        if sample_index.is_some() {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(active, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            self.active.fetch_sub(1, Ordering::SeqCst);
        }
        let context: Context = serde_json::from_str(prompt).unwrap();
        let artifact = match context.move_.block {
            BlockType::Thought => Artifact::Thought(Thought { text: "t".into() }),
            BlockType::Decision => Artifact::Decision(Decision {
                question: "q".into(),
                choice: "same".into(),
                rationale: "r".into(),
                resolves: vec![],
                route: Route::Continue,
            }),
            other => return Err(ProduceError::Other(format!("unexpected {other:?}"))),
        };
        Ok(serde_json::to_string(&artifact).unwrap())
    }
}

#[tokio::test]
async fn replicated_subpipeline_calls_overlap_at_each_step() {
    let producer = Arc::new(ConcurrentReplicaProducer {
        active: AtomicUsize::new(0),
        max_active: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::FanOutPipeline {
            nodes: vec![
                PipelineNode::Block(BlockType::Thought),
                PipelineNode::Block(BlockType::Decision),
            ],
            samples: 3,
            strategy: Strategy::Vote,
        }],
        budget: budget(),
        max_retries: 0,
    };
    Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();
    assert!(producer.max_active.load(Ordering::SeqCst) >= 3);
}

struct WidenFromOne;
impl AdaptiveFanOut for WidenFromOne {
    fn additional_samples(&self, _: &VoteAnalysis, current: usize) -> usize {
        3_usize.saturating_sub(current)
    }
}

#[tokio::test]
async fn adaptive_replica_calls_overlap() {
    let producer = Arc::new(ConcurrentReplicaProducer {
        active: AtomicUsize::new(0),
        max_active: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::FanOut {
                block: BlockType::Decision,
                samples: 1,
                strategy: Strategy::Vote,
            },
        ],
        budget: budget(),
        max_retries: 0,
    };
    Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .with_adaptive_fan_out(Arc::new(WidenFromOne))
        .run("main", &pipeline)
        .await
        .unwrap();
    assert!(producer.max_active.load(Ordering::SeqCst) >= 2);
}

fn context_producer(outcome: Outcome) -> Arc<ContextProducer> {
    Arc::new(ContextProducer {
        calls: AtomicUsize::new(0),
        evidence_outcome: outcome,
        evidence_calls: AtomicUsize::new(0),
    })
}

fn graph_node(id: &str, node: PipelineNode, after: &[&str]) -> PipelineGraphNode {
    PipelineGraphNode {
        id: id.into(),
        node,
        after: after.iter().map(|value| (*value).to_owned()).collect(),
    }
}

#[tokio::test]
async fn composed_step_stops_at_a_control_artifact() {
    let producer = context_producer(Outcome::Pass);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let decision = serde_json::to_string(&Artifact::Decision(Decision {
        question: "done?".into(),
        choice: "yes".into(),
        rationale: "enough".into(),
        resolves: vec![],
        route: Route::Halt,
    }))
    .unwrap();
    let output = serde_json::to_string(&Artifact::Output(Output {
        deliverable: "must not run".into(),
        grounds: vec![],
    }))
    .unwrap();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::InjectedBlock {
                block: BlockType::Decision,
                raw: decision,
            },
            PipelineNode::InjectedBlock {
                block: BlockType::Output,
                raw: output,
            },
        ],
        budget: budget(),
        max_retries: 0,
    };

    let run = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_composed_step(ActId::root(), 0, &pipeline)
        .await
        .unwrap();

    assert_eq!(run.acta.len(), 2);
    assert!(matches!(
        run.result,
        Artifact::Decision(Decision {
            route: Route::Halt,
            ..
        })
    ));
    assert!(!store
        .acta()
        .any(|actum| matches!(actum.artifact, Some(Artifact::Output(_)))));
}

#[tokio::test]
async fn graph_rejects_an_unknown_base_branch() {
    let producer = context_producer(Outcome::Pass);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let graph = PipelineGraph {
        nodes: vec![graph_node(
            "thought",
            PipelineNode::Block(BlockType::Thought),
            &[],
        )],
    };

    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_graph("missing", &graph, &budget(), 0)
        .await;

    assert!(matches!(result, Err(EngineError::UnknownBranch(name)) if name == "missing"));
    assert_eq!(store.acta().count(), 0);
}

#[tokio::test]
async fn graph_halt_skips_later_layers() {
    let producer = context_producer(Outcome::Pass);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let decision = serde_json::to_string(&Artifact::Decision(Decision {
        question: "done?".into(),
        choice: "yes".into(),
        rationale: "enough".into(),
        resolves: vec![],
        route: Route::Halt,
    }))
    .unwrap();
    let graph = PipelineGraph {
        nodes: vec![
            graph_node("thought", PipelineNode::Block(BlockType::Thought), &[]),
            graph_node(
                "decision",
                PipelineNode::InjectedBlock {
                    block: BlockType::Decision,
                    raw: decision,
                },
                &["thought"],
            ),
            graph_node(
                "output",
                PipelineNode::Block(BlockType::Output),
                &["decision"],
            ),
        ],
    };

    let report = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_graph("main", &graph, &budget(), 0)
        .await
        .unwrap();

    assert!(report.branches.contains_key("decision"));
    assert!(!report.branches.contains_key("output"));
    assert!(!store
        .acta()
        .any(|actum| matches!(actum.artifact, Some(Artifact::Output(_)))));
}

#[tokio::test]
async fn graph_repeats_inconclusive_evidence() {
    let producer = context_producer(Outcome::Inconclusive);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let graph = PipelineGraph {
        nodes: vec![
            graph_node("thought", PipelineNode::Block(BlockType::Thought), &[]),
            graph_node("claim", PipelineNode::Block(BlockType::Claim), &["thought"]),
            graph_node("test", PipelineNode::Block(BlockType::Test), &["claim"]),
            graph_node(
                "evidence",
                PipelineNode::Block(BlockType::Evidence),
                &["test"],
            ),
        ],
    };

    let report = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_graph("main", &graph, &budget(), 0)
        .await
        .unwrap();
    let outcomes = store
        .acta()
        .filter_map(|actum| match actum.artifact.as_ref() {
            Some(Artifact::Evidence(value)) => Some(value.outcome),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert_eq!(outcomes.len(), 2);
    assert!(outcomes.contains(&Outcome::Inconclusive));
    assert!(outcomes.contains(&Outcome::Pass));
    assert!(matches!(
        store.get(&report.branches["evidence"]).unwrap().artifact,
        Some(Artifact::Evidence(Evidence {
            outcome: Outcome::Pass,
            ..
        }))
    ));
}

#[tokio::test]
async fn graph_failed_evidence_backtracks_and_skips_descendants() {
    let producer = context_producer(Outcome::Fail);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let graph = PipelineGraph {
        nodes: vec![
            graph_node("thought", PipelineNode::Block(BlockType::Thought), &[]),
            graph_node("claim", PipelineNode::Block(BlockType::Claim), &["thought"]),
            graph_node("test", PipelineNode::Block(BlockType::Test), &["claim"]),
            graph_node(
                "evidence",
                PipelineNode::Block(BlockType::Evidence),
                &["test"],
            ),
            graph_node(
                "decision",
                PipelineNode::Block(BlockType::Decision),
                &["evidence"],
            ),
        ],
    };

    let report = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_graph("main", &graph, &budget(), 0)
        .await
        .unwrap();

    assert_eq!(report.branches["evidence"], report.branches["claim"]);
    assert_eq!(session.branches["main-evidence"], report.branches["claim"]);
    assert!(!report.branches.contains_key("decision"));
    assert!(store.acta().any(|actum| matches!(
        actum.artifact,
        Some(Artifact::Evidence(Evidence {
            outcome: Outcome::Fail,
            ..
        }))
    )));
}
