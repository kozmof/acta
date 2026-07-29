use acta_core::*;
use acta_store::*;

#[test]
fn branches_refold_without_leaking() {
    let mut store = MemoryStore::new();
    let base = Actum::success(
        ActId::root(),
        "base".into(),
        Artifact::Claim(Claim {
            statement: "base".into(),
            refuted_by: "counter".into(),
        }),
        None,
        Metadata::default(),
        0,
    );
    store.append(base.clone()).unwrap();
    let left = Actum::success(
        base.id.clone(),
        "left".into(),
        Artifact::Assumption(Assumption {
            premise: "left".into(),
            scope: "branch".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    let right = Actum::success(
        base.id,
        "right".into(),
        Artifact::Hypothesis(Hypothesis {
            explanation: "right".into(),
            predicts: "signal".into(),
        }),
        None,
        Metadata::default(),
        2,
    );
    store.append(left.clone()).unwrap();
    store.append(right.clone()).unwrap();
    let lp = project(&store, &Projection::new("goal"), &left.id).unwrap();
    let rp = project(&store, &Projection::new("goal"), &right.id).unwrap();
    assert_eq!(lp.active.assumptions.len(), 1);
    assert!(lp.active.hypotheses.is_empty());
    assert_eq!(rp.active.hypotheses.len(), 1);
    assert!(rp.active.assumptions.is_empty());
}

#[test]
fn store_requires_same_fiber_ancestor_revisions() {
    let mut store = MemoryStore::new();
    let old = Actum::success(
        ActId::root(),
        "old".into(),
        Artifact::Thought(Thought { text: "old".into() }),
        None,
        Metadata::default(),
        10,
    );
    store.append(old.clone()).unwrap();
    let intermediate = Actum::success(
        old.id.clone(),
        "intermediate".into(),
        Artifact::Thought(Thought {
            text: "between".into(),
        }),
        None,
        Metadata::default(),
        11,
    );
    store.append(intermediate.clone()).unwrap();

    for (timestamp, text) in [(12, "left"), (13, "right")] {
        let revision = Actum::success(
            intermediate.id.clone(),
            format!("revision-{text}"),
            Artifact::Thought(Thought { text: text.into() }),
            Some(old.id.clone()),
            Metadata::default(),
            timestamp,
        );
        store.append(revision).unwrap();
    }

    let wrong_block = Actum::success(
        intermediate.id.clone(),
        "wrong-block".into(),
        Artifact::Assumption(Assumption {
            premise: "p".into(),
            scope: "s".into(),
        }),
        Some(old.id.clone()),
        Metadata::default(),
        14,
    );
    assert!(matches!(
        store.append(wrong_block),
        Err(StoreError::SupersedesBlockMismatch { .. })
    ));

    let missing = Actum::success(
        ActId::root(),
        "missing".into(),
        Artifact::Thought(Thought { text: "new".into() }),
        Some(ActId("unknown".into())),
        Metadata::default(),
        15,
    );
    assert!(matches!(
        store.append(missing),
        Err(StoreError::MissingSupersedes(_))
    ));

    let unrelated = Actum::success(
        ActId::root(),
        "unrelated".into(),
        Artifact::Thought(Thought {
            text: "other branch".into(),
        }),
        None,
        Metadata::default(),
        16,
    );
    store.append(unrelated.clone()).unwrap();
    let wrong_position = Actum::success(
        unrelated.id,
        "wrong-position".into(),
        Artifact::Thought(Thought { text: "new".into() }),
        Some(old.id),
        Metadata::default(),
        17,
    );
    assert!(matches!(
        store.append(wrong_position),
        Err(StoreError::SupersedesNotAncestor { .. })
    ));
}

#[test]
fn store_rejects_semantically_invalid_artifacts() {
    let mut store = MemoryStore::new();
    let invalid = Actum::success(
        ActId::root(),
        "invalid".into(),
        Artifact::Claim(Claim {
            statement: "".into(),
            refuted_by: "counter".into(),
        }),
        None,
        Metadata::default(),
        20,
    );
    assert!(matches!(
        store.append(invalid),
        Err(StoreError::Semantic(Reject { rule, .. })) if rule == "content.presence"
    ));
}

#[test]
fn store_reconstructs_recorded_visibility_for_ref_closure() {
    let mut store = MemoryStore::new();
    let first = Actum::success(
        ActId::root(),
        "first".into(),
        Artifact::Claim(Claim {
            statement: "a long first claim".into(),
            refuted_by: "x".into(),
        }),
        None,
        Metadata::default(),
        30,
    );
    store.append(first.clone()).unwrap();
    let second = Actum::success(
        first.id.clone(),
        "second".into(),
        Artifact::Claim(Claim {
            statement: "a long second claim".into(),
            refuted_by: "y".into(),
        }),
        None,
        Metadata::default(),
        31,
    );
    store.append(second.clone()).unwrap();
    let projection = project(&store, &Projection::new("goal"), &second.id).unwrap();
    let context = acta_boundary::render_active_budgeted(&projection, BlockType::Critique, 1);
    assert_eq!(context.material.len(), 1);
    let hidden = [first.id.clone(), second.id.clone()]
        .into_iter()
        .find(|id| !context.material.iter().any(|item| &item.id == id))
        .unwrap();
    let metadata = Metadata {
        token_budget: Some(1),
        ..Metadata::default()
    };
    let critique = Actum::success(
        second.id,
        "critique".into(),
        Artifact::Critique(Critique {
            target: hidden,
            objection: "hidden target".into(),
            severity: Severity::Weakening,
        }),
        None,
        metadata,
        32,
    );
    assert!(matches!(
        store.append(critique),
        Err(StoreError::Semantic(Reject { rule, .. })) if rule == "ref.closure"
    ));
}

#[test]
fn store_rejects_incomplete_stage_metadata() {
    let mut metadata = Metadata::default();
    metadata.stages.render.clear();
    let actum = Actum::success(
        ActId::root(),
        "bad-metadata".into(),
        Artifact::Thought(Thought {
            text: "note".into(),
        }),
        None,
        metadata,
        33,
    );
    assert!(matches!(
        MemoryStore::new().append(actum),
        Err(StoreError::Metadata(_))
    ));
}

#[test]
fn root_binding_and_session_positions_are_checked() {
    let mut store = MemoryStore::with_root(Projection::new("original"));
    let actum = Actum::success(
        ActId::root(),
        "input".into(),
        Artifact::Thought(Thought {
            text: "note".into(),
        }),
        None,
        Metadata::default(),
        40,
    );
    store.append(actum.clone()).unwrap();
    assert!(matches!(
        store.bind_root_projection(Projection::new("changed")),
        Err(StoreError::RootImmutable)
    ));

    let mut session = Session::new("goal");
    assert!(matches!(
        session.branch("bad", ActId("missing".into())),
        Err(StoreError::UnknownPosition(_))
    ));
    session.record(&actum);
    session.branch("valid", actum.id.clone()).unwrap();
    assert!(matches!(
        move_branch_cursor(&mut session, "valid", &actum.id, ActId("missing".into())),
        Err(StoreError::UnknownPosition(_))
    ));
}

#[test]
fn store_rejects_unknown_parse_and_serialize_versions() {
    for stage in ["parse", "serialize"] {
        let mut metadata = Metadata::default();
        if stage == "parse" {
            metadata.stages.parse = "unknown".into();
        } else {
            metadata.stages.serialize = "unknown".into();
        }
        let actum = Actum::success(
            ActId::root(),
            stage.into(),
            Artifact::Thought(Thought {
                text: "note".into(),
            }),
            None,
            metadata,
            41,
        );
        let result = MemoryStore::new().append(actum);
        assert!(matches!(
            result,
            Err(StoreError::ParsePolicy(_)) | Err(StoreError::SerializePolicy(_))
        ));
    }

    let mut metadata = Metadata::default();
    metadata.stages.render = "unknown".into();
    let failed = Actum::failure(
        ActId::root(),
        "failed-render".into(),
        BlockType::Thought,
        Reject {
            rule: "parse.json".into(),
            field: "$".into(),
            detail: "bad".into(),
        },
        metadata,
        42,
    );
    assert!(matches!(
        MemoryStore::new().append(failed),
        Err(StoreError::RenderPolicy(_))
    ));
}

#[test]
fn store_verifies_recorded_proposal_input_hash() {
    let projection = Projection::default();
    let context = acta_boundary::render_trace_budgeted(
        &MemoryStore::new(),
        &projection,
        &ActId::root(),
        BlockType::Thought,
        0,
    );
    let mut metadata = Metadata {
        producer: ProducerKind::Mock,
        ..Metadata::default()
    };
    metadata.proposal_input = Some(ProposalInputProof {
        context_digest: canonical_hash(&context),
        sample_index: None,
    });
    let actum = Actum::success(
        ActId::root(),
        "forged-input-hash".into(),
        Artifact::Thought(Thought {
            text: "note".into(),
        }),
        None,
        metadata,
        50,
    );
    assert!(matches!(
        MemoryStore::new().append(actum),
        Err(StoreError::InputHashMismatch)
    ));
}
