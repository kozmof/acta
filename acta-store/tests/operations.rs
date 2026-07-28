use acta_core::*;
use acta_store::*;
use std::fs;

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
    let path = std::env::temp_dir().join(format!("acta-{}.jsonl", std::process::id()));
    let _ = fs::remove_file(&path);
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
    fs::remove_file(path).unwrap();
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
        result: Box::new(Artifact::Thought(Thought { text: "a".into() })),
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
