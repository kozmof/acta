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
    let base = claim(ActId::root(), "base");
    store.append(base.clone()).unwrap();
    let source = Actum::success(
        base.id.clone(),
        "counter".into(),
        Artifact::CounterExample(CounterExample {
            target: base.id.clone(),
            case: "case".into(),
        }),
        None,
        Metadata::default(),
        1,
    );
    let destination = Actum::success(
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
    store.append(source.clone()).unwrap();
    store.append(destination.clone()).unwrap();
    let onto = project(&store, &Projection::new("goal"), &destination.id).unwrap();
    let error = rebase(&store, onto, &destination.id, &source.id, &base.id).unwrap_err();
    assert!(matches!(error, MergeError::Invalid { .. }));
}

#[test]
fn merge_conflicts_are_semantic_not_block_name_based() {
    let left = claim(ActId::root(), "left");
    let right = claim(ActId::root(), "right");
    assert!(merge_conflicts(&Projection::new("goal"), &[left], &[right]).is_empty());

    let target = claim(ActId::root(), "target");
    let base = apply_actum(&Projection::new("goal"), &target);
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
