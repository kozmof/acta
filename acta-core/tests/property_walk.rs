use acta_core::*;
use proptest::prelude::*;

/// Projection-aware generator: each byte chooses among moves whose
/// precondition is satisfied by the projection built so far.
fn valid_walk(choices: &[u8]) -> Vec<(ActId, Artifact)> {
    let mut projection = Projection::new("goal");
    let mut walk = Vec::new();
    for (index, choice) in choices.iter().enumerate() {
        let id = ActId(format!("a{index}"));
        let active_target = projection
            .active
            .claims
            .keys()
            .next()
            .cloned()
            .or_else(|| projection.active.hypotheses.keys().next().cloned());
        let pending_test = projection.pending_tests.keys().next().cloned();
        let artifact = match (choice % 7, active_target, pending_test) {
            (0, _, _) => Artifact::Thought(Thought {
                text: format!("t{index}"),
            }),
            (1, _, _) => Artifact::Claim(Claim {
                statement: format!("c{index}"),
                refuted_by: "counter".into(),
            }),
            (2, _, _) => Artifact::Hypothesis(Hypothesis {
                explanation: format!("h{index}"),
                predicts: "signal".into(),
            }),
            (3, Some(target), _) => Artifact::Critique(Critique {
                target,
                objection: "weakness".into(),
                severity: Severity::Weakening,
            }),
            (4, Some(target), _) => Artifact::Test(Test {
                target,
                procedure: "procedure".into(),
                pass_condition: "signal".into(),
            }),
            (5, _, Some(test)) => Artifact::Evidence(Evidence {
                test,
                observation: "signal".into(),
                source: vec![EvidenceSource::Dataset {
                    name: "fixture".into(),
                }],
                outcome: Outcome::Pass,
            }),
            (6, Some(target), _) => Artifact::Decision(Decision {
                question: "q".into(),
                choice: "c".into(),
                rationale: "r".into(),
                resolves: vec![target],
                route: Route::Continue,
            }),
            _ => Artifact::Assumption(Assumption {
                premise: format!("a{index}"),
                scope: "walk".into(),
            }),
        };
        projection = apply(&projection, &id, &artifact);
        walk.push((id, artifact));
    }
    walk
}

proptest! {
    #[test]
    fn projection_aware_walk_refolds_identically(choices in prop::collection::vec(any::<u8>(), 0..100)) {
        let walk = valid_walk(&choices);
        let root = Projection::new("goal");
        let incremental = walk.iter().fold(root.clone(), |p, (id, artifact)| apply(&p, id, artifact));
        let replayed = walk.iter().fold(root, |p, (id, artifact)| apply(&p, id, artifact));
        prop_assert_eq!(incremental, replayed);
    }
}
