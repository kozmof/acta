use acta_boundary::{MockProducer, ProduceError, Propose};
use acta_core::*;
use acta_engine::*;
use acta_store::{MemoryStore, Session};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

#[tokio::test]
async fn rejection_is_recorded_then_bounded_retry_succeeds() {
    let valid = serde_json::to_string(&Artifact::Thought(Thought {
        text: "valid".into(),
    }))
    .unwrap();
    let producer = Arc::new(MockProducer::new(BTreeMap::from([(
        BlockType::Thought,
        vec!["not-json".into(), valid],
    )])));
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline::new(
        vec![PipelineNode::Block(BlockType::Thought)],
        Budget::bounded(10, 0, Duration::from_secs(10)).unwrap(),
        1,
    )
    .expect("valid pipeline");
    let report = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run("main", &pipeline)
        .await
        .unwrap();
    assert_eq!(report.failed_acta, 1);
    assert_eq!(report.successful_acta, 1);
    assert_eq!(store.acta().count(), 2);
    assert!(store
        .acta()
        .any(|actum| matches!(actum.execution, Execution::Failure { .. })));
    let failed = store
        .acta()
        .find(|actum| matches!(actum.execution, Execution::Failure { .. }))
        .unwrap();
    let succeeded = store
        .acta()
        .find(|actum| matches!(actum.execution, Execution::Success))
        .unwrap();
    assert_eq!(failed.metadata.retry_count, 0);
    assert_eq!(failed.block_type(), BlockType::Thought);
    assert_eq!(succeeded.metadata.retry_count, 1);
    assert!(store.acta().all(|actum| actum.timestamp_ms > 0));
    assert_eq!(
        store
            .acta()
            .map(|actum| actum.metadata.cost_micros)
            .sum::<u64>(),
        0
    );
}

struct AlwaysFails;

#[async_trait]
impl Propose for AlwaysFails {
    async fn propose(&self, _: &Context, _: Option<usize>) -> Result<String, ProduceError> {
        Err(ProduceError::Effect {
            message: "provider offline".into(),
            cost_micros: 9,
            tool_calls: vec![ToolCall {
                id: "call-1".into(),
                name: "lookup".into(),
                input: "question".into(),
                pinned_result: "partial result".into(),
            }],
        })
    }
}

#[tokio::test]
async fn producer_error_is_recorded_before_returning() {
    let producer = Arc::new(AlwaysFails);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline::new(
        vec![PipelineNode::Block(BlockType::Thought)],
        Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
        0,
    )
    .expect("valid pipeline");

    let started = Instant::now();
    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run("main", &pipeline)
        .await;
    assert!(started.elapsed() < Duration::from_millis(200));
    assert!(matches!(result, Err(EngineError::Produce(_))));
    let failed = store.acta().next().unwrap();
    assert!(matches!(
        &failed.execution,
        Execution::Failure { rule, detail, .. }
            if rule == "produce.error" && detail.contains("provider offline")
    ));
    assert!(session.acta.contains(&failed.id));
    assert_eq!(failed.metadata.cost_micros, 9);
    assert_eq!(failed.metadata.tool_calls.len(), 1);
    assert_eq!(
        failed.metadata.tool_calls[0].pinned_result,
        "partial result"
    );
}

struct SlowSuccess;

#[async_trait]
impl Propose for SlowSuccess {
    async fn propose(&self, _: &Context, _: Option<usize>) -> Result<String, ProduceError> {
        tokio::time::sleep(Duration::from_millis(250)).await;
        serde_json::to_string(&Artifact::Thought(Thought {
            text: "late".into(),
        }))
        .map_err(|error| ProduceError::Other(error.to_string()))
    }
}

#[tokio::test]
async fn wall_clock_overrun_is_recorded_as_failure() {
    let producer = Arc::new(SlowSuccess);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline::new(
        vec![PipelineNode::Block(BlockType::Thought)],
        Budget::bounded(10, 0, Duration::from_millis(100)).unwrap(),
        0,
    )
    .expect("valid pipeline");

    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run("main", &pipeline)
        .await;
    assert!(matches!(result, Err(EngineError::BudgetExhausted)));
    let failed = store.acta().next().unwrap();
    assert!(matches!(
        &failed.execution,
        Execution::Failure { rule, detail, .. }
            if rule == "budget.exhausted" && detail.contains("wall-clock")
    ));
    assert!(failed.metadata.raw_rejected.is_none());
}

struct OneFanOutCallFails;

#[async_trait]
impl Propose for OneFanOutCallFails {
    async fn propose(&self, _: &Context, sample: Option<usize>) -> Result<String, ProduceError> {
        if sample == Some(1) {
            return Err(ProduceError::Other("draw failed".into()));
        }
        serde_json::to_string(&Artifact::Thought(Thought {
            text: format!("draw-{sample:?}"),
        }))
        .map_err(|error| ProduceError::Other(error.to_string()))
    }
}

