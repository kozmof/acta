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

#[test]
fn store_reconstructs_recorded_visibility_for_ref_closure() {
    let mut store = MemoryStore::new();
    let first = Actum::success(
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
    store.append(first.clone()).unwrap();
    let second = Actum::success(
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
    store.append(second.clone()).unwrap();
    let projection = project(&store, &Projection::new("goal"), &second.id).unwrap();
    let context = acta_boundary::render_active_budgeted(&projection, BlockType::Critique, 1);
    assert_eq!(context.material.len(), 1);
    let hidden = [first.id.clone(), second.id.clone()]
        .into_iter()
        .find(|id| !context.material.iter().any(|item| &item.id == id))
        .unwrap();
    let mut metadata = Metadata::default();
    metadata.token_budget = Some(1);
    let critique = Actum::success(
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
    assert!(matches!(
        store.append(critique),
        Err(StoreError::Semantic(Reject { rule, .. })) if rule == "ref.closure"
    ));
}

#[test]
fn store_rejects_incomplete_stage_metadata() {
    let mut metadata = Metadata::default();
    metadata.stages.render.clear();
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
        MemoryStore::new().append(actum),
        Err(StoreError::Metadata(_))
    ));
}
