use acta_core::*;
use proptest::prelude::*;
use std::collections::BTreeMap;

fn id(value: &str) -> ActId {
    ActId(value.into())
}

#[test]
fn claim_and_hypothesis_lifecycle_arrows() {
    for artifact in [
        Artifact::Claim(Claim {
            statement: "claim".into(),
            refuted_by: "counter".into(),
        }),
        Artifact::Hypothesis(Hypothesis {
            explanation: "hypothesis".into(),
            predicts: "observation".into(),
        }),
    ] {
        let target = id("target");
        let mut projection = apply(&Projection::new("goal"), &target, &artifact);
        projection = apply(
            &projection,
            &id("weak"),
            &Artifact::Critique(Critique {
                target: target.clone(),
                objection: "weakness".into(),
                severity: Severity::Weakening,
            }),
        );
        assert!(projection.closed.contested.contains(&target));
        projection = apply(
            &projection,
            &id("fatal"),
            &Artifact::Critique(Critique {
                target: target.clone(),
                objection: "fatal".into(),
                severity: Severity::Fatal,
            }),
        );
        assert!(projection.closed.refuted.contains(&target));
        assert!(!projection.contains_active(&target));
    }
}

#[test]
fn assumption_has_no_positive_discharge() {
    let target = id("assumption");
    let p = apply(
        &Projection::new("goal"),
        &target,
        &Artifact::Assumption(Assumption {
            premise: "premise".into(),
            scope: "scope".into(),
        }),
    );
    let resolved = apply(
        &p,
        &id("decision"),
        &Artifact::Decision(Decision {
            question: "q".into(),
            choice: "c".into(),
            rationale: "r".into(),
            resolves: vec![],
            route: Route::Continue,
        }),
    );
    assert!(resolved.active.assumptions.contains_key(&target));
}

#[test]
fn test_lifecycle_all_outcomes() {
    for outcome in [Outcome::Pass, Outcome::Fail, Outcome::Inconclusive] {
        let test = id("test");
        let mut p = apply(
            &Projection::new("goal"),
            &test,
            &Artifact::Test(Test {
                target: id("claim"),
                procedure: "p".into(),
                pass_condition: "c".into(),
            }),
        );
        p = apply(
            &p,
            &id("evidence"),
            &Artifact::Evidence(Evidence {
                test: test.clone(),
                observation: "observed".into(),
                source: vec![EvidenceSource::Dataset {
                    name: "fixture".into(),
                }],
                outcome: outcome.clone(),
            }),
        );
        match outcome {
            Outcome::Pass => assert!(p.passed_tests.contains(&test)),
            Outcome::Fail => assert!(p.closed.failed_tests.contains(&test)),
            Outcome::Inconclusive => {
                assert!(p.pending_tests.contains_key(&test));
                assert!(p.inconclusive_tests.contains(&test));
                assert_eq!(p.control.pipeline_position, 1);
            }
        }
    }
}

#[test]
fn terminal_test_outcome_clears_prior_inconclusive_marker() {
    for terminal in [Outcome::Pass, Outcome::Fail] {
        let test = id("test");
        let mut projection = apply(
            &Projection::new("goal"),
            &test,
            &Artifact::Test(Test {
                target: id("claim"),
                procedure: "p".into(),
                pass_condition: "c".into(),
            }),
        );
        for (evidence_id, outcome) in [
            (id("inconclusive"), Outcome::Inconclusive),
            (id("terminal"), terminal.clone()),
        ] {
            projection = apply(
                &projection,
                &evidence_id,
                &Artifact::Evidence(Evidence {
                    test: test.clone(),
                    observation: "observed".into(),
                    source: vec![EvidenceSource::Dataset {
                        name: "fixture".into(),
                    }],
                    outcome,
                }),
            );
        }

        assert!(!projection.inconclusive_tests.contains(&test));
        assert!(!projection.pending_tests.contains_key(&test));
        match terminal {
            Outcome::Pass => assert!(projection.passed_tests.contains(&test)),
            Outcome::Fail => assert!(projection.closed.failed_tests.contains(&test)),
            Outcome::Inconclusive => unreachable!(),
        }
    }
}

