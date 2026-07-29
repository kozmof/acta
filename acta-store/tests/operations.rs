use acta_core::*;
use acta_store::*;
use std::collections::BTreeMap;

fn claim(parent: ActId, statement: &str) -> Actum {
    Actum::success(
        parent,
        statement.into(),
        Artifact::Claim(Claim {
            statement: statement.into(),
            refuted_by: "counter".into(),
        }),
        None,
        Metadata::default(),
        0,
    )
}

#[test]
fn jsonl_round_trip_refolds_identically() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("trace.jsonl");
    let tip;
    {
        let mut store = JsonlStore::open(&path).unwrap();
        let actum = claim(ActId::root(), "claim");
        tip = actum.id.clone();
        store.append(actum).unwrap();
    }
    let loaded = JsonlStore::open(&path).unwrap();
    let p = project(&loaded, &Projection::new("goal"), &tip).unwrap();
    assert_eq!(p.active.claims.len(), 1);
}

#[test]
fn snapshots_verify_against_trace() {
    let mut store = MemoryStore::new();
    let tip = claim(ActId::root(), "claim");
    store.append(tip.clone()).unwrap();
    let root = Projection::new("goal");
    let snapshot = Snapshot::create(&store, &root, tip.id).unwrap();
    assert!(snapshot.verify(&store, &root).unwrap());
}

#[test]
fn session_owns_serialized_snapshots() {
    let mut store = MemoryStore::new();
    let tip = claim(ActId::root(), "claim");
    store.append(tip.clone()).unwrap();
    let mut session = Session::new("goal");
    session.record(&tip);
    let snapshot = Snapshot::create(&store, session.root(), tip.id.clone()).unwrap();
    session.snapshots.insert(tip.id.clone(), snapshot);
    let json = serde_json::to_string(&session).unwrap();
    let decoded: Session = serde_json::from_str(&json).unwrap();
    assert!(decoded.snapshots[&tip.id]
        .verify(&store, decoded.root())
        .unwrap());
}

