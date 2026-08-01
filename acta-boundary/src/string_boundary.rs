use crate::{parse, serialize, ProduceError, Propose};
use acta_core::{Context, ToolCall};
use async_trait::async_trait;
use std::time::Duration;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StringProposal {
    pub raw: String,
    pub cost_micros: u64,
    pub tool_calls: Vec<ToolCall>,
}

/// The actual untyped model boundary. Existing typed/mock producers receive a
/// reconstructed Context through the blanket adapter; real producers can
/// implement this trait directly and see only strings.
#[async_trait]
pub trait StringPropose: Send + Sync {
    fn producer_kind(&self) -> acta_core::ProducerKind {
        acta_core::ProducerKind::Llm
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
    async fn propose_str(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
    ) -> Result<String, ProduceError>;

    async fn propose_with_metadata(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
    ) -> Result<StringProposal, ProduceError> {
        Ok(StringProposal {
            raw: self.propose_str(prompt, sample_index).await?,
            cost_micros: 0,
            tool_calls: Vec::new(),
        })
    }

    /// Make a proposal within the caller's remaining execution budget.
    /// Existing producers inherit cancellation at the future boundary;
    /// backends with their own transport timeout can override this method.
    async fn propose_with_metadata_timeout(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
        timeout: Duration,
    ) -> Result<StringProposal, ProduceError> {
        tokio::time::timeout(timeout, self.propose_with_metadata(prompt, sample_index))
            .await
            .map_err(|_| ProduceError::Timeout)?
    }
}

#[async_trait]
impl<T: Propose + Send + Sync> StringPropose for T {
    fn producer_kind(&self) -> acta_core::ProducerKind {
        Propose::producer_kind(self)
    }
    fn producer_identity(&self) -> String {
        Propose::producer_identity(self)
    }
    fn sampling_parameters(&self) -> String {
        Propose::sampling_parameters(self)
    }
    fn render_token_budget(&self) -> u64 {
        Propose::render_token_budget(self)
    }
    async fn propose_str(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
    ) -> Result<String, ProduceError> {
        let context: Context = serde_json::from_str(prompt)
            .map_err(|error| ProduceError::Malformed(error.to_string()))?;
        self.propose(&context, sample_index).await
    }
}

pub fn encode(context: &Context) -> String {
    serialize(context)
}

pub fn parse_raw(raw: &str) -> Result<serde_json::Value, ProduceError> {
    parse(raw)
}

/// Provider adapter used by the eleven standard LLM-backed blocks. Implement
/// this trait for an SDK/client; Acta owns rendering, serialization, parsing,
/// validation, and commit semantics around the returned completion.
#[async_trait]
pub trait CompletionBackend: Send + Sync {
    fn identity(&self) -> String;
    fn sampling_parameters(&self) -> String;
    async fn complete(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
    ) -> Result<StringProposal, ProduceError>;

    async fn complete_with_timeout(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
        timeout: Duration,
    ) -> Result<StringProposal, ProduceError> {
        tokio::time::timeout(timeout, self.complete(prompt, sample_index))
            .await
            .map_err(|_| ProduceError::Timeout)?
    }
}

/// A concrete producer for the fixed BlockType vocabulary. The block-specific
/// renderer and schema instruction are already encoded in the prompt; this
/// adapter supplies only the untyped LLM call.
pub struct StandardLlmBlocks<B> {
    backend: B,
    token_budget: u64,
}

impl<B> StandardLlmBlocks<B> {
    pub fn new(backend: B, token_budget: u64) -> Self {
        Self {
            backend,
            token_budget,
        }
    }
}

#[async_trait]
impl<B: CompletionBackend> StringPropose for StandardLlmBlocks<B> {
    fn producer_kind(&self) -> acta_core::ProducerKind {
        acta_core::ProducerKind::Llm
    }
    fn producer_identity(&self) -> String {
        self.backend.identity()
    }
    fn sampling_parameters(&self) -> String {
        self.backend.sampling_parameters()
    }
    fn render_token_budget(&self) -> u64 {
        self.token_budget
    }
    async fn propose_str(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
    ) -> Result<String, ProduceError> {
        Ok(self.backend.complete(prompt, sample_index).await?.raw)
    }
    async fn propose_with_metadata(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
    ) -> Result<StringProposal, ProduceError> {
        self.backend.complete(prompt, sample_index).await
    }

    async fn propose_with_metadata_timeout(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
        timeout: Duration,
    ) -> Result<StringProposal, ProduceError> {
        self.backend
            .complete_with_timeout(prompt, sample_index, timeout)
            .await
    }
}
