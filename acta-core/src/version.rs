use crate::*;
use schemars::schema_for;
use serde::Serialize;
use serde_json::Value;

pub const APPLY_SEMANTIC_VERSION: u64 = 5;
pub fn canonical_json<T: Serialize>(value: &T) -> String {
    fn sorted(v: Value) -> Value {
        match v {
            Value::Object(map) => {
                // Sort explicitly rather than relying on `serde_json::Map`
                // being a `BTreeMap`: any crate in the graph can turn on
                // `serde_json/preserve_order`, and feature unification would
                // then silently change every content address in the system.
                let mut entries = map
                    .into_iter()
                    .map(|(key, value)| (key, sorted(value)))
                    .collect::<Vec<_>>();
                entries.sort_by(|left, right| left.0.cmp(&right.0));
                Value::Object(entries.into_iter().collect())
            }
            Value::Array(xs) => Value::Array(xs.into_iter().map(sorted).collect()),
            // Floats have no canonical decimal form, so admitting one would
            // make a content address depend on formatting. No fiber has a
            // floating-point field and `fiber_schemas_are_free_of_floats`
            // keeps it that way, so this arm is unreachable by construction —
            // it is the backstop for a field added without that test being run.
            Value::Number(number) if number.is_f64() => {
                panic!("floating-point values are forbidden in content-addressed data")
            }
            x => x,
        }
    }
    serde_json::to_string(&sorted(serde_json::to_value(value).expect("serializable")))
        .expect("JSON")
}
pub fn canonical_hash<T: Serialize>(value: &T) -> String {
    blake3::hash(canonical_json(value).as_bytes())
        .to_hex()
        .to_string()
}
/// The JSON Schema of a block's fiber. The kernel owns this because it is the
/// same schema `apply_version` hashes; the boundary re-exports it as a block's
/// `obligations` so a prompt and the version identifier cannot describe
/// different shapes.
pub fn block_schema(block: BlockType) -> Value {
    macro_rules! fiber {
        ($ty:ty) => {
            serde_json::to_value(schema_for!($ty)).expect("schema")
        };
    }
    match block {
        BlockType::Thought => fiber!(Thought),
        BlockType::Hypothesis => fiber!(Hypothesis),
        BlockType::Claim => fiber!(Claim),
        BlockType::Assumption => fiber!(Assumption),
        BlockType::Critique => fiber!(Critique),
        BlockType::CounterExample => fiber!(CounterExample),
        BlockType::Test => fiber!(Test),
        BlockType::Evidence => fiber!(Evidence),
        BlockType::Decision => fiber!(Decision),
        BlockType::Aggregate => fiber!(Aggregate),
        BlockType::Output => fiber!(Output),
    }
}

/// The identity of the fold's semantics: the eleven fiber schemas plus a hand
/// -bumped counter. Persisted in every session, so the tuple's exact shape is
/// wire-visible and must not be restructured.
pub fn apply_version() -> String {
    let schemas = (
        schema_for!(Thought),
        schema_for!(Hypothesis),
        schema_for!(Claim),
        schema_for!(Assumption),
        schema_for!(Critique),
        schema_for!(CounterExample),
        schema_for!(Test),
        schema_for!(Evidence),
        schema_for!(Decision),
        schema_for!(Aggregate),
        schema_for!(Output),
        APPLY_SEMANTIC_VERSION,
    );
    canonical_hash(&schemas)
}
