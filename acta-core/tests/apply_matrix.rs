use acta_core::*;
use std::collections::BTreeMap;

fn id(value: &str) -> ActId {
    ActId(value.into())
}

#[test]
fn appendix_a_structural_effects_are_exhaustive() {
    let root = Projection::new("goal");
    let thought = apply(
        &root,
        &id("thought"),
        &Artifact::Thought(Thought { text: "t".into() }),
    );
    assert_eq!(thought.active, root.active);

    let hypothesis_id = id("hypothesis");
    let hypothesis = apply(
        &root,
        &hypothesis_id,
        &Artifact::Hypothesis(Hypothesis {
            explanation: "h".into(),
            predicts: "p".into(),
        }),
    );
    assert!(hypothesis.active.hypotheses.contains_key(&hypothesis_id));

    let claim_id = id("claim");
    let claim = apply(
        &root,
        &claim_id,
        &Artifact::Claim(Claim {
            statement: "c".into(),
            refuted_by: "r".into(),
        }),
    );
    assert!(claim.active.claims.contains_key(&claim_id));

    let assumption_id = id("assumption");
    let assumption = apply(
        &root,
        &assumption_id,
        &Artifact::Assumption(Assumption {
            premise: "p".into(),
            scope: "s".into(),
        }),
    );
    assert!(assumption.active.assumptions.contains_key(&assumption_id));

    let contested = apply(
        &claim,
        &id("critique"),
        &Artifact::Critique(Critique {
            target: claim_id.clone(),
            objection: "o".into(),
            severity: Severity::Weakening,
        }),
    );
    assert!(contested.closed.contested.contains(&claim_id));

    let refuted = apply(
        &claim,
        &id("counter"),
        &Artifact::CounterExample(CounterExample {
            target: claim_id.clone(),
            case: ConcreteCase {
                instance: "case".into(),
                contradiction: "contradicts target".into(),
            },
        }),
    );
    assert!(refuted.closed.refuted.contains(&claim_id));

    let test_id = id("test");
    let tested = apply(
        &claim,
        &test_id,
        &Artifact::Test(Test {
            target: claim_id.clone(),
            procedure: "p".into(),
            pass_condition: "c".into(),
        }),
    );
    assert_eq!(tested.pending_tests.get(&test_id), Some(&claim_id));

    let evidence_id = id("evidence");
    let evidenced = apply(
        &tested,
        &evidence_id,
        &Artifact::Evidence(Evidence {
            test: test_id.clone(),
            observation: "o".into(),
            source: vec![EvidenceSource::Dataset { name: "s".into() }],
            outcome: Outcome::Fail,
        }),
    );
    assert!(evidenced.active.evidence.contains_key(&evidence_id));
    assert!(evidenced.closed.failed_tests.contains(&test_id));

    let decision_id = id("decision");
    let decided = apply(
        &claim,
        &decision_id,
        &Artifact::Decision(Decision {
            question: "q".into(),
            choice: "c".into(),
            rationale: "r".into(),
            resolves: vec![claim_id.clone()],
            route: Route::Halt,
        }),
    );
    assert!(decided.active.decisions.contains_key(&decision_id));
    assert!(decided.closed.resolved.contains(&claim_id));
    assert_eq!(decided.control.route, Some(Route::Halt));

    let sibling = id("sibling");
    let aggregate_id = id("aggregate");
    let aggregated = apply(
        &root,
        &aggregate_id,
        &Artifact::Aggregate(Aggregate {
            strategy: Strategy::Vote,
            result: Box::new(Artifact::Thought(Thought {
                text: "winner".into(),
            })),
            siblings: vec![sibling.clone()],
            distribution: BTreeMap::from([(sibling, "winner".into())]),
        }),
    );
    assert!(aggregated.aggregations.contains_key(&aggregate_id));

    let output_id = id("output");
    let output = apply(
        &decided,
        &output_id,
        &Artifact::Output(Output {
            deliverable: "answer".into(),
            grounds: vec![decision_id],
        }),
    );
    assert!(output.is_completable());
    assert_eq!(
        output.outputs.get(&output_id).map(String::as_str),
        Some("answer")
    );
}
