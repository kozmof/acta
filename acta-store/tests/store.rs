use acta_core::*;
use acta_store::*;
use std::sync::Arc;

#[test]
fn non_evidence_artifacts_may_record_pinned_tool_calls() {
    let mut store = MemoryStore::new();
    let mut actum = Actum::success(
        ActId::root(),
        "tool-assisted-thought".into(),
        Artifact::Thought(Thought {
            text: "The pinned result informed this exploration.".into(),
        }),
        None,
        Metadata {
            tool_calls: vec![ToolCall {
                id: "search-1".into(),
                name: "search".into(),
                input: "query".into(),
                pinned_result: "result".into(),
            }],
            ..Metadata::default()
        },
        0,
    );
    append_fixture(&mut store, &mut actum);
    assert_eq!(store.get(&actum.id).unwrap().metadata.tool_calls.len(), 1);
}

fn prepare_fixture<S: ActaStore>(store: &S, actum: &mut Actum) {
    let projection = if let Some(old) = &actum.supersedes {
        let projection = parent_path(store, &actum.parent)
            .unwrap()
            .into_iter()
            .filter(|ancestor| &ancestor.id != old)
            .fold(store.root_projection().clone(), |projection, ancestor| {
                apply_actum(&projection, ancestor).unwrap()
            });
        mark_superseded(&projection, [old.clone()])
    } else {
        project(store, store.root_projection(), &actum.parent).unwrap()
    };
    let context = acta_core::render_trace_budgeted(
        store,
        &projection,
        &actum.parent,
        actum.block_type(),
        actum.metadata.token_budget.unwrap_or(0),
    )
    .unwrap();
    let nonce = actum.input_hash.clone();
    let mut metadata = actum.metadata.clone();
    let kind = if precondition_satisfied(actum.block_type(), &context) {
        InputKind::Proposal
    } else {
        // Some low-level store fixtures deliberately construct isolated
        // positions; identify those as synthetic visibility replays.
        InputKind::VisibilityReplay
    };
    metadata.input_identity = Some(InputIdentity::new(kind, &context, &nonce));
    let input = input_hash(actum.block_type(), &projection, &metadata).unwrap();
    *actum = Actum::success(
        actum.parent.clone(),
        input,
        actum.artifact.clone().unwrap(),
        actum.supersedes.clone(),
        metadata,
        actum.timestamp_ms,
    );
}

fn append_fixture<S: ActaStore>(store: &mut S, actum: &mut Actum) {
    prepare_fixture(store, actum);
    store.append(Arc::new(actum.clone())).unwrap();
}

#[test]
fn jsonl_writers_refresh_before_validating() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("trace.jsonl");
    let mut first = JsonlStore::open(&path).unwrap();
    let mut second = JsonlStore::open(&path).unwrap();

    let mut actum = Actum::success(
        ActId::root(),
        "shared".into(),
        Artifact::Thought(Thought {
            text: "written once".into(),
        }),
        None,
        Metadata::default(),
        0,
    );
    prepare_fixture(&first, &mut actum);
    first.append(Arc::new(actum.clone())).unwrap();

    assert!(matches!(
        second.append(Arc::new(actum.clone())),
        Err(StoreError::Duplicate(id)) if id == actum.id
    ));
    assert_eq!(second.ids(), vec![actum.id.clone()]);
    assert_eq!(JsonlStore::open(&path).unwrap().ids(), vec![actum.id]);
}

