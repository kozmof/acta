//! Skip-LLM (injected) producer: a pipeline node that folds a precomputed
//! artifact with no model call, on the same decode/validate path as a proposal.

use acta_boundary::{render_trace_budgeted, ProduceError, Propose};
use acta_core::*;
use acta_engine::*;
use acta_store::{ActaStore, MemoryStore, Session};
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

/// Records how many times the model was invoked and whether a Decision call
/// ever saw an injected Thought as `Background` material.
#[derive(Default)]
struct DecisionProducer {
    calls: AtomicUsize,
    saw_injected_thought: AtomicBool,
}

#[derive(Default)]
struct ThoughtClaimProducer;

#[async_trait]
impl Propose for ThoughtClaimProducer {
    async fn propose(
        &self,
        context: &Context,
        _sample: Option<usize>,
    ) -> Result<String, ProduceError> {
        let artifact = match context.move_.block {
            BlockType::Thought => Artifact::Thought(Thought {
                text: "reasoning".into(),
            }),
            BlockType::Claim => Artifact::Claim(Claim {
                statement: "claim".into(),
                refuted_by: "counterexample".into(),
            }),
            other => return Err(ProduceError::Other(format!("unexpected block {other:?}"))),
        };
        serde_json::to_string(&artifact).map_err(|error| ProduceError::Other(error.to_string()))
    }
}

#[async_trait]
impl Propose for DecisionProducer {
    async fn propose(
        &self,
        context: &Context,
        _sample: Option<usize>,
    ) -> Result<String, ProduceError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if context
            .material
            .iter()
            .any(|item| item.block == BlockType::Thought && item.role == ExhibitRole::Background)
        {
            self.saw_injected_thought.store(true, Ordering::SeqCst);
        }
        let artifact = match context.move_.block {
            BlockType::Decision => Artifact::Decision(Decision {
                question: "q".into(),
                choice: "c".into(),
                rationale: "r".into(),
                resolves: vec![],
                route: Route::Continue,
            }),
            other => return Err(ProduceError::Other(format!("unexpected block {other:?}"))),
        };
        serde_json::to_string(&artifact).map_err(|error| ProduceError::Other(error.to_string()))
    }
}

fn budget() -> Budget {
    Budget::bounded(100, 0, Duration::from_secs(10)).unwrap()
}

fn thought_raw(text: &str) -> String {
    serde_json::to_string(&Artifact::Thought(Thought { text: text.into() })).unwrap()
}

#[tokio::test]
async fn injected_thought_reaches_decision_without_a_model_call() {
    let producer = Arc::new(DecisionProducer::default());
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::InjectedBlock {
                block: BlockType::Thought,
                raw: thought_raw("seed reasoning"),
            },
            PipelineNode::Block(BlockType::Decision),
        ],
        budget: budget(),
        max_retries: 0,
    };
    let report = Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();

    // Two acta committed, but the model was invoked once (the Decision only).
    assert_eq!(report.successful_acta, 2);
    assert_eq!(producer.calls.load(Ordering::SeqCst), 1);
    // The injected Thought reached the Decision's prompt as Background material.
    assert!(producer.saw_injected_thought.load(Ordering::SeqCst));

    // The Thought actum is recorded as an Injected producer, not an LLM one.
    let injected = store
        .acta()
        .find(|actum| actum.block_type() == BlockType::Thought)
        .expect("injected thought actum");
    assert_eq!(injected.metadata.producer, ProducerKind::Injected);
    assert_eq!(injected.metadata.cost_micros, 0);
}

#[tokio::test]
async fn malformed_injection_records_a_failure_and_errors() {
    let producer = Arc::new(DecisionProducer::default());
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::InjectedBlock {
            block: BlockType::Thought,
            raw: "not valid json".into(),
        }],
        budget: budget(),
        max_retries: 0,
    };
    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run("main", &pipeline)
        .await;

    assert!(matches!(result, Err(EngineError::Reject(_))));
    let failures = store
        .acta()
        .filter(|actum| matches!(actum.execution, Execution::Failure { .. }))
        .count();
    assert_eq!(failures, 1);
}

