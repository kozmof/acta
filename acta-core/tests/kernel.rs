use acta_core::*;
#[test]
fn canonical_hash_is_order_independent() {
    assert_eq!(
        canonical_hash(&serde_json::json!({"b": 2, "a": 1})),
        canonical_hash(&serde_json::json!({"a": 1, "b": 2}))
    );
}
#[test]
fn vocabulary_is_fixed() {
    assert_eq!(BlockType::ALL.len(), 11);
    assert!(BlockType::Evidence.commutes());
    assert!(!BlockType::Decision.commutes());
}
