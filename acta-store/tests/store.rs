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
    store.append(left.clone()).unwrap();
    store.append(right.clone()).unwrap();
    let lp = project(&store, &Projection::new("goal"), &left.id).unwrap();
    let rp = project(&store, &Projection::new("goal"), &right.id).unwrap();
    assert_eq!(lp.active.assumptions.len(), 1);
    assert!(lp.active.hypotheses.is_empty());
    assert_eq!(rp.active.hypotheses.len(), 1);
    assert!(rp.active.assumptions.is_empty());
}
