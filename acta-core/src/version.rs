use crate::*;
use schemars::schema_for;
use serde::Serialize;
use serde_json::Value;

pub const APPLY_SEMANTIC_VERSION: u64 = 3;
pub fn canonical_json<T: Serialize>(value: &T) -> String {
    fn sorted(v: Value) -> Value {
        match v {
            Value::Object(map) => {
                Value::Object(map.into_iter().map(|(k, v)| (k, sorted(v))).collect())
            }
            Value::Array(xs) => Value::Array(xs.into_iter().map(sorted).collect()),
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