#[test]
fn injected_block_still_type_checks_its_precondition() {
    // Evidence requires a pending Test regardless of who produces it.
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::InjectedBlock {
            block: BlockType::Evidence,
            raw: "{}".into(),
        }],
        budget: budget(),
        max_retries: 0,
    };
    assert!(matches!(
        pipeline.validate(),
        Err(EngineError::IllTyped(BlockType::Evidence))
    ));
}

#[test]
fn injection_is_rejected_inside_a_fan_out() {
    let pipeline = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::FanOutPipeline {
                nodes: vec![PipelineNode::InjectedBlock {
                    block: BlockType::Thought,
                    raw: thought_raw("replica"),
                }],
                samples: 2,
                strategy: Strategy::Union,
            },
        ],
        budget: budget(),
        max_retries: 0,
    };
    assert!(matches!(
        pipeline.validate(),
        Err(EngineError::InvalidPipelineGraph(_))
    ));
}

#[tokio::test]
async fn ablation_removes_injection_that_references_the_target() {
    let producer = Arc::new(ThoughtClaimProducer);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();

    let prefix = ExecutablePipeline {
        nodes: vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Claim),
        ],
        budget: budget(),
        max_retries: 0,
    };
    Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .run("main", &prefix)
        .await
        .unwrap();
    let claim = session.branches["main"].clone();
    let artifact = Artifact::Test(Test {
        target: claim.clone(),
        procedure: "check".into(),
        pass_condition: "passes".into(),
    });
    let projection = acta_store::replay_checked(&session, &store, &claim).unwrap();
    let context = render_trace_budgeted(&store, &projection, &claim, BlockType::Test, 0).unwrap();
    let raw = serde_json::to_string(&artifact).unwrap();
    let mut metadata = Metadata {
        producer: ProducerKind::Injected,
        ..Metadata::default()
    };
    metadata.input_identity = Some(InputIdentity::new(InputKind::Injected, &context, &raw));
    let input_hash = acta_core::input_hash(BlockType::Test, &projection, &metadata).unwrap();
    let injected = Actum::success(claim.clone(), input_hash, artifact, None, metadata, 1);
    store.append(Arc::new(injected.clone())).unwrap();
    session.record(&injected);
    acta_store::advance_branch(&mut session, "main", &injected);
    let original_tip = session.branches["main"].clone();
    let thought = store.get(&claim).unwrap().parent.clone();

    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_visibility_ablation(&original_tip, &claim, "without-claim", &budget(), 0)
        .await
        .unwrap();

    assert_eq!(result.tip, thought);
    assert!(result.reproposed.is_empty());
    assert!(result.recommitted.is_empty());
    assert_eq!(session.branches["main"], original_tip);
    assert_eq!(session.branches["without-claim"], thought);
}

#[tokio::test]
async fn visibility_ablation_refuses_to_replace_a_human_with_the_configured_model() {
    let producer = Arc::new(ThoughtClaimProducer);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::Block(BlockType::Thought)],
        budget: budget(),
        max_retries: 0,
    };
    Scheduler::new(&mut store, &mut session, Arc::clone(&producer), &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();
    let thought = session.branches["main"].clone();
    let raw = serde_json::to_string(&Artifact::Decision(Decision {
        question: "q".into(),
        choice: "human choice".into(),
        rationale: "human rationale".into(),
        resolves: vec![],
        route: Route::Continue,
    }))
    .unwrap();
    let human = inject_human(&mut store, &mut session, "main", BlockType::Decision, &raw).unwrap();
    let error = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_visibility_ablation(&human.id, &thought, "without-thought", &budget(), 0)
        .await
        .unwrap_err();
    assert!(matches!(error, EngineError::ProducerUnavailable(_)));
}
