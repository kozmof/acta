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

#[test]
fn every_block_has_centralized_nonempty_instruction() {
    for block in BlockType::ALL {
        assert!(!block.instruction().trim().is_empty());
    }
}

#[test]
fn act_id_clones_share_storage_without_changing_wire_format() {
    let original = ActId::from("abc");
    let cloned = original.clone();

    assert!(std::sync::Arc::ptr_eq(&original.0, &cloned.0));
    assert_eq!(serde_json::to_string(&original).unwrap(), "\"abc\"");
    assert_eq!(serde_json::from_str::<ActId>("\"abc\"").unwrap(), original);
}
