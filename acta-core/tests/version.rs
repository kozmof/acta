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

/// `canonical_json` panics on a float rather than returning an error, because
/// there is no sound content address to return. That is only tolerable while
/// no fiber can contain one: a `f64` field would turn every commit of that
/// block into a process abort. Guard the vocabulary itself, so adding such a
/// field fails here instead of in production.
#[test]
fn fiber_schemas_are_free_of_floats() {
    fn floats(value: &serde_json::Value, path: &str, found: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                let numeric = map.get("type").and_then(|t| match t {
                    serde_json::Value::String(name) => Some(name.as_str() == "number"),
                    serde_json::Value::Array(names) => {
                        Some(names.iter().any(|n| n.as_str() == Some("number")))
                    }
                    _ => None,
                });
                if numeric == Some(true) {
                    found.push(path.to_owned());
                }
                for (key, child) in map {
                    floats(child, &format!("{path}/{key}"), found);
                }
            }
            serde_json::Value::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    floats(child, &format!("{path}/{index}"), found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for block in BlockType::ALL {
        let schema = acta_core::block_schema(block);
        floats(&schema, &format!("{block:?}"), &mut found);
    }
    assert!(
        found.is_empty(),
        "these fiber fields are JSON `number`, which content addressing forbids: {found:?}"
    );
}
