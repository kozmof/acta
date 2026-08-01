use crate::{ActId, BlockType};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Weakening,
    Fatal,
}
#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Pass,
    Fail,
    Inconclusive,
}
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "target")]
pub enum Route {
    Continue,
    GoTo(ActId),
    Halt,
}
#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Vote,
    Rank,
    Synthesize,
    Union,
}

macro_rules! fiber {
    ($name:ident { $($field:ident : $ty:ty),* $(,)? }) => {
        #[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
        pub struct $name { $(pub $field: $ty),* }
    };
}
fiber!(Thought { text: String });
fiber!(Hypothesis {
    explanation: String,
    predicts: String
});
fiber!(Claim {
    statement: String,
    refuted_by: String
});
fiber!(Assumption {
    premise: String,
    scope: String
});
fiber!(Critique {
    target: ActId,
    objection: String,
    severity: Severity
});
fiber!(CounterExample {
    target: ActId,
    case: ConcreteCase
});
fiber!(Test {
    target: ActId,
    procedure: String,
    pass_condition: String
});
fiber!(Evidence {
    test: ActId,
    observation: String,
    source: Vec<EvidenceSource>,
    outcome: Outcome
});

#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
pub struct ConcreteCase {
    pub instance: String,
    pub contradiction: String,
}

#[derive(Clone, Debug, Eq, JsonSchema, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum EvidenceSource {
    ToolCall { id: String },
    Url { url: String },
    Dataset { name: String },
}
fiber!(Decision { question: String, choice: String, rationale: String, resolves: Vec<ActId>, route: Route });
fiber!(Output { deliverable: String, grounds: Vec<ActId> });

#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
pub struct Aggregate {
    pub strategy: Strategy,
    pub result: Box<Artifact>,
    pub siblings: Vec<ActId>,
    pub distribution: BTreeMap<ActId, String>,
}

#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(tag = "block", content = "payload", rename_all = "snake_case")]
pub enum Artifact {
    Thought(Thought),
    Hypothesis(Hypothesis),
    Claim(Claim),
    Assumption(Assumption),
    Critique(Critique),
    CounterExample(CounterExample),
    Test(Test),
    Evidence(Evidence),
    Decision(Decision),
    Aggregate(Aggregate),
    Output(Output),
}

impl Artifact {
    /// Rewrite actum references after a path is recommitted with new
    /// content-addressed ids.
    pub fn remap_references(&self, ids: &BTreeMap<ActId, ActId>) -> Self {
        fn mapped(id: &ActId, ids: &BTreeMap<ActId, ActId>) -> ActId {
            ids.get(id).cloned().unwrap_or_else(|| id.clone())
        }
        let mut artifact = self.clone();
        match &mut artifact {
            Self::Critique(x) => x.target = mapped(&x.target, ids),
            Self::CounterExample(x) => x.target = mapped(&x.target, ids),
            Self::Test(x) => x.target = mapped(&x.target, ids),
            Self::Evidence(x) => x.test = mapped(&x.test, ids),
            Self::Decision(x) => {
                x.resolves = x.resolves.iter().map(|id| mapped(id, ids)).collect();
                if let Route::GoTo(id) = &mut x.route {
                    *id = mapped(id, ids);
                }
            }
            Self::Aggregate(x) => {
                *x.result = x.result.remap_references(ids);
                x.siblings = x.siblings.iter().map(|id| mapped(id, ids)).collect();
                x.distribution = x
                    .distribution
                    .iter()
                    .map(|(id, class)| (mapped(id, ids), class.clone()))
                    .collect();
            }
            Self::Output(x) => x.grounds = x.grounds.iter().map(|id| mapped(id, ids)).collect(),
            _ => {}
        }
        artifact
    }

    pub fn delegated(&self) -> &Artifact {
        match self {
            Self::Aggregate(value) => value.result.delegated(),
            other => other,
        }
    }
    pub fn block(&self) -> BlockType {
        match self {
            Self::Thought(_) => BlockType::Thought,
            Self::Hypothesis(_) => BlockType::Hypothesis,
            Self::Claim(_) => BlockType::Claim,
            Self::Assumption(_) => BlockType::Assumption,
            Self::Critique(_) => BlockType::Critique,
            Self::CounterExample(_) => BlockType::CounterExample,
            Self::Test(_) => BlockType::Test,
            Self::Evidence(_) => BlockType::Evidence,
            Self::Decision(_) => BlockType::Decision,
            Self::Aggregate(_) => BlockType::Aggregate,
            Self::Output(_) => BlockType::Output,
        }
    }
    pub fn references(&self) -> BTreeSet<ActId> {
        let mut r = BTreeSet::new();
        match self {
            Self::Critique(x) => {
                r.insert(x.target.clone());
            }
            Self::CounterExample(x) => {
                r.insert(x.target.clone());
            }
            Self::Test(x) => {
                r.insert(x.target.clone());
            }
            Self::Evidence(x) => {
                r.insert(x.test.clone());
            }
            Self::Decision(x) => {
                r.extend(x.resolves.iter().cloned());
                if let Route::GoTo(id) = &x.route {
                    r.insert(id.clone());
                }
            }
            Self::Aggregate(x) => {
                r.extend(x.siblings.iter().cloned());
                r.extend(x.result.references());
            }
            Self::Output(x) => r.extend(x.grounds.iter().cloned()),
            _ => {}
        }
        r
    }
}