#[test]
fn structural_ablation_is_branch_local() {
    let mut store = MemoryStore::new();
    let base = claim(ActId::root(), "base");
    store.append(base.clone()).unwrap();
    let left = claim(base.id.clone(), "left");
    let right = Actum::success(
        base.id,
        "right".into(),
        Artifact::Hypothesis(Hypothesis {
            explanation: "right".into(),
            predicts: "signal".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    store.append(left.clone()).unwrap();
    store.append(right.clone()).unwrap();
    let cone = structural_cone(&store, &store.ids(), &left.id);
    let root = Projection::new("goal");
    let before = project(&store, &root, &right.id).unwrap();
    let after = project_ablated(&store, &root, &right.id, &cone).unwrap();
    assert_eq!(before, after);
}

#[test]
fn vote_margin_shortcut_avoids_leave_one_out() {
    let ids: Vec<_> = (0..5).map(|n| ActId(format!("s{n}"))).collect();
    let aggregate = Aggregate {
        strategy: Strategy::Vote,
        result: Box::new(Artifact::Decision(Decision {
            question: "q".into(),
            choice: "a".into(),
            rationale: "r".into(),
            resolves: vec![],
            route: Route::Continue,
        })),
        siblings: ids.clone(),
        distribution: ids
            .iter()
            .enumerate()
            .map(|(n, id)| (id.clone(), if n < 4 { "a" } else { "b" }.into()))
            .collect(),
    };
    let analysis = analyze_vote(&aggregate);
    assert!(analysis.used_margin_shortcut);
    assert!(analysis.pivotal.values().all(|value| !value));
    assert_eq!(analysis.agreement_numerator, 4);
    assert_eq!(analysis.agreement_denominator, 5);
}

#[test]
fn checkout_rejects_unknown_branch() {
    let mut session = Session::new("goal");
    let error = checkout(&mut session, &MemoryStore::new(), "typo").unwrap_err();
    assert!(matches!(error, ReplayError::UnknownBranch(branch) if branch == "typo"));
}

#[test]
fn replay_refuses_apply_version_mismatch() {
    let mut session = Session::new("goal");
    session.apply_version = "foreign".into();
    let error = replay_checked(&session, &MemoryStore::new(), &ActId::root()).unwrap_err();
    assert!(matches!(error, ReplayError::Version { .. }));
}

#[test]
fn rebase_rejects_artifact_invalid_on_destination() {
    let mut store = MemoryStore::new();
    let base = claim(ActId::root(), "base");
    store.append(base.clone()).unwrap();
    let source = Actum::success(
        base.id.clone(),
        "counter".into(),
        Artifact::CounterExample(CounterExample {
            target: base.id.clone(),
            case: "case".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    let destination = Actum::success(
        base.id.clone(),
        "decision".into(),
        Artifact::Decision(Decision {
            question: "q".into(),
            choice: "c".into(),
            rationale: "r".into(),
            resolves: vec![base.id.clone()],
            route: Route::Continue,
        }),
        None,
        Metadata::default(),
        2,
    );
    store.append(source.clone()).unwrap();
    store.append(destination.clone()).unwrap();
    let onto = project(&store, &Projection::new("goal"), &destination.id).unwrap();
    let error = rebase(&mut store, onto, &destination.id, &source.id, &base.id).unwrap_err();
    assert!(matches!(error, MergeError::Invalid { .. }));
}

#[test]
fn rebase_commits_rehashed_parent_chain() {
    let mut store = MemoryStore::new();
    let first = Actum::success(
        ActId::root(),
        "first".into(),
        Artifact::Thought(Thought { text: "one".into() }),
        None,
        Metadata::default(),
        1,
    );
    store.append(first.clone()).unwrap();
    let second = Actum::success(
        first.id.clone(),
        "second".into(),
        Artifact::Thought(Thought { text: "two".into() }),
        None,
        Metadata::default(),
        2,
    );
    store.append(second.clone()).unwrap();
    let destination = Actum::success(
        ActId::root(),
        "destination".into(),
        Artifact::Thought(Thought {
            text: "onto".into(),
        }),
        None,
        Metadata::default(),
        3,
    );
    store.append(destination.clone()).unwrap();
    let onto = project(&store, &Projection::new("goal"), &destination.id).unwrap();
    let result = rebase(
        &mut store,
        onto,
        &destination.id,
        &second.id,
        &ActId::root(),
    )
    .unwrap();
    assert_eq!(result.acta.len(), 2);
    assert_eq!(result.acta[0].parent, destination.id);
    assert_eq!(result.acta[1].parent, result.acta[0].id);
    assert_ne!(result.acta[0].id, first.id);
    assert_ne!(result.acta[1].id, second.id);
    for actum in &result.acta {
        verify_actum(actum).unwrap();
    }
    assert_eq!(
        project(&store, &Projection::new("goal"), &result.acta[1].id).unwrap(),
        result.projection
    );
}

#[test]
fn merge_conflicts_are_semantic_not_block_name_based() {
    let left = claim(ActId::root(), "left");
    let right = claim(ActId::root(), "right");
    assert!(merge_conflicts(&Projection::new("goal"), &[left], &[right]).is_empty());

    let target = claim(ActId::root(), "target");
    let base = apply_actum(&Projection::new("goal"), &target);
    let critique = Actum::success(
        target.id.clone(),
        "critique".into(),
        Artifact::Critique(Critique {
            target: target.id.clone(),
            objection: "fatal".into(),
            severity: Severity::Fatal,
        }),
        None,
        Metadata::default(),
        1,
    );
    let decision = Actum::success(
        target.id.clone(),
        "decision".into(),
        Artifact::Decision(Decision {
            question: "q".into(),
            choice: "c".into(),
            rationale: "r".into(),
            resolves: vec![target.id],
            route: Route::Continue,
        }),
        None,
        Metadata::default(),
        2,
    );
    let conflicts = merge_conflicts(&base, &[critique], &[decision]);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].left_block, BlockType::Critique);
    assert_eq!(conflicts[0].right_block, BlockType::Decision);
}

#[test]
fn commuting_merge_commits_new_parented_acta() {
    let mut store = MemoryStore::new();
    let left = Actum::success(
        ActId::root(),
        "left".into(),
        Artifact::Thought(Thought {
            text: "left".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    let right = Actum::success(
        ActId::root(),
        "right".into(),
        Artifact::Thought(Thought {
            text: "right".into(),
        }),
        None,
        Metadata::default(),
        2,
    );
    store.append(left.clone()).unwrap();
    store.append(right.clone()).unwrap();
    let committed = merge_commuting_suffix(
        &mut store,
        &Projection::new("goal"),
        &left.id,
        &right.id,
        &ActId::root(),
    )
    .unwrap();
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].parent, left.id);
    assert_ne!(committed[0].id, right.id);
    let merged = project(&store, &Projection::new("goal"), &committed[0].id).unwrap();
    assert_eq!(merged.control.pipeline_position, 2);
    assert!(merged.active.claims.is_empty());
    assert_eq!(parent_path(&store, &committed[0].id).unwrap().len(), 2);
}

#[test]
fn commuting_merge_rejects_non_commuting_suffix() {
    let mut store = MemoryStore::new();
    let source = claim(ActId::root(), "source");
    store.append(source.clone()).unwrap();
    let error = merge_commuting_suffix(
        &mut store,
        &Projection::new("goal"),
        &ActId::root(),
        &source.id,
        &ActId::root(),
    )
    .unwrap_err();
    assert!(matches!(error, MergeError::NonCommuting(id) if id == source.id));
}

#[test]
fn commuting_evidence_merges_with_its_pending_test_visible() {
    let mut store = MemoryStore::new();
    let claim = claim(ActId::root(), "claim");
    store.append(claim.clone()).unwrap();
    let test = Actum::success(
        claim.id.clone(),
        "test".into(),
        Artifact::Test(Test {
            target: claim.id.clone(),
            procedure: "check".into(),
            pass_condition: "yes".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    store.append(test.clone()).unwrap();
    let source = Actum::success(
        test.id.clone(),
        "evidence".into(),
        Artifact::Evidence(Evidence {
            test: test.id.clone(),
            observation: "yes".into(),
            source: "source".into(),
            outcome: Outcome::Pass,
        }),
        None,
        Metadata::default(),
        2,
    );
    let destination = Actum::success(
        test.id.clone(),
        "thought".into(),
        Artifact::Thought(Thought {
            text: "other work".into(),
        }),
        None,
        Metadata::default(),
        3,
    );
    store.append(source.clone()).unwrap();
    store.append(destination.clone()).unwrap();
    let committed = merge_commuting_suffix(
        &mut store,
        &Projection::new("goal"),
        &destination.id,
        &source.id,
        &test.id,
    )
    .unwrap();
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].parent, destination.id);
    let projection = project(&store, &Projection::new("goal"), &committed[0].id).unwrap();
    assert!(projection.passed_tests.contains(&test.id));
}

#[test]
fn serialized_envelope_exposes_and_verifies_block_tag() {
    let valid = claim(ActId::root(), "claim");
    let json = serde_json::to_value(&valid).unwrap();
    assert_eq!(json["block"], "claim");

    let mut value = serde_json::to_value(valid).unwrap();
    value["block"] = serde_json::json!("thought");
    let corrupted: Actum = serde_json::from_value(value).unwrap();
    let error = MemoryStore::new().append(corrupted).unwrap_err();
    assert!(matches!(
        error,
        StoreError::Integrity(IntegrityError::BlockMismatch)
    ));
}

#[test]
fn evaluation_reports_trace_stage_reference_and_branch_metrics() {
    let mut store = MemoryStore::new();
    let claim = claim(ActId::root(), "evaluated");
    store.append(claim.clone()).unwrap();
    let test = Actum::success(
        claim.id.clone(),
        "test".into(),
        Artifact::Test(Test {
            target: claim.id.clone(),
            procedure: "check".into(),
            pass_condition: "green".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    store.append(test.clone()).unwrap();
    let mut evidence_metadata = Metadata::default();
    evidence_metadata.cost_micros = 7;
    evidence_metadata.latency_ms = 11;
    let evidence = Actum::success(
        test.id.clone(),
        "evidence".into(),
        Artifact::Evidence(Evidence {
            test: test.id.clone(),
            observation: "green".into(),
            source: "fixture".into(),
            outcome: Outcome::Pass,
        }),
        None,
        evidence_metadata,
        2,
    );
    store.append(evidence.clone()).unwrap();
    let failed = Actum::failure(
        evidence.id.clone(),
        "failed".into(),
        BlockType::Decision,
        Reject {
            rule: "parse.json".into(),
            field: "$".into(),
            detail: "malformed".into(),
        },
        Metadata::default(),
        3,
    );
    store.append(failed.clone()).unwrap();

    let ids = vec![
        claim.id.clone(),
        test.id.clone(),
        evidence.id.clone(),
        failed.id.clone(),
    ];
    let report = evaluate_trace(&store, &ids);
    assert_eq!(report.execution_success_rate(), Some((3, 4)));
    assert_eq!(report.test_pass_rate(), Some((1, 1)));
    assert_eq!(report.downstream_references.get(&claim.id), Some(&1));
    assert_eq!(report.downstream_references.get(&test.id), Some(&1));
    assert_eq!(report.cost_micros, 7);
    assert_eq!(report.latency_ms, 11);
    assert_eq!(
        report
            .stages
            .values()
            .map(|stage| stage.parse_failures)
            .sum::<u64>(),
        1
    );

    let branches = evaluate_branches(
        &store,
        &Projection::new("goal"),
        &BTreeMap::from([
            ("successful".into(), evidence.id),
            ("with_failure".into(), failed.id),
        ]),
    )
    .unwrap();
    assert_eq!(branches["successful"].trace.acta, 3);
    assert_eq!(branches["with_failure"].trace.acta, 4);
}

#[test]
fn replay_rejects_session_ids_missing_from_store() {
    let store = MemoryStore::new();
    let mut session = Session::new("goal");
    let phantom = Actum::success(
        ActId::root(),
        "phantom".into(),
        Artifact::Thought(Thought {
            text: "missing".into(),
        }),
        None,
        Metadata::default(),
        99,
    );
    session.record(&phantom);
    session.branches.insert("main".into(), phantom.id.clone());
    assert!(matches!(
        replay_checked(&session, &store, &phantom.id),
        Err(ReplayError::Integrity(_))
    ));
}

#[test]
fn replay_rejects_session_goal_root_mismatch() {
    let store = MemoryStore::new();
    let session = Session::new("goal");
    let mut value = serde_json::to_value(session).unwrap();
    value["goal"] = serde_json::Value::String("different".into());
    let corrupted: Session = serde_json::from_value(value).unwrap();
    assert!(matches!(
        replay_checked(&corrupted, &store, &ActId::root()),
        Err(ReplayError::Integrity(_))
    ));
}

struct CorruptView(Actum);

impl TraceView for CorruptView {
    fn get(&self, id: &ActId) -> Option<&Actum> {
        (id == &self.0.id).then_some(&self.0)
    }
}

#[test]
fn replay_rejects_corrupt_actum_envelopes() {
    let mut actum = Actum::success(
        ActId::root(),
        "input".into(),
        Artifact::Thought(Thought {
            text: "valid".into(),
        }),
        None,
        Metadata::default(),
        100,
    );
    let mut session = Session::new("goal");
    session.record(&actum);
    session.branches.insert("main".into(), actum.id.clone());
    actum.metadata.cost_micros = 1;
    let tip = actum.id.clone();
    assert!(matches!(
        replay_checked(&session, &CorruptView(actum), &tip),
        Err(ReplayError::Integrity(_))
    ));
}

#[test]
fn replay_rejects_noncanonical_root_projection() {
    let store = MemoryStore::new();
    let session = Session::new("goal");
    let mut value = serde_json::to_value(session).unwrap();
    value["root"]["control"]["pipeline_position"] = serde_json::json!(1);
    let corrupted: Session = serde_json::from_value(value).unwrap();
    assert!(matches!(
        replay_checked(&corrupted, &store, &ActId::root()),
        Err(ReplayError::Integrity(_))
    ));
}

#[test]
fn decision_revision_replaces_prior_structural_effects() {
    let mut store = MemoryStore::with_root(Projection::new("goal"));
    let claim = claim(ActId::root(), "claim");
    store.append(claim.clone()).unwrap();
    let old = Actum::success(
        claim.id.clone(),
        "old-decision".into(),
        Artifact::Decision(Decision {
            question: "q".into(),
            choice: "old".into(),
            rationale: "old rationale".into(),
            resolves: vec![claim.id.clone()],
            route: Route::Continue,
        }),
        None,
        Metadata::default(),
        1,
    );
    store.append(old.clone()).unwrap();
    let replacement = Actum::success(
        old.id.clone(),
        "new-decision".into(),
        Artifact::Decision(Decision {
            question: "q".into(),
            choice: "new".into(),
            rationale: "new rationale".into(),
            resolves: vec![claim.id.clone()],
            route: Route::Halt,
        }),
        Some(old.id.clone()),
        Metadata::default(),
        2,
    );
    store.append(replacement.clone()).unwrap();

    let projected = project(&store, &Projection::new("goal"), &replacement.id).unwrap();
    assert!(!projected.active.decisions.contains_key(&old.id));
    assert!(projected.active.decisions.contains_key(&replacement.id));
    assert!(projected.closed.resolved.contains(&claim.id));
    assert_eq!(projected.control.route, Some(Route::Halt));
}

#[test]
fn jsonl_historical_load_does_not_require_current_boundary_versions() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("historical.jsonl");
    let mut metadata = Metadata::default();
    metadata.stages.render = "render-v-old".into();
    metadata.stages.serialize = "serialize-v-old".into();
    metadata.stages.parse = "parse-v-old".into();
    metadata.stages.validate = "validate-v-old".into();
    let actum = Actum::success(
        ActId::root(),
        "historical".into(),
        Artifact::Thought(Thought {
            text: "kept".into(),
        }),
        None,
        metadata,
        3,
    );
    std::fs::write(
        &path,
        format!("{}\n", serde_json::to_string(&actum).unwrap()),
    )
    .unwrap();

    let loaded = JsonlStore::open(&path).unwrap();
    let projected = project(&loaded, &Projection::new("goal"), &actum.id).unwrap();
    assert_eq!(projected.control.pipeline_position, 1);
}
