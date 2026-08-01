use acta_core::*;
use proptest::prelude::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Trace(BTreeMap<ActId, Actum>);
impl TraceView for Trace {
    fn get(&self, id: &ActId) -> Option<&Actum> {
        self.0.get(id)
    }
}

struct Walk {
    trace: Trace,
    tip: ActId,
    /// The projection held incrementally after each committed actum.
    incremental: Vec<Projection>,
}

/// Projection-aware generator: each byte chooses among moves whose
/// precondition is satisfied by the projection built so far. Acta are
/// committed as they are generated, so references name real content addresses
/// rather than synthetic ids.
fn commit_walk(choices: &[u8]) -> Walk {
    let mut walk = Walk {
        trace: Trace::default(),
        tip: ActId::root(),
        incremental: vec![],
    };
    let mut projection = Projection::new("goal");
    for (index, choice) in choices.iter().enumerate() {
        let active_target = projection
            .active
            .claims
            .keys()
            .next()
            .or_else(|| projection.active.hypotheses.keys().next())
            .cloned();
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
        let actum = Actum::success(
            walk.tip.clone(),
            format!("input-{index}"),
            artifact,
            None,
            Metadata::default(),
            index as u64,
        );
        projection = apply_actum(&projection, &actum).expect("no replacement in this walk");
        walk.incremental.push(projection.clone());
        walk.tip = actum.id.clone();
        walk.trace.0.insert(actum.id.clone(), actum);
    }
    walk
}

proptest! {
    /// Invariant 1: at every position the live projection equals the fold of
    /// the trace. This is the litmus test the spec names — throw the
    /// projection away, refold from the acta, and see nothing change.
    #[test]
    fn incremental_application_equals_refold(choices in prop::collection::vec(any::<u8>(), 0..60)) {
        let walk = commit_walk(&choices);
        let root = Projection::new("goal");
        let refolded = project(&walk.trace, &root, &walk.tip).expect("walk is well formed");
        let live = walk.incremental.last().cloned().unwrap_or_else(|| root.clone());
        prop_assert_eq!(refolded, live);
    }

    /// Every prefix folds to what was live at that position, so a projection
    /// is addressable by position and not only at the tip.
    #[test]
    fn every_prefix_refolds_to_its_position(choices in prop::collection::vec(any::<u8>(), 0..40)) {
        let walk = commit_walk(&choices);
        let root = Projection::new("goal");
        for (index, live) in walk.incremental.iter().enumerate() {
            let prefix = project_at(&walk.trace, &root, &walk.tip, index + 1)
                .expect("walk is well formed");
            prop_assert_eq!(&prefix, live);
        }
    }

    /// Every committed envelope verifies, and no two positions collide.
    #[test]
    fn committed_acta_verify(choices in prop::collection::vec(any::<u8>(), 1..40)) {
        let walk = commit_walk(&choices);
        prop_assert_eq!(walk.trace.0.len(), choices.len());
        for actum in walk.trace.0.values() {
            prop_assert!(verify_actum(actum).is_ok());
        }
    }
}
