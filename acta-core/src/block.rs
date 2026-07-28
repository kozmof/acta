use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, Eq, Hash, JsonSchema, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BlockType {
    Thought,
    Hypothesis,
    Claim,
    Assumption,
    Critique,
    CounterExample,
    Test,
    Evidence,
    Decision,
    Aggregate,
    Output,
}

#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Generative,
    Committing,
    Adversarial,
    Empirical,
    Resolving,
}

impl BlockType {
    pub const ALL: [Self; 11] = [
        Self::Thought,
        Self::Hypothesis,
        Self::Claim,
        Self::Assumption,
        Self::Critique,
        Self::CounterExample,
        Self::Test,
        Self::Evidence,
        Self::Decision,
        Self::Aggregate,
        Self::Output,
    ];
    pub const fn commutes(self) -> bool {
        matches!(
            self,
            Self::Thought | Self::Hypothesis | Self::Assumption | Self::Evidence
        )
    }
    pub const fn role(self) -> Role {
        match self {
            Self::Thought | Self::Hypothesis => Role::Generative,
            Self::Claim | Self::Assumption => Role::Committing,
            Self::Critique | Self::CounterExample => Role::Adversarial,
            Self::Test | Self::Evidence => Role::Empirical,
            Self::Decision | Self::Aggregate | Self::Output => Role::Resolving,
        }
    }
}
