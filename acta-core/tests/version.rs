use acta_core::*;

#[test]
fn apply_version_is_a_stable_blake3_identifier() {
    let first = apply_version();
    let second = apply_version();
    assert_eq!(first, second);
    assert_eq!(first.len(), 64);
    assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
}

#[test]
#[should_panic(expected = "floating-point values are forbidden")]
fn content_addressing_rejects_floats() {
    let _ = canonical_hash(&serde_json::json!({"confidence": 0.5}));
}