#[tokio::test]
async fn fan_out_records_every_spawned_result_when_one_call_fails() {
    let producer = Arc::new(OneFanOutCallFails);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline::new(
        vec![PipelineNode::FanOut {
            block: BlockType::Thought,
            samples: 3,
            strategy: Strategy::Rank,
        }],
        Budget::bounded(10, 0, Duration::from_secs(1)).unwrap(),
        0,
    )
    .expect("valid pipeline");

    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run("main", &pipeline)
        .await;
    assert!(matches!(result, Err(EngineError::Produce(_))));
    assert_eq!(store.acta().count(), 3);
    assert_eq!(
        store
            .acta()
            .filter(|actum| matches!(actum.execution, Execution::Success))
            .count(),
        2
    );
    assert_eq!(
        store
            .acta()
            .filter(|actum| matches!(actum.execution, Execution::Failure { .. }))
            .count(),
        1
    );
    assert_eq!(session.acta.len(), 3);
    assert_eq!(session.branches["main"], ActId::root());
}

struct PrefetchFailureThenSuccess;

#[async_trait]
impl acta_boundary::StringPropose for PrefetchFailureThenSuccess {
    async fn propose_str(&self, _: &str, _: Option<usize>) -> Result<String, ProduceError> {
        unreachable!("metadata-aware path is used")
    }

    async fn propose_with_metadata(
        &self,
        prompt: &str,
        _: Option<usize>,
    ) -> Result<acta_boundary::StringProposal, ProduceError> {
        let context: Context =
            serde_json::from_str(prompt).map_err(|error| ProduceError::Other(error.to_string()))?;
        match context.move_.block {
            BlockType::Thought => Err(ProduceError::Other("first prefetched call failed".into())),
            BlockType::Assumption => Ok(acta_boundary::StringProposal {
                raw: serde_json::to_string(&Artifact::Assumption(Assumption {
                    premise: "record me".into(),
                    scope: "graph layer".into(),
                }))
                .unwrap(),
                cost_micros: 17,
                tool_calls: vec![],
            }),
            block => Err(ProduceError::Other(format!("unexpected block {block:?}"))),
        }
    }
}

#[tokio::test]
async fn graph_records_every_prefetched_result_before_returning_an_error() {
    use std::collections::BTreeSet;

    let producer = Arc::new(PrefetchFailureThenSuccess);
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let graph = PipelineGraph {
        nodes: vec![
            PipelineGraphNode {
                id: "a-failure".into(),
                node: PipelineNode::Block(BlockType::Thought),
                after: BTreeSet::new(),
            },
            PipelineGraphNode {
                id: "b-success".into(),
                node: PipelineNode::Block(BlockType::Assumption),
                after: BTreeSet::new(),
            },
        ],
    };
    let budget = Budget::bounded(10, 0, Duration::from_secs(1)).unwrap();

    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run_graph("main", &graph, &budget, 0)
        .await;

    assert!(matches!(result, Err(EngineError::Produce(_))));
    assert_eq!(store.acta().count(), 2);
    assert_eq!(session.acta.len(), 2);
    let success = store
        .acta()
        .find(|actum| matches!(actum.execution, Execution::Success))
        .unwrap();
    assert_eq!(success.block_type(), BlockType::Assumption);
    assert_eq!(success.metadata.cost_micros, 17);
    assert!(success.metadata.tool_calls.is_empty());
    assert_eq!(session.branches["main-b-success"], success.id);
}

struct PartialFanOutFailure {
    sample_zero_calls: AtomicUsize,
}

#[async_trait]
impl Propose for PartialFanOutFailure {
    async fn propose(
        &self,
        context: &Context,
        sample: Option<usize>,
    ) -> Result<String, ProduceError> {
        match context.move_.block {
            BlockType::Thought => serde_json::to_string(&Artifact::Thought(Thought {
                text: "setup".into(),
            }))
            .map_err(|error| ProduceError::Other(error.to_string())),
            BlockType::Claim => serde_json::to_string(&Artifact::Claim(Claim {
                statement: "claim".into(),
                refuted_by: "counter".into(),
            }))
            .map_err(|error| ProduceError::Other(error.to_string())),
            BlockType::Decision if sample == Some(0) => {
                if self.sample_zero_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok("not-json".into())
                } else {
                    serde_json::to_string(&Artifact::Decision(Decision {
                        question: "q".into(),
                        choice: "a".into(),
                        rationale: "r".into(),
                        resolves: vec![],
                        route: Route::Continue,
                    }))
                    .map_err(|error| ProduceError::Other(error.to_string()))
                }
            }
            BlockType::Decision if sample == Some(1) => Ok("not-json".into()),
            _ => Err(ProduceError::Other("unexpected proposal".into())),
        }
    }
}

#[tokio::test]
async fn failed_fan_out_does_not_advance_branch_to_retry_sibling() {
    let producer = Arc::new(PartialFanOutFailure {
        sample_zero_calls: AtomicUsize::new(0),
    });
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    let cache = InMemoryProposeCache::default();
    let pipeline = ExecutablePipeline::new(
        vec![
            PipelineNode::Block(BlockType::Thought),
            PipelineNode::Block(BlockType::Claim),
            PipelineNode::FanOut {
                block: BlockType::Decision,
                samples: 2,
                strategy: Strategy::Vote,
            },
        ],
        Budget::bounded(20, 0, Duration::from_secs(10)).unwrap(),
        1,
    )
    .expect("valid pipeline");
    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .unwrap()
        .run("main", &pipeline)
        .await;
    assert!(matches!(result, Err(EngineError::Reject(_))));
    let tip = session.branches.get("main").unwrap();
    assert_eq!(
        store.get(tip).map(Actum::block_type),
        Some(BlockType::Claim)
    );
}
