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
fn store_rejects_invalid_supersession_chains() {
    let mut store = MemoryStore::new();
    let old = Actum::success(
        ActId::root(),
        "old".into(),
        Artifact::Claim(Claim {
            statement: "old".into(),
            refuted_by: "counter".into(),
        }),
        None,
        Metadata::default(),
        10,
    );
    store.append(old.clone()).unwrap();
    let wrong_type = Actum::success(
        old.id.clone(),
        "wrong".into(),
        Artifact::Assumption(Assumption {
            premise: "new".into(),
            scope: "scope".into(),
        }),
        Some(old.id.clone()),
        Metadata::default(),
        11,
    );
    assert!(matches!(
        store.append(wrong_type),
        Err(StoreError::SupersedesBlockMismatch { .. })
    ));

    let revision = Actum::success(
        old.id.clone(),
        "new".into(),
        Artifact::Claim(Claim {
            statement: "new".into(),
            refuted_by: "counter".into(),
        }),
        Some(old.id.clone()),
        Metadata::default(),
        12,
    );
    store.append(revision).unwrap();
    let duplicate = Actum::success(
        old.id.clone(),
        "newer".into(),
        Artifact::Claim(Claim {
            statement: "newer".into(),
            refuted_by: "counter".into(),
        }),
        Some(old.id.clone()),
        Metadata::default(),
        13,
    );
    assert!(matches!(
        store.append(duplicate),
        Err(StoreError::AlreadySuperseded(_))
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
