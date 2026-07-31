use acta_core::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct View {
    blocks: BTreeMap<ActId, BlockType>,
    parents: BTreeMap<ActId, ActId>,
}
impl ValidationView for View {
    fn block_of(&self, id: &ActId) -> Option<BlockType> {
        self.blocks.get(id).copied()
    }
    fn parent_of(&self, id: &ActId) -> Option<ActId> {
        self.parents.get(id).cloned()
    }
}
fn id(value: &str) -> ActId {
    ActId(value.into())
}
fn context(block: BlockType, exhibits: Vec<(ActId, BlockType)>) -> Context {
    Context {
        goal: "goal".into(),
        move_: Move {
            block,
            instruction: "move".into(),
        },
        material: exhibits
            .into_iter()
            .map(|(id, block)| Exhibit {
                id,
                block,
                content: "content".into(),
                role: ExhibitRole::TargetCandidate,
            })
            .collect(),
        obligations: serde_json::json!({}),
    }
}

#[test]
fn closure_precedes_integrity_even_for_colliding_id() {
    let target = id("real-but-hidden");
    let view = View {
        blocks: BTreeMap::from([(target.clone(), BlockType::Claim)]),
        ..View::default()
    };
    let projection = apply(
        &Projection::new("goal"),
        &target,
        &Artifact::Claim(Claim {
            statement: "s".into(),
            refuted_by: "r".into(),
        }),
    );
    let artifact = Artifact::Critique(Critique {
        target,
        objection: "o".into(),
        severity: Severity::Weakening,
    });
    let error = validate(
        &artifact,
        BlockType::Critique,
        &context(BlockType::Critique, vec![]),
        &projection,
        &view,
        &ActId::root(),
    )
    .unwrap_err();
    assert_eq!(error.rule, "ref.closure");
}

#[test]
fn rejects_wrong_target_type_and_empty_content() {
    let target = id("target");
    let view = View {
        blocks: BTreeMap::from([(target.clone(), BlockType::Assumption)]),
        ..View::default()
    };
    let projection = apply(
        &Projection::new("goal"),
        &target,
        &Artifact::Assumption(Assumption {
            premise: "p".into(),
            scope: "s".into(),
        }),
    );
    let artifact = Artifact::Test(Test {
        target: target.clone(),
        procedure: "p".into(),
        pass_condition: "c".into(),
    });
    let error = validate(
        &artifact,
        BlockType::Test,
        &context(BlockType::Test, vec![(target, BlockType::Assumption)]),
        &projection,
        &view,
        &ActId::root(),
    )
    .unwrap_err();
    assert_eq!(error.rule, "ref.type");

    let empty = Artifact::Claim(Claim {
        statement: "statement".into(),
        refuted_by: " ".into(),
    });
    let error = validate(
        &empty,
        BlockType::Claim,
        &context(BlockType::Claim, vec![]),
        &projection,
        &view,
        &ActId::root(),
    )
    .unwrap_err();
    assert_eq!(error.rule, "content.presence");
    assert_eq!(error.field, "refuted_by");
}

#[test]
fn counterexample_requires_a_concrete_instance_and_contradiction() {
    let target = id("claim");
    let view = View {
        blocks: BTreeMap::from([(target.clone(), BlockType::Claim)]),
        ..View::default()
    };
    let projection = apply(
        &Projection::new("goal"),
        &target,
        &Artifact::Claim(Claim {
            statement: "all swans are white".into(),
            refuted_by: "a non-white swan".into(),
        }),
    );
    let artifact = Artifact::CounterExample(CounterExample {
        target: target.clone(),
        case: ConcreteCase {
            instance: "a photographed black swan".into(),
            contradiction: " ".into(),
        },
    });
    let error = validate(
        &artifact,
        BlockType::CounterExample,
        &context(
            BlockType::CounterExample,
            vec![(target, BlockType::Claim)],
        ),
        &projection,
        &view,
        &ActId::root(),
    )
    .unwrap_err();
    assert_eq!(error.field, "case.contradiction");
}