#[test]
fn branches_refold_without_leaking() {
    let mut store = MemoryStore::new();
    let mut base = Actum::success(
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
    append_fixture(&mut store, &mut base);
    let mut left = Actum::success(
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
    let mut right = Actum::success(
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
    append_fixture(&mut store, &mut left);
    append_fixture(&mut store, &mut right);
    let lp = project(&store, &Projection::new("goal"), &left.id).unwrap();
    let rp = project(&store, &Projection::new("goal"), &right.id).unwrap();
    assert_eq!(lp.active.assumptions.len(), 1);
    assert!(lp.active.hypotheses.is_empty());
    assert_eq!(rp.active.hypotheses.len(), 1);
    assert!(rp.active.assumptions.is_empty());
}

#[test]
fn every_head_replays_against_its_session() {
    let mut store = MemoryStore::new();
    let mut session = Session::new("goal");
    store.bind_root_projection(session.root().clone()).unwrap();
    let mut base = Actum::success(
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
    prepare_fixture(&store, &mut base);
    append_to_branch(&mut session, &mut store, "main", Arc::new(base.clone())).unwrap();
    let mut left = Actum::success(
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
    let mut right = Actum::success(
        base.id.clone(),
        "right".into(),
        Artifact::Hypothesis(Hypothesis {
            explanation: "right".into(),
            predicts: "signal".into(),
        }),
        None,
        Metadata::default(),
        2,
    );
    prepare_fixture(&store, &mut left);
    append_to_branch(&mut session, &mut store, "main", Arc::new(left.clone())).unwrap();
    session.branch("side", base.id).unwrap();
    prepare_fixture(&store, &mut right);
    append_to_branch(&mut session, &mut store, "side", Arc::new(right.clone())).unwrap();

    let heads = verify_all_heads(&session, &store).unwrap();
    assert_eq!(heads.len(), 2);
    assert_eq!(heads[&left.id].active.assumptions.len(), 1);
    assert!(heads[&left.id].active.hypotheses.is_empty());
    assert_eq!(heads[&right.id].active.hypotheses.len(), 1);
    assert!(heads[&right.id].active.assumptions.is_empty());
}

#[test]
fn store_allows_cross_fiber_ancestor_revisions() {
    let mut store = MemoryStore::new();
    let mut old = Actum::success(
        ActId::root(),
        "old".into(),
        Artifact::Thought(Thought { text: "old".into() }),
        None,
        Metadata::default(),
        10,
    );
    append_fixture(&mut store, &mut old);
    let mut intermediate = Actum::success(
        old.id.clone(),
        "intermediate".into(),
        Artifact::Thought(Thought {
            text: "between".into(),
        }),
        None,
        Metadata::default(),
        11,
    );
    append_fixture(&mut store, &mut intermediate);

    for (timestamp, text) in [(12, "left"), (13, "right")] {
        let mut revision = Actum::success(
            intermediate.id.clone(),
            format!("revision-{text}"),
            Artifact::Thought(Thought { text: text.into() }),
            Some(old.id.clone()),
            Metadata::default(),
            timestamp,
        );
        append_fixture(&mut store, &mut revision);
    }

    let mut cross_fiber = Actum::success(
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
    prepare_fixture(&store, &mut cross_fiber);
    store.append(Arc::new(cross_fiber.clone())).unwrap();
    let projection = project(&store, store.root_projection(), &cross_fiber.id).unwrap();
    assert!(projection.active.assumptions.contains_key(&cross_fiber.id));
    assert!(projection.closed.superseded.contains(&old.id));

    let mut missing = Actum::success(
        ActId::root(),
        "missing".into(),
        Artifact::Thought(Thought { text: "new".into() }),
        Some(ActId("unknown".into())),
        Metadata::default(),
        15,
    );
    prepare_fixture(&store, &mut missing);
    assert!(matches!(
        store.append(Arc::new(missing)),
        Err(StoreError::MissingSupersedes(_))
    ));

    let mut unrelated = Actum::success(
        ActId::root(),
        "unrelated".into(),
        Artifact::Thought(Thought {
            text: "other branch".into(),
        }),
        None,
        Metadata::default(),
        16,
    );
    append_fixture(&mut store, &mut unrelated);
    let mut wrong_position = Actum::success(
        unrelated.id,
        "wrong-position".into(),
        Artifact::Thought(Thought { text: "new".into() }),
        Some(old.id),
        Metadata::default(),
        17,
    );
    prepare_fixture(&store, &mut wrong_position);
    assert!(matches!(
        store.append(Arc::new(wrong_position)),
        Err(StoreError::SupersedesNotAncestor { .. })
    ));
}

#[test]
fn store_rejects_semantically_invalid_artifacts() {
    let mut store = MemoryStore::new();
    let mut invalid = Actum::success(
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
    prepare_fixture(&store, &mut invalid);
    assert!(matches!(
        store.append(Arc::new(invalid)),
        Err(StoreError::Semantic(Reject { rule, .. })) if rule == "content.presence"
    ));
}

#[test]
fn store_reconstructs_recorded_visibility_for_ref_closure() {
    let mut store = MemoryStore::new();
    let mut first = Actum::success(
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
    append_fixture(&mut store, &mut first);
    let mut second = Actum::success(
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
    append_fixture(&mut store, &mut second);
    let projection = project(&store, &Projection::new("goal"), &second.id).unwrap();
    // Predict with the same policy the store will re-run when it validates the
    // critique below, so the budget this test derives is the budget that
    // actually applies.
    let render = |token_budget| {
        acta_core::render_trace_budgeted(
            &store,
            &projection,
            &second.id,
            BlockType::Critique,
            token_budget,
        )
        .unwrap()
    };
    let token_budget = render(0)
        .material
        .iter()
        .map(|item| item.content.len())
        .min()
        .unwrap()
        .div_ceil(4) as u64;
    let context = render(token_budget);
    assert_eq!(context.material.len(), 1);
    let hidden = [first.id.clone(), second.id.clone()]
        .into_iter()
        .find(|id| !context.material.iter().any(|item| &item.id == id))
        .unwrap();
    let metadata = Metadata {
        token_budget: Some(token_budget),
        ..Metadata::default()
    };
    let mut critique = Actum::success(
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
    prepare_fixture(&store, &mut critique);
    assert!(matches!(
        store.append(Arc::new(critique)),
        Err(StoreError::Semantic(Reject { rule, .. })) if rule == "ref.closure"
    ));
}

#[test]
fn store_rejects_incomplete_stage_metadata() {
    let mut metadata = Metadata::default();
    metadata.stages.render = "".into();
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
        MemoryStore::new().append(Arc::new(actum)),
        Err(StoreError::Metadata(_))
    ));
}

#[test]
fn root_binding_and_session_positions_are_checked() {
    let mut store = MemoryStore::with_root(Projection::new("original"));
    let mut actum = Actum::success(
        ActId::root(),
        "input".into(),
        Artifact::Thought(Thought {
            text: "note".into(),
        }),
        None,
        Metadata::default(),
        40,
    );
    append_fixture(&mut store, &mut actum);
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
        let result = MemoryStore::new().append(Arc::new(actum));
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
        MemoryStore::new().append(Arc::new(failed)),
        Err(StoreError::RenderPolicy(_))
    ));
}

#[test]
fn store_requires_and_verifies_every_live_input_identity() {
    let missing = Actum::success(
        ActId::root(),
        "missing".into(),
        Artifact::Thought(Thought {
            text: "note".into(),
        }),
        None,
        Metadata::default(),
        49,
    );
    assert!(matches!(
        MemoryStore::new().append(Arc::new(missing)),
        Err(StoreError::Metadata(detail)) if detail == "missing input identity"
    ));

    let projection = Projection::default();
    let context = acta_core::render_trace_budgeted(
        &MemoryStore::new(),
        &projection,
        &ActId::root(),
        BlockType::Thought,
        0,
    )
    .unwrap();
    let mut metadata = Metadata {
        producer: ProducerKind::Mock,
        ..Metadata::default()
    };
    metadata.input_identity = Some(InputIdentity::new(
        InputKind::Proposal,
        &context,
        &None::<usize>,
    ));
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
        MemoryStore::new().append(Arc::new(actum)),
        Err(StoreError::InputHashMismatch)
    ));
}

#[test]
fn store_rejects_pinned_tool_call_with_empty_input() {
    let mut store = MemoryStore::new();
    let mut metadata = Metadata::default();
    metadata.tool_calls.push(ToolCall {
        id: "call-1".into(),
        name: "calculator".into(),
        input: "".into(),
        pinned_result: "42".into(),
    });
    let mut actum = Actum::success(
        ActId::root(),
        "empty-tool-input".into(),
        Artifact::Thought(Thought {
            text: "note".into(),
        }),
        None,
        metadata,
        51,
    );
    prepare_fixture(&store, &mut actum);
    assert!(matches!(
        store.append(Arc::new(actum)),
        Err(StoreError::Provenance(_))
    ));
}

#[test]
fn store_rejects_block_without_consumed_material() {
    let mut store = MemoryStore::new();
    let projection = store.root_projection().clone();
    let context =
        render_trace_budgeted(&store, &projection, &ActId::root(), BlockType::Claim, 0).unwrap();
    let metadata = Metadata {
        input_identity: Some(InputIdentity::new(
            InputKind::Proposal,
            &context,
            &"missing-input",
        )),
        ..Metadata::default()
    };
    let input = input_hash(BlockType::Claim, &projection, &metadata).unwrap();
    let actum = Actum::success(
        ActId::root(),
        input,
        Artifact::Claim(Claim {
            statement: "unsupported".into(),
            refuted_by: "counter".into(),
        }),
        None,
        metadata,
        52,
    );

    let error = store.append(Arc::new(actum)).unwrap_err();
    assert!(
        matches!(&error, StoreError::Semantic(Reject { rule, .. }) if rule == "block.precondition"),
        "{error:?}"
    );
}