#[test]
fn failed_actum_is_a_fold_noop() {
    let root = Projection::new("goal");
    let failed = Actum::failure(
        ActId::root(),
        "input".into(),
        BlockType::Thought,
        Reject {
            rule: "produce.error".into(),
            field: "producer".into(),
            detail: "offline".into(),
        },
        Metadata::default(),
        1,
    );
    assert_eq!(apply_actum(&root, &failed).unwrap(), root);
}

#[test]
fn aggregate_delegates_and_advances_once() {
    let sibling = id("sibling");
    let aggregate = Artifact::Aggregate(Aggregate {
        strategy: acta_core::Strategy::Vote,
        result: Box::new(Artifact::Decision(Decision {
            question: "q".into(),
            choice: "yes".into(),
            rationale: "r".into(),
            resolves: vec![],
            route: Route::Halt,
        })),
        siblings: vec![sibling.clone()],
        distribution: BTreeMap::from([(sibling, "yes".into())]),
    });
    let p = apply(&Projection::new("goal"), &id("aggregate"), &aggregate);
    assert_eq!(p.control.pipeline_position, 1);
    assert_eq!(p.control.route, Some(Route::Halt));
    assert!(p.aggregations.contains_key(&id("aggregate")));
    assert!(matches!(
        p.active.decisions.get(&id("aggregate")),
        Some(Artifact::Decision(_))
    ));
}

#[test]
fn supersedes_swaps_active_artifact() {
    let old = Actum::success(
        ActId::root(),
        "old".into(),
        Artifact::Claim(Claim {
            statement: "old".into(),
            refuted_by: "counter".into(),
        }),
        None,
        Metadata::default(),
        0,
    );
    let p = apply_actum(&Projection::new("goal"), &old).unwrap();
    let new = Actum::success(
        old.id.clone(),
        "new".into(),
        Artifact::Claim(Claim {
            statement: "new".into(),
            refuted_by: "counter".into(),
        }),
        Some(old.id.clone()),
        Metadata::default(),
        1,
    );
    assert!(apply_actum(&p, &new).is_err());
    let p = apply_effective_actum(&Projection::new("goal"), &new);
    assert!(!p.active.claims.contains_key(&old.id));
    assert!(p.active.claims.contains_key(&new.id));
    assert!(p.closed.superseded.contains(&old.id));
}

