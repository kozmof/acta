use acta_core::*;
use acta_store::*;
use std::collections::BTreeMap;
use std::sync::Arc;

fn append_fixture<S: ActaStore>(store: &mut S, actum: &mut Actum) {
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
    let mut context = acta_core::render_trace_budgeted(
        store,
        &projection,
        &actum.parent,
        actum.block_type(),
        actum.metadata.token_budget.unwrap_or(0),
    )
    .unwrap();
    if let Some(Artifact::Aggregate(aggregate)) = &actum.artifact {
        context
            .material
            .extend(aggregate.siblings.iter().filter_map(|id| {
                store
                    .get(id)
                    .and_then(|sibling| sibling.artifact.as_ref())
                    .map(|artifact| Exhibit {
                        id: id.clone(),
                        block: artifact.block(),
                        content: serde_json::to_string(artifact).unwrap(),
                        role: ExhibitRole::TargetCandidate,
                    })
            }));
    }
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
    *actum = match &actum.execution {
        Execution::Success => Actum::success(
            actum.parent.clone(),
            input,
            actum.artifact.clone().unwrap(),
            actum.supersedes.clone(),
            metadata,
            actum.timestamp_ms,
        ),
        Execution::Failure {
            rule,
            field,
            detail,
            ..
        } => Actum::failure(
            actum.parent.clone(),
            input,
            actum.block_type(),
            Reject {
                rule: rule.clone(),
                field: field.clone(),
                detail: detail.clone(),
            },
            metadata,
            actum.timestamp_ms,
        ),
    };
    store.append(Arc::new(actum.clone())).unwrap();
}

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
        let mut actum = claim(ActId::root(), "claim");
        append_fixture(&mut store, &mut actum);
        tip = actum.id.clone();
    }
    let loaded = JsonlStore::open(&path).unwrap();
    let p = project(&loaded, loaded.root_projection(), &tip).unwrap();
    assert_eq!(p.active.claims.len(), 1);
}

#[test]
fn snapshots_verify_against_trace() {
    let mut store = MemoryStore::new();
    let mut tip = claim(ActId::root(), "claim");
    append_fixture(&mut store, &mut tip);
    let root = Projection::new("goal");
    let snapshot = Snapshot::create(&store, &root, tip.id).unwrap();
    assert!(snapshot.verify(&store, &root).unwrap());
}

#[test]
fn session_owns_serialized_snapshots() {
    let mut store = MemoryStore::new();
    let mut tip = claim(ActId::root(), "claim");
    append_fixture(&mut store, &mut tip);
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
fn atomic_session_save_round_trips_and_leaves_no_temporary_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.json");
    let mut session = Session::new("first");
    session.save_atomic(&path).unwrap();
    session.goal = "second".into();
    session.save_atomic(&path).unwrap();

    let decoded: Session = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(decoded.goal, "second");
    let names = std::fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names, vec![std::ffi::OsString::from("session.json")]);
}

