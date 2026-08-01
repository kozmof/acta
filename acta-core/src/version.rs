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