#[test]
fn evidence_requires_typed_nonempty_unique_provenance() {
    let test = id("test");
    let view = View {
        blocks: BTreeMap::from([(test.clone(), BlockType::Test)]),
        ..View::default()
    };
    let mut projection = Projection::new("goal");
    projection = apply(
        &projection,
        &id("claim"),
        &Artifact::Claim(Claim {
            statement: "s".into(),
            refuted_by: "r".into(),
        }),
    );
    projection = apply(
        &projection,
        &test,
        &Artifact::Test(Test {
            target: id("claim"),
            procedure: "p".into(),
            pass_condition: "c".into(),
        }),
    );
    let mut artifact = Artifact::Evidence(Evidence {
        test: test.clone(),
        observation: "o".into(),
        source: vec![],
        outcome: Outcome::Pass,
    });
    let ctx = context(BlockType::Evidence, vec![(test, BlockType::Test)]);
    let error = validate(
        &artifact,
        BlockType::Evidence,
        &ctx,
        &projection,
        &view,
        &ActId::root(),
    )
    .unwrap_err();
    assert_eq!(error.rule, "evidence.source");

    if let Artifact::Evidence(evidence) = &mut artifact {
        evidence.source = vec![
            EvidenceSource::Dataset { name: "d".into() },
            EvidenceSource::Dataset { name: "d".into() },
        ];
    }
    assert_eq!(
        validate(
            &artifact,
            BlockType::Evidence,
            &ctx,
            &projection,
            &view,
            &ActId::root(),
        )
        .unwrap_err()
        .rule,
        "evidence.source"
    );
}

#[test]
fn rejects_malformed_enum_and_tag() {
    let raw = r#"{"block":"evidence","payload":{"test":"x","observation":"o","source":"s","outcome":"maybe"}}"#;
    let error = parse_and_validate(
        raw,
        BlockType::Evidence,
        &context(BlockType::Evidence, vec![]),
        &Projection::new("goal"),
        &View::default(),
        &ActId::root(),
    )
    .unwrap_err();
    assert_eq!(error.rule, "parse.json");

    let artifact = Artifact::Thought(Thought { text: "x".into() });
    let error = validate(
        &artifact,
        BlockType::Claim,
        &context(BlockType::Claim, vec![]),
        &Projection::new("goal"),
        &View::default(),
        &ActId::root(),
    )
    .unwrap_err();
    assert_eq!(error.rule, "tag.coherence");
}

#[test]
fn goto_must_be_ancestor() {
    let jump = id("other-branch");
    let artifact = Artifact::Decision(Decision {
        question: "q".into(),
        choice: "c".into(),
        rationale: "r".into(),
        resolves: vec![],
        route: Route::GoTo(jump.clone()),
    });
    let error = validate(
        &artifact,
        BlockType::Decision,
        &context(BlockType::Decision, vec![(jump, BlockType::Thought)]),
        &Projection::new("goal"),
        &View::default(),
        &id("parent"),
    )
    .unwrap_err();
    assert_eq!(error.rule, "route.ancestor");
}

#[test]
fn goto_accepts_root_as_an_ancestor_position() {
    let parent = id("parent");
    let root = ActId::root();
    let artifact = Artifact::Decision(Decision {
        question: "q".into(),
        choice: "c".into(),
        rationale: "r".into(),
        resolves: vec![],
        route: Route::GoTo(root.clone()),
    });
    let view = View {
        parents: BTreeMap::from([(parent.clone(), root.clone())]),
        ..View::default()
    };

    validate(
        &artifact,
        BlockType::Decision,
        &context(BlockType::Decision, vec![(root, BlockType::Thought)]),
        &Projection::new("goal"),
        &view,
        &parent,
    )
    .unwrap();
}

#[test]
fn aggregate_distribution_must_be_total() {
    let parent = id("parent");
    let sibling = id("sibling");
    let view = View {
        blocks: BTreeMap::from([(sibling.clone(), BlockType::Thought)]),
        parents: BTreeMap::from([(sibling.clone(), parent.clone())]),
    };
    let artifact = Artifact::Aggregate(Aggregate {
        strategy: Strategy::Union,
        result: Box::new(Artifact::Thought(Thought { text: "x".into() })),
        siblings: vec![sibling.clone()],
        distribution: BTreeMap::new(),
    });
    let error = validate(
        &artifact,
        BlockType::Aggregate,
        &context(BlockType::Aggregate, vec![(sibling, BlockType::Thought)]),
        &Projection::new("goal"),
        &view,
        &parent,
    )
    .unwrap_err();
    assert_eq!(error.rule, "distribution.total");
}

