use acta_boundary::MockProducer;
use acta_core::*;
use acta_engine::*;
use acta_store::{MemoryStore, Session};
use std::collections::BTreeMap;
use std::sync::Arc;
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
}
