use crate::{ActId, BlockType};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExhibitRole {
    TargetCandidate,
    Background,
}
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
pub struct Exhibit {
    pub id: ActId,
    pub block: BlockType,
    pub content: String,
    pub role: ExhibitRole,
}
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
pub struct Move {
    pub block: BlockType,
    pub instruction: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Context {
    pub goal: String,
    pub move_: Move,
    pub material: Vec<Exhibit>,
    pub obligations: serde_json::Value,
}