#[test]
fn aggregate_strategy_contracts_are_enforced() {
    let parent = id("parent");
    let sibling = id("sibling");
    let view = View {
        blocks: BTreeMap::from([(sibling.clone(), BlockType::Thought)]),
        parents: BTreeMap::from([(sibling.clone(), parent.clone())]),
    };
    let artifact = Artifact::Aggregate(Aggregate {
        strategy: Strategy::Vote,
        result: Box::new(Artifact::Thought(Thought { text: "x".into() })),
        siblings: vec![sibling.clone()],
        distribution: BTreeMap::from([(sibling.clone(), "x".into())]),
    });
    let error = validate(
        &artifact,
        BlockType::Aggregate,
        &context(BlockType::Aggregate, vec![(sibling, BlockType::Thought)]),
        &Projection::new("goal"),
        &view,
        &parent,
    )
    .unwrap_err();
    assert_eq!(error.rule, "aggregate.strategy");
}

#[test]
fn output_grounds_require_actual_decision_acta() {
    let aggregate_id = id("aggregate");
    let view = View {
        blocks: BTreeMap::from([(aggregate_id.clone(), BlockType::Aggregate)]),
        ..View::default()
    };
    let artifact = Artifact::Output(Output {
        deliverable: "answer".into(),
        grounds: vec![aggregate_id.clone()],
    });
    let error = validate(
        &artifact,
        BlockType::Output,
        &context(
            BlockType::Output,
            vec![(aggregate_id, BlockType::Aggregate)],
        ),
        &Projection::new("goal"),
        &view,
        &ActId::root(),
    )
    .unwrap_err();
    assert_eq!(error.rule, "ref.type");
}

#[test]
fn aggregate_siblings_must_be_distinct() {
    let parent = id("parent");
    let sibling = id("sibling");
    let view = View {
        blocks: BTreeMap::from([(sibling.clone(), BlockType::Thought)]),
        parents: BTreeMap::from([(sibling.clone(), parent.clone())]),
    };
    let artifact = Artifact::Aggregate(Aggregate {
        strategy: Strategy::Union,
        result: Box::new(Artifact::Thought(Thought { text: "x".into() })),
        siblings: vec![sibling.clone(), sibling.clone()],
        distribution: BTreeMap::from([(sibling.clone(), "x".into())]),
    });
    let error = validate(
        &artifact,
        BlockType::Aggregate,
        &context(BlockType::Aggregate, vec![(sibling, BlockType::Thought)]),
        &Projection::new("goal"),
        &view,
        &parent,
    )
    .unwrap_err();
    assert_eq!(error.rule, "aggregate.siblings");
}

#[test]
fn nested_aggregate_result_is_validated_recursively() {
    let parent = id("parent");
    let inner_sibling = id("inner-sibling");
    let outer_sibling = id("outer-sibling");
    let view = View {
        blocks: BTreeMap::from([
            (inner_sibling.clone(), BlockType::Thought),
            (outer_sibling.clone(), BlockType::Aggregate),
        ]),
        parents: BTreeMap::from([
            (inner_sibling.clone(), parent.clone()),
            (outer_sibling.clone(), parent.clone()),
        ]),
    };
    let inner = Artifact::Aggregate(Aggregate {
        strategy: Strategy::Union,
        result: Box::new(Artifact::Thought(Thought {
            text: "joined".into(),
        })),
        siblings: vec![inner_sibling.clone()],
        distribution: BTreeMap::from([(inner_sibling.clone(), "class".into())]),
    });
    let artifact = Artifact::Aggregate(Aggregate {
        strategy: Strategy::Rank,
        result: Box::new(inner),
        siblings: vec![outer_sibling.clone()],
        distribution: BTreeMap::from([(outer_sibling.clone(), "1".into())]),
    });
    validate(
        &artifact,
        BlockType::Aggregate,
        &context(
            BlockType::Aggregate,
            vec![
                (inner_sibling, BlockType::Thought),
                (outer_sibling, BlockType::Aggregate),
            ],
        ),
        &Projection::new("goal"),
        &view,
        &parent,
    )
    .unwrap();
}
