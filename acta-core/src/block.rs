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

    /// Stable producer guidance for this block. Keeping this beside the
    /// block's contracts prevents prompt construction and boundary callers
    /// from silently describing the same move differently.
    pub const fn instruction(self) -> &'static str {
        match self {
            Self::Thought => "Explore the current goal.",
            Self::Hypothesis => "Propose a testable explanation.",
            Self::Claim => "State a falsifiable claim.",
            Self::Assumption => "Make a premise and scope explicit.",
            Self::Critique => "Attack one exhibited active target.",
            Self::CounterExample => "Give a concrete refuting instance.",
            Self::Test => "Define a procedure and pass condition.",
            Self::Evidence => "Record observation, provenance, and verdict.",
            Self::Decision => "Commit a choice, rationale, resolved targets, and route.",
            Self::Aggregate => "Join sibling artifacts.",
            Self::Output => "Produce the final deliverable grounded in decisions.",
        }
    }
}
