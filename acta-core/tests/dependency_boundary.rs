#[test]
fn kernel_manifest_has_no_io_runtime_dependencies() {
    let manifest = include_str!("../Cargo.toml");
    for forbidden in ["tokio", "reqwest", "rusqlite", "crossterm", "ratatui"] {
        assert!(
            !manifest.lines().any(|line| line.starts_with(forbidden)),
            "acta-core must not depend on {forbidden}"
        );
    }
}
