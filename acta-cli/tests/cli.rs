use acta_core::ActId;
use acta_store::Session;
use std::process::Command;

#[test]
fn no_arguments_prints_usage_and_exits_with_two() {
    let output = Command::new(env!("CARGO_BIN_EXE_acta")).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage:"));
}

#[test]
fn branch_command_atomically_updates_the_session() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.json");
    let session = Session::new("goal");
    session.save_atomic(&path).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_acta"))
        .args([
            "branch",
            path.to_str().unwrap(),
            "experiment",
            ActId::root().as_ref(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let updated: Session = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(updated.branches["experiment"], ActId::root());
}