#[test]
fn structural_ablation_is_branch_local() {
    let mut store = MemoryStore::new();
    let mut base = claim(ActId::root(), "base");
    append_fixture(&mut store, &mut base);
    let mut left = claim(base.id.clone(), "left");
    let mut right = Actum::success(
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
    append_fixture(&mut store, &mut left);
    append_fixture(&mut store, &mut right);
    let cone = structural_cone(&store, &store.ids(), &left.id);
    let root = Projection::new("goal");
    let before = project(&store, &root, &right.id).unwrap();
    let after = project_ablated(&store, &root, &right.id, &cone).unwrap();
    assert_eq!(before, after);
}

#[test]
fn vote_margin_shortcut_avoids_leave_one_out() {
    let ids: Vec<_> = (0..5).map(|n| ActId(format!("s{n}").into())).collect();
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
    let mut base = claim(ActId::root(), "base");
    append_fixture(&mut store, &mut base);
    let mut source = Actum::success(
        base.id.clone(),
        "counter".into(),
        Artifact::CounterExample(CounterExample {
            target: base.id.clone(),
            case: ConcreteCase {
                instance: "case".into(),
                contradiction: "contradicts target".into(),
            },
        }),
        None,
        Metadata::default(),
        1,
    );
    let mut destination = Actum::success(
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
    append_fixture(&mut store, &mut source);
    append_fixture(&mut store, &mut destination);
    let onto = project(&store, store.root_projection(), &destination.id).unwrap();
    let error = rebase(&mut store, onto, &destination.id, &source.id, &base.id).unwrap_err();
    assert!(matches!(error, MergeError::Invalid { .. }));
}

#[test]
fn rebase_commits_rehashed_parent_chain() {
    let mut store = MemoryStore::new();
    let mut first = Actum::success(
        ActId::root(),
        "first".into(),
        Artifact::Thought(Thought { text: "one".into() }),
        None,
        Metadata::default(),
        1,
    );
    append_fixture(&mut store, &mut first);
    let mut second = Actum::success(
        first.id.clone(),
        "second".into(),
        Artifact::Thought(Thought { text: "two".into() }),
        None,
        Metadata::default(),
        2,
    );
    append_fixture(&mut store, &mut second);
    let mut destination = Actum::success(
        ActId::root(),
        "destination".into(),
        Artifact::Thought(Thought {
            text: "onto".into(),
        }),
        None,
        Metadata::default(),
        3,
    );
    append_fixture(&mut store, &mut destination);
    let onto = project(&store, store.root_projection(), &destination.id).unwrap();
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
        project(&store, store.root_projection(), &result.acta[1].id).unwrap(),
        result.projection
    );
}

#[test]
fn merge_conflicts_are_semantic_not_block_name_based() {
    let left = claim(ActId::root(), "left");
    let right = claim(ActId::root(), "right");
    assert!(merge_conflicts(&Projection::default(), &[left], &[right]).is_empty());

    let target = claim(ActId::root(), "target");
    let base = apply_actum(&Projection::default(), &target).unwrap();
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
    let mut left = Actum::success(
        ActId::root(),
        "left".into(),
        Artifact::Thought(Thought {
            text: "left".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    let mut right = Actum::success(
        ActId::root(),
        "right".into(),
        Artifact::Thought(Thought {
            text: "right".into(),
        }),
        None,
        Metadata::default(),
        2,
    );
    append_fixture(&mut store, &mut left);
    append_fixture(&mut store, &mut right);
    let committed = merge_commuting_suffix(
        &mut store,
        &Projection::default(),
        &left.id,
        &right.id,
        &ActId::root(),
    )
    .unwrap();
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].parent, left.id);
    assert_ne!(committed[0].id, right.id);
    let merged = project(&store, store.root_projection(), &committed[0].id).unwrap();
    assert_eq!(merged.control.pipeline_position, 2);
    assert!(merged.active.claims.is_empty());
    assert_eq!(parent_path(&store, &committed[0].id).unwrap().len(), 2);
}

#[test]
fn commuting_merge_rejects_non_commuting_suffix() {
    let mut store = MemoryStore::new();
    let mut source = claim(ActId::root(), "source");
    append_fixture(&mut store, &mut source);
    let error = merge_commuting_suffix(
        &mut store,
        &Projection::default(),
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
    let mut claim = claim(ActId::root(), "claim");
    append_fixture(&mut store, &mut claim);
    let mut test = Actum::success(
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
    append_fixture(&mut store, &mut test);
    let mut source = Actum::success(
        test.id.clone(),
        "evidence".into(),
        Artifact::Evidence(Evidence {
            test: test.id.clone(),
            observation: "yes".into(),
            source: vec![EvidenceSource::Dataset {
                name: "source".into(),
            }],
            outcome: Outcome::Pass,
        }),
        None,
        Metadata::default(),
        2,
    );
    let mut destination = Actum::success(
        test.id.clone(),
        "thought".into(),
        Artifact::Thought(Thought {
            text: "other work".into(),
        }),
        None,
        Metadata::default(),
        3,
    );
    append_fixture(&mut store, &mut source);
    append_fixture(&mut store, &mut destination);
    let committed = merge_commuting_suffix(
        &mut store,
        &Projection::default(),
        &destination.id,
        &source.id,
        &test.id,
    )
    .unwrap();
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].parent, destination.id);
    let projection = project(&store, store.root_projection(), &committed[0].id).unwrap();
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
    let error = MemoryStore::new().append(Arc::new(corrupted)).unwrap_err();
    assert!(matches!(
        error,
        StoreError::Integrity(IntegrityError::BlockMismatch)
    ));
}

#[test]
fn evaluation_reports_trace_stage_reference_and_branch_metrics() {
    let mut store = MemoryStore::new();
    let mut claim = claim(ActId::root(), "evaluated");
    append_fixture(&mut store, &mut claim);
    let mut test = Actum::success(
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
    append_fixture(&mut store, &mut test);
    let evidence_metadata = Metadata {
        cost_micros: 7,
        latency_ms: 11,
        ..Metadata::default()
    };
    let mut evidence = Actum::success(
        test.id.clone(),
        "evidence".into(),
        Artifact::Evidence(Evidence {
            test: test.id.clone(),
            observation: "green".into(),
            source: vec![EvidenceSource::Dataset {
                name: "fixture".into(),
            }],
            outcome: Outcome::Pass,
        }),
        None,
        evidence_metadata,
        2,
    );
    append_fixture(&mut store, &mut evidence);
    let mut failed = Actum::failure(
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
    append_fixture(&mut store, &mut failed);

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
        store.root_projection(),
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

impl ValidationView for CorruptView {
    fn block_of(&self, id: &ActId) -> Option<BlockType> {
        self.get(id).map(Actum::block_type)
    }
    fn parent_of(&self, id: &ActId) -> Option<&ActId> {
        self.get(id).map(|actum| &actum.parent)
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
    let mut claim = claim(ActId::root(), "claim");
    append_fixture(&mut store, &mut claim);
    let mut old = Actum::success(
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
    append_fixture(&mut store, &mut old);
    let mut replacement = Actum::success(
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
    append_fixture(&mut store, &mut replacement);

    let projected = project(&store, store.root_projection(), &replacement.id).unwrap();
    assert!(!projected.active.decisions.contains_key(&old.id));
    assert!(projected.active.decisions.contains_key(&replacement.id));
    assert!(projected.closed.resolved.contains(&claim.id));
    assert_eq!(projected.control.route, Some(Route::Halt));
}

#[test]
fn trusted_historical_load_is_explicit_and_normal_load_is_strict() {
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

    assert!(matches!(
        JsonlStore::open(&path),
        Err(StoreError::RenderPolicy(_))
    ));
    let loaded = JsonlStore::open_trusted_historical(&path, Projection::default()).unwrap();
    let projected = project(&loaded, loaded.root_projection(), &actum.id).unwrap();
    assert_eq!(projected.control.pipeline_position, 1);
}

#[test]
fn replay_rejects_missing_supersedes_target() {
    #[derive(Default)]
    struct View(BTreeMap<ActId, Actum>);
    impl TraceView for View {
        fn get(&self, id: &ActId) -> Option<&Actum> {
            self.0.get(id)
        }
    }
    impl ValidationView for View {
        fn block_of(&self, id: &ActId) -> Option<BlockType> {
            self.get(id).map(Actum::block_type)
        }
        fn parent_of(&self, id: &ActId) -> Option<&ActId> {
            self.get(id).map(|actum| &actum.parent)
        }
    }

    let missing = ActId("missing-revision-target".into());
    let revision = Actum::success(
        ActId::root(),
        "input".into(),
        Artifact::Thought(Thought {
            text: "revision".into(),
        }),
        Some(missing.clone()),
        Metadata::default(),
        1,
    );
    let mut session = Session::new("goal");
    session.record(&revision);
    session.branches.insert("main".into(), revision.id.clone());
    session.frontier.clear();
    session.frontier.insert(revision.id.clone());
    let tip = revision.id.clone();
    let view = View(BTreeMap::from([(revision.id.clone(), revision)]));

    let error = replay_checked(&session, &view, &tip).unwrap_err();
    assert!(matches!(error, ReplayError::Integrity(message) if message.contains(&*missing.0)));
}

#[test]
fn actum_branch_performance_compares_presence_with_sibling_outcomes() {
    let mut store = MemoryStore::new();
    let mut shared = claim(ActId::root(), "shared");
    append_fixture(&mut store, &mut shared);
    let mut successful = Actum::success(
        shared.id.clone(),
        "output".into(),
        Artifact::Output(Output {
            deliverable: "done".into(),
            grounds: vec![],
        }),
        None,
        Metadata::default(),
        2,
    );
    append_fixture(&mut store, &mut successful);
    let mut sibling = claim(ActId::root(), "sibling");
    append_fixture(&mut store, &mut sibling);
    let report = evaluate_actum_branch_performance(
        &store,
        store.root_projection(),
        &BTreeMap::from([
            ("successful".into(), successful.id),
            ("sibling".into(), sibling.id),
        ]),
    )
    .unwrap();
    assert_eq!(report[&shared.id].wins, 1);
    assert_eq!(report[&shared.id].losses, 0);
    assert_eq!(report[&shared.id].containing_branches, 1);
    assert_eq!(report[&shared.id].sibling_branches, 1);
}

#[test]
fn commuting_evidence_that_consumes_the_same_pending_test_conflicts() {
    let claim = claim(ActId::root(), "target");
    let mut base = apply_actum(&Projection::default(), &claim).unwrap();
    let test = Actum::success(
        claim.id.clone(),
        "test".into(),
        Artifact::Test(Test {
            target: claim.id,
            procedure: "check".into(),
            pass_condition: "yes".into(),
        }),
        None,
        Metadata::default(),
        2,
    );
    base = apply_actum(&base, &test).unwrap();
    let evidence = |outcome| {
        Actum::success(
            test.id.clone(),
            format!("{outcome:?}"),
            Artifact::Evidence(Evidence {
                test: test.id.clone(),
                observation: "observed".into(),
                source: vec![EvidenceSource::Dataset {
                    name: "source".into(),
                }],
                outcome,
            }),
            None,
            Metadata::default(),
            3,
        )
    };
    let conflicts = merge_conflicts(
        &base,
        &[evidence(Outcome::Pass)],
        &[evidence(Outcome::Fail)],
    );
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].left_block, BlockType::Evidence);
}
