use acta_boundary::*;
use acta_core::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct View {
    blocks: BTreeMap<ActId, BlockType>,
}
impl ValidationView for View {
    fn block_of(&self, id: &ActId) -> Option<BlockType> {
        self.blocks.get(id).copied()
    }
    fn parent_of(&self, _: &ActId) -> Option<ActId> {
        None
    }
}

#[test]
fn render_selects_active_target_candidates() {
    let id = ActId("claim".into());
    let p = apply(
        &Projection::new("goal"),
        &id,
        &Artifact::Claim(Claim {
            statement: "statement".into(),
            refuted_by: "counter".into(),
        }),
    );
    let context = render_active(&p, BlockType::Critique);
    assert_eq!(context.material.len(), 1);
    assert_eq!(context.material[0].id, id);
    assert_eq!(context.material[0].role, ExhibitRole::TargetCandidate);
    assert!(context.obligations.is_object());
    assert!(serialize(&context).contains("statement"));
}

#[test]
fn human_injection_uses_the_same_validation_path() {
    let raw = serde_json::to_string(&Artifact::Claim(Claim {
        statement: "statement".into(),
        refuted_by: "counter".into(),
    }))
    .unwrap();
    let context = render_active(&Projection::new("goal"), BlockType::Claim);
    let (artifact, metadata) = human_artifact(
        &raw,
        BlockType::Claim,
        &context,
        &Projection::new("goal"),
        &View::default(),
        &ActId::root(),
    )
    .unwrap();
    assert_eq!(artifact.block(), BlockType::Claim);
    assert_eq!(metadata.producer, ProducerKind::Human);
}

#[test]
fn deterministic_union_rejects_non_commuting_artifacts() {
    let decision = Artifact::Decision(Decision {
        question: "q".into(),
        choice: "c".into(),
        rationale: "r".into(),
        resolves: vec![],
        route: Route::Continue,
    });
    assert!(aggregate_union(&[(ActId("d".into()), decision)]).is_err());
}

#[test]
fn deterministic_union_combines_all_evidence_content() {
    let test = ActId("test".into());
    let evidence = |observation: &str, source: &str| {
        Artifact::Evidence(Evidence {
            test: test.clone(),
            observation: observation.into(),
            source: source.into(),
            outcome: Outcome::Pass,
        })
    };
    let aggregate = aggregate_union(&[
        (ActId("a".into()), evidence("one", "source-a")),
        (ActId("b".into()), evidence("two", "source-b")),
    ])
    .unwrap();
    let Artifact::Aggregate(value) = aggregate else {
        panic!("aggregate")
    };
    let Artifact::Evidence(result) = *value.result else {
        panic!("evidence")
    };
    assert!(result.observation.contains("one"));
    assert!(result.observation.contains("two"));
    assert!(result.source.contains("source-a"));
    assert!(result.source.contains("source-b"));
}

#[test]
fn budgeted_render_limits_material_and_preserves_target_priority() {
    let mut p = Projection::new("goal");
    let background = ActId("background".into());
    let target = ActId("target".into());
    p.aggregations.insert(
        background,
        Artifact::Claim(Claim {
            statement: "x".repeat(100),
            refuted_by: "y".into(),
        }),
    );
    let claim = Artifact::Claim(Claim {
        statement: "important".into(),
        refuted_by: "counter".into(),
    });
    p.active.claims.insert(target.clone(), claim);
    let context = render_active_budgeted(&p, BlockType::Critique, 4);
    assert_eq!(context.material.len(), 1);
    assert_eq!(context.material[0].id, target);
    assert!(context.material[0].content.len() <= 16);
}

#[test]
fn deterministic_union_is_order_insensitive() {
    let left_id = ActId("left".into());
    let right_id = ActId("right".into());
    let left = Artifact::Thought(Thought {
        text: "alpha".into(),
    });
    let right = Artifact::Thought(Thought {
        text: "beta".into(),
    });
    let forward = aggregate_union(&[
        (left_id.clone(), left.clone()),
        (right_id.clone(), right.clone()),
    ])
    .unwrap();
    let reverse = aggregate_union(&[(right_id, right), (left_id, left)]).unwrap();
    let (Artifact::Aggregate(forward), Artifact::Aggregate(reverse)) = (forward, reverse) else {
        panic!("aggregate")
    };
    assert_eq!(forward.result, reverse.result);
}
