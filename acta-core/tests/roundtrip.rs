use acta_core::*;
use std::collections::BTreeMap;

#[test]
fn every_fiber_round_trips() {
    let id = ActId("id".into());
    let artifacts = vec![
        Artifact::Thought(Thought { text: "t".into() }),
        Artifact::Hypothesis(Hypothesis {
            explanation: "e".into(),
            predicts: "p".into(),
        }),
        Artifact::Claim(Claim {
            statement: "s".into(),
            refuted_by: "r".into(),
        }),
        Artifact::Assumption(Assumption {
            premise: "p".into(),
            scope: "s".into(),
        }),
        Artifact::Critique(Critique {
            target: id.clone(),
            objection: "o".into(),
            severity: Severity::Fatal,
        }),
        Artifact::CounterExample(CounterExample {
            target: id.clone(),
            case: ConcreteCase {
                instance: "c".into(),
                contradiction: "contradicts target".into(),
            },
        }),
        Artifact::Test(Test {
            target: id.clone(),
            procedure: "p".into(),
            pass_condition: "c".into(),
        }),
        Artifact::Evidence(Evidence {
            test: id.clone(),
            observation: "o".into(),
            source: vec![EvidenceSource::Dataset { name: "s".into() }],
            outcome: Outcome::Pass,
        }),
        Artifact::Decision(Decision {
            question: "q".into(),
            choice: "c".into(),
            rationale: "r".into(),
            resolves: vec![id.clone()],
            route: Route::Continue,
        }),
        Artifact::Aggregate(Aggregate {
            strategy: Strategy::Vote,
            result: Box::new(Artifact::Thought(Thought { text: "r".into() })),
            siblings: vec![id.clone()],
            distribution: BTreeMap::from([(id.clone(), "r".into())]),
        }),
        Artifact::Output(Output {
            deliverable: "d".into(),
            grounds: vec![id],
        }),
    ];
    assert_eq!(artifacts.len(), BlockType::ALL.len());
    for artifact in artifacts {
        let json = serde_json::to_string(&artifact).unwrap();
        let rebuilt: Artifact = serde_json::from_str(&json).unwrap();
        assert_eq!(artifact, rebuilt);
    }
}
