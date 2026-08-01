mod openai_compatible;
mod producers;
mod render;
mod string_boundary;

use acta_core::{
    block_schema, canonical_hash, vote_winner, ActId, Aggregate, Artifact, BlockType, Context,
    ProducerKind, Strategy, ToolCall,
};
use async_trait::async_trait;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
};

pub use openai_compatible::{OpenAiCompatibleBackend, TokenPricing};
pub use producers::{
    aggregate_rank, aggregate_union, analyze_pivotality, human_artifact, parse, PivotalityAnalysis,
};
pub use render::{
    extend_with_siblings, render_trace_budgeted, render_trace_versioned, RenderTraceError,
    UnsupportedRenderPolicy, PARSE_VERSION, RENDER_POLICY_VERSION, SERIALIZE_TEMPLATE_VERSION,
    VALIDATE_VERSION,
};
pub use string_boundary::{
    encode, parse_raw, CompletionBackend, StandardLlmBlocks, StringProposal, StringPropose,
};

/// The schema a producer must satisfy for `block`. This is the same schema
/// `apply_version` hashes, so what a prompt demands and what the fold's
/// identity covers cannot describe different shapes.
pub fn obligations(block: BlockType) -> serde_json::Value {
    block_schema(block)
}
pub fn instruction(b: BlockType) -> &'static str {
    match b {
        BlockType::Thought => "Explore the current goal.",
        BlockType::Hypothesis => "Propose a testable explanation.",
        BlockType::Claim => "State a falsifiable claim.",
        BlockType::Assumption => "Make a premise and scope explicit.",
        BlockType::Critique => "Attack one exhibited active target.",
        BlockType::CounterExample => "Give a concrete refuting instance.",
        BlockType::Test => "Define a procedure and pass condition.",
        BlockType::Evidence => "Record observation, provenance, and verdict.",
        BlockType::Decision => "Commit a choice, rationale, resolved targets, and route.",
        BlockType::Aggregate => "Join sibling artifacts.",
        BlockType::Output => "Produce the final deliverable grounded in decisions.",
    }
}
pub fn serialize_json(value: &serde_json::Value) -> String {
    serde_json::to_string(value).expect("serialize JSON")
}
pub fn serialize(c: &Context) -> String {
    serde_json::to_string_pretty(c).expect("serialize")
}
#[derive(Debug, thiserror::Error)]
pub enum ProduceError {
    #[error("producer exhausted its script")]
    Exhausted,
    #[error("malformed response: {0}")]
    Malformed(String),
    #[error("producer failed: {0}")]
    Other(String),
    #[error("producer failed after effects: {message}")]
    Effect {
        message: String,
        cost_micros: u64,
        tool_calls: Vec<ToolCall>,
    },
}
impl ProduceError {
    pub fn cost_micros(&self) -> u64 {
        match self {
            Self::Effect { cost_micros, .. } => *cost_micros,
            _ => 0,
        }
    }

    pub fn tool_calls(&self) -> &[ToolCall] {
        match self {
            Self::Effect { tool_calls, .. } => tool_calls,
            _ => &[],
        }
    }

    /// Take the effects a failed call already paid for. Callers record these
    /// on a failure actum and then drop the error, so moving beats cloning.
    pub fn into_effects(self) -> (Self, u64, Vec<ToolCall>) {
        match self {
            Self::Effect {
                message,
                cost_micros,
                tool_calls,
            } => (
                Self::Effect {
                    message,
                    cost_micros,
                    tool_calls: Vec::new(),
                },
                cost_micros,
                tool_calls,
            ),
            other => (other, 0, Vec::new()),
        }
    }
}

#[async_trait]
pub trait Propose: Send + Sync {
    fn producer_kind(&self) -> ProducerKind {
        ProducerKind::Mock
    }
    fn producer_identity(&self) -> String {
        std::any::type_name::<Self>().to_owned()
    }
    fn sampling_parameters(&self) -> String {
        "deterministic-or-provider-default".into()
    }
    fn render_token_budget(&self) -> u64 {
        0
    }
    async fn propose(
        &self,
        c: &Context,
        sample_index: Option<usize>,
    ) -> Result<String, ProduceError>;
}
pub struct MockProducer {
    scripts: Mutex<BTreeMap<BlockType, VecDeque<String>>>,
}
impl MockProducer {
    pub fn new(s: BTreeMap<BlockType, Vec<String>>) -> Self {
        Self {
            scripts: Mutex::new(s.into_iter().map(|(k, v)| (k, v.into())).collect()),
        }
    }
}
#[async_trait]
impl Propose for MockProducer {
    async fn propose(&self, c: &Context, _: Option<usize>) -> Result<String, ProduceError> {
        self.scripts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&c.move_.block)
            .and_then(VecDeque::pop_front)
            .ok_or(ProduceError::Exhausted)
    }
}
/// One candidate in an aggregation, lent by whoever owns the trace. Leave-one-out
/// analyses rebuild these lists once per sibling, so borrowing here is what keeps
/// pivotality from deep-copying every artifact a quadratic number of times.
pub type Sibling<'a> = (&'a ActId, &'a Artifact);

pub fn aggregate_vote(siblings: &[Sibling]) -> Result<Artifact, ProduceError> {
    if siblings.is_empty() {
        return Err(ProduceError::Other("empty vote".into()));
    }
    let mut distribution = BTreeMap::new();
    let mut groups: BTreeMap<String, (usize, &Artifact)> = BTreeMap::new();
    for &(id, a) in siblings {
        let class = match a {
            Artifact::Decision(d) => d.choice.clone(),
            _ => canonical_hash(a),
        };
        distribution.insert(id.clone(), class.clone());
        let e = groups.entry(class).or_insert((0, a));
        e.0 += 1;
    }
    let winner =
        vote_winner(&distribution).ok_or_else(|| ProduceError::Other("empty vote".into()))?;
    let result = groups
        .remove(winner)
        .map(|(_, artifact)| artifact.clone())
        .ok_or_else(|| ProduceError::Other("empty vote".into()))?;
    Ok(Artifact::Aggregate(Aggregate {
        strategy: Strategy::Vote,
        result: Box::new(result),
        siblings: siblings.iter().map(|(id, _)| (*id).clone()).collect(),
        distribution,
    }))
}
