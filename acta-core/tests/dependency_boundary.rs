/// The kernel is pure by construction, and this is what keeps it that way.
/// Matching anywhere in the manifest rather than at the start of a line means
/// a dependency cannot slip in through inline table syntax, a rename, or extra
/// indentation.
#[test]
fn kernel_manifest_has_no_io_runtime_dependencies() {
    let manifest = include_str!("../Cargo.toml");
    for forbidden in [
        "tokio",
        "reqwest",
        "rusqlite",
        "crossterm",
        "ratatui",
        "async-trait",
        "hyper",
        "mio",
    ] {
        assert!(
            !manifest.contains(forbidden),
            "acta-core must not depend on {forbidden}"
        );
    }
}

/// Every dependency the kernel does declare is named here, so adding one is a
/// deliberate act rather than a diff nobody reads.
#[test]
fn kernel_dependencies_are_the_declared_set() {
    let manifest = include_str!("../Cargo.toml");
    let declared = manifest
        .lines()
        .skip_while(|line| !line.starts_with("[dependencies]"))
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('.').or_else(|| line.split_once('=')))
        .map(|(name, _)| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(
        declared,
        [
            "blake3",
            "im",
            "schemars",
            "serde",
            "serde_json",
            "thiserror"
        ],
        "the pure kernel's dependency set changed"
    );
}
