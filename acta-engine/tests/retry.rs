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
use std::time::Duration;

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
    let pipeline = ExecutablePipeline {
        nodes: vec![PipelineNode::Block(BlockType::Thought)],
        budget: Budget::bounded(10, 0, Duration::from_secs(10)).unwrap(),
        max_retries: 1,
    };
    let report = Scheduler::new(&mut store, &mut session, producer, &cache)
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
    assert_eq!(failed.block(), Some(BlockType::Thought));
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
        budget: Budget::bounded(20, 0, Duration::from_secs(10)).unwrap(),
        max_retries: 1,
    };
    let result = Scheduler::new(&mut store, &mut session, producer, &cache)
        .run("main", &pipeline)
        .await;
    assert!(matches!(result, Err(EngineError::Reject(_))));
    let tip = session.branches.get("main").unwrap();
    assert_eq!(
        store.get(tip).and_then(Actum::block),
        Some(BlockType::Claim)
    );
}