#[test]
fn chained_supersessions_retain_every_omitted_marker() {
    struct Trace(BTreeMap<ActId, Actum>);
    impl TraceView for Trace {
        fn get(&self, id: &ActId) -> Option<&Actum> {
            self.0.get(id)
        }
    }

    let first = Actum::success(
        ActId::root(),
        "first".into(),
        Artifact::Thought(Thought {
            text: "first".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    let second = Actum::success(
        first.id.clone(),
        "second".into(),
        Artifact::Thought(Thought {
            text: "second".into(),
        }),
        Some(first.id.clone()),
        Metadata::default(),
        2,
    );
    let third = Actum::success(
        second.id.clone(),
        "third".into(),
        Artifact::Thought(Thought {
            text: "third".into(),
        }),
        Some(second.id.clone()),
        Metadata::default(),
        3,
    );
    let trace = Trace(BTreeMap::from([
        (first.id.clone(), first.clone()),
        (second.id.clone(), second.clone()),
        (third.id.clone(), third.clone()),
    ]));

    let projection = project(&trace, &Projection::new("goal"), &third.id).unwrap();
    assert!(projection.closed.superseded.contains(&first.id));
    assert!(projection.closed.superseded.contains(&second.id));
}

proptest! {
    #[test]
    fn incremental_fold_equals_batch_fold(steps in prop::collection::vec(0u8..4, 0..50)) {
        let artifacts: Vec<_> = steps.into_iter().enumerate().map(|(index, kind)| {
            let text = format!("artifact-{index}");
            match kind {
                0 => Artifact::Thought(Thought { text }),
                1 => Artifact::Claim(Claim { statement: text, refuted_by: "counter".into() }),
                2 => Artifact::Assumption(Assumption { premise: text, scope: "scope".into() }),
                _ => Artifact::Hypothesis(Hypothesis { explanation: text, predicts: "signal".into() }),
            }
        }).collect();
        let root = Projection::new("goal");
        let incremental = artifacts.iter().enumerate().fold(root.clone(), |p, (index, artifact)| {
            apply(&p, &id(&format!("{index}")), artifact)
        });
        let batch = artifacts.iter().enumerate().fold(root, |p, (index, artifact)| {
            apply(&p, &id(&format!("{index}")), artifact)
        });
        prop_assert_eq!(incremental, batch);
    }
}

#[test]
fn aggregate_preserves_inconclusive_pipeline_control() {
    let test = id("test");
    let sibling = id("sibling");
    let aggregate = Artifact::Aggregate(Aggregate {
        strategy: acta_core::Strategy::Rank,
        result: Box::new(Artifact::Evidence(Evidence {
            test: test.clone(),
            observation: "unknown".into(),
            source: vec![EvidenceSource::Dataset {
                name: "tool".into(),
            }],
            outcome: Outcome::Inconclusive,
        })),
        siblings: vec![sibling.clone()],
        distribution: BTreeMap::from([(sibling, "0".into())]),
    });
    let root = apply(
        &Projection::new("goal"),
        &test,
        &Artifact::Test(Test {
            target: id("claim"),
            procedure: "p".into(),
            pass_condition: "c".into(),
        }),
    );
    let projected = apply(&root, &id("aggregate"), &aggregate);
    assert_eq!(projected.control.pipeline_position, 1);
}

#[test]
fn supersedes_replaces_test_and_output_indexes() {
    let old_test = Actum::success(
        ActId::root(),
        "old-test".into(),
        Artifact::Test(Test {
            target: id("claim"),
            procedure: "old".into(),
            pass_condition: "pass".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    let projected = apply_actum(&Projection::new("goal"), &old_test).unwrap();
    let new_test = Actum::success(
        old_test.id.clone(),
        "new-test".into(),
        Artifact::Test(Test {
            target: id("claim"),
            procedure: "new".into(),
            pass_condition: "pass".into(),
        }),
        Some(old_test.id.clone()),
        Metadata::default(),
        2,
    );
    assert!(apply_actum(&projected, &new_test).is_err());
    let projected = apply_effective_actum(&Projection::new("goal"), &new_test);
    assert!(!projected.pending_tests.contains_key(&old_test.id));
    assert!(projected.pending_tests.contains_key(&new_test.id));

    let old_output = Actum::success(
        ActId::root(),
        "old-output".into(),
        Artifact::Output(Output {
            deliverable: "old".into(),
            grounds: vec![],
        }),
        None,
        Metadata::default(),
        3,
    );
    let projected = apply_actum(&Projection::new("goal"), &old_output).unwrap();
    let new_output = Actum::success(
        old_output.id.clone(),
        "new-output".into(),
        Artifact::Output(Output {
            deliverable: "new".into(),
            grounds: vec![],
        }),
        Some(old_output.id.clone()),
        Metadata::default(),
        4,
    );
    assert!(apply_actum(&projected, &new_output).is_err());
    let projected = apply_effective_actum(&Projection::new("goal"), &new_output);
    assert!(!projected.outputs.contains_key(&old_output.id));
    assert_eq!(
        projected.outputs.get(&new_output.id).map(String::as_str),
        Some("new")
    );
    assert!(projected.is_completable());
}
