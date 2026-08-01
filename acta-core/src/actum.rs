use crate::{canonical_hash, Artifact, BlockType, Context, Projection};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

#[derive(
    Clone, Debug, Eq, Hash, JsonSchema, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct ActId(pub Arc<str>);
impl ActId {
    pub fn root() -> Self {
        Self("root".into())
    }
}
impl From<String> for ActId {
    fn from(value: String) -> Self {
        Self(value.into())
    }
}
impl From<&str> for ActId {
    fn from(value: &str) -> Self {
        Self(value.into())
    }
}

impl AsRef<str> for ActId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ActId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProducerKind {
    Llm,
    Human,
    Tool,
    Engine,
    /// A pipeline-declared, precomputed artifact folded with no model call
    /// (the skip-LLM producer). A point-mass proposal, like `Engine`, but
    /// supplied by the pipeline author rather than computed from siblings.
    Injected,
    Mock,
}

/// The four boundary-policy versions an actum commits to.
///
/// Every live actum carries exactly the four crate constants — the store
/// rejects anything else — so the producing path borrows them rather than
/// allocating. Cloning a `Metadata` is on the hot path of every commit and
/// every retry; with `Cow` that clone copies four pointers instead of four
/// heap strings. Only acta decoded from disk own their versions.
#[derive(
    Clone, Debug, Default, Eq, Hash, JsonSchema, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
pub struct StageVersions {
    pub render: Cow<'static, str>,
    pub serialize: Cow<'static, str>,
    pub parse: Cow<'static, str>,
    pub validate: Cow<'static, str>,
}

impl StageVersions {
    /// The versions this build implements. Stated once so the producing path
    /// and the store's acceptance check cannot name different constants.
    pub const fn current() -> Self {
        Self {
            render: Cow::Borrowed(crate::RENDER_POLICY_VERSION),
            serialize: Cow::Borrowed(crate::SERIALIZE_TEMPLATE_VERSION),
            parse: Cow::Borrowed(crate::PARSE_VERSION),
            validate: Cow::Borrowed(crate::VALIDATE_VERSION),
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Proposal,
    Human,
    Injected,
    Aggregate,
    Rebase,
    Merge,
    VisibilityReplay,
}
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
pub struct InputIdentity {
    pub kind: InputKind,
    pub context_digest: String,
    pub variation_digest: String,
}
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: String,
    pub pinned_result: String,
}
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
pub struct ComposedStep {
    pub base: ActId,
    pub sample_index: usize,
    pub position: usize,
    pub length: usize,
}

#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    pub producer: ProducerKind,
    pub model: Option<String>,
    pub sampling: Option<String>,
    pub stages: StageVersions,
    pub token_budget: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_identity: Option<InputIdentity>,
    pub raw_rejected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composed_step: Option<ComposedStep>,
    #[serde(default)]
    pub retry_count: u64,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    pub cost_micros: u64,
    pub latency_ms: u64,
}
impl Default for Metadata {
    fn default() -> Self {
        Self {
            producer: ProducerKind::Engine,
            model: None,
            sampling: None,
            stages: StageVersions::current(),
            token_budget: Some(0),
            input_identity: None,
            raw_rejected: None,
            composed_step: None,
            retry_count: 0,
            tool_calls: vec![],
            cost_micros: 0,
            latency_ms: 0,
        }
    }
}

impl InputIdentity {
    pub fn new<T: serde::Serialize>(kind: InputKind, context: &Context, variation: &T) -> Self {
        Self {
            kind,
            context_digest: canonical_hash(context),
            variation_digest: canonical_hash(variation),
        }
    }
}

/// Recompute the memoization/input identity of an actum that already carries
/// one. This is the verification direction — it takes untrusted metadata, so
/// a missing identity is a real answer rather than a panic. Producers should
/// use [`identified`], which cannot fail.
pub fn input_hash(
    block: BlockType,
    projection: &Projection,
    metadata: &Metadata,
) -> Option<String> {
    let identity = metadata.input_identity.as_ref()?;
    Some(canonical_hash(&(
        block,
        projection,
        &metadata.stages,
        &metadata.producer,
        &metadata.model,
        &metadata.sampling,
        metadata.token_budget,
        identity,
    )))
}

/// Attach an input identity and derive the input hash in one step, so the hash
/// is total by construction. Every producer path builds metadata and then
/// immediately needs its hash; splitting those two steps is what forced the
/// `Option` and the `expect` that used to sit at each call site.
pub fn identified<T: serde::Serialize>(
    mut metadata: Metadata,
    kind: InputKind,
    block: BlockType,
    projection: &Projection,
    context: &Context,
    variation: &T,
) -> (Metadata, String) {
    metadata.input_identity = Some(InputIdentity::new(kind, context, variation));
    let hash = input_hash(block, projection, &metadata)
        .expect("input identity was just attached to this metadata");
    (metadata, hash)
}

#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Execution {
    Success,
    Failure {
        block: BlockType,
        rule: String,
        field: String,
        detail: String,
    },
}

#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize, Deserialize)]
pub struct Actum {
    pub id: ActId,
    /// Denormalized for envelope consumers; integrity verification guarantees
    /// this equals the successful artifact tag or failed execution tag.
    pub(crate) block: BlockType,
    pub parent: ActId,
    pub references: BTreeSet<ActId>,
    pub input_hash: String,
    pub artifact: Option<Artifact>,
    pub supersedes: Option<ActId>,
    pub metadata: Metadata,
    pub timestamp_ms: u64,
    pub execution: Execution,
}
impl Actum {
    pub fn success(
        parent: ActId,
        input_hash: String,
        artifact: Artifact,
        supersedes: Option<ActId>,
        metadata: Metadata,
        timestamp_ms: u64,
    ) -> Self {
        let references = artifact.references();
        let value = serde_json::json!({
            "parent": parent, "input_hash": input_hash, "artifact": artifact,
            "supersedes": supersedes, "metadata": metadata, "timestamp_ms": timestamp_ms,
            "execution": "success"
        });
        let id = ActId(canonical_hash(&value).into());
        Self {
            id,
            block: artifact.block(),
            parent,
            references,
            input_hash,
            artifact: Some(artifact),
            supersedes,
            metadata,
            timestamp_ms,
            execution: Execution::Success,
        }
    }
    pub fn failure(
        parent: ActId,
        input_hash: String,
        block: BlockType,
        reject: crate::Reject,
        metadata: Metadata,
        timestamp_ms: u64,
    ) -> Self {
        let execution = Execution::Failure {
            block,
            rule: reject.rule,
            field: reject.field,
            detail: reject.detail,
        };
        let id = ActId(
            canonical_hash(&(&parent, &input_hash, &metadata, timestamp_ms, &execution)).into(),
        );
        Self {
            id,
            block,
            parent,
            references: BTreeSet::new(),
            input_hash,
            artifact: None,
            supersedes: None,
            metadata,
            timestamp_ms,
            execution,
        }
    }
    /// The block this actum committed to. Infallible: integrity verification
    /// guarantees it equals the successful artifact tag or the failed
    /// execution tag.
    pub fn block_type(&self) -> BlockType {
        self.block
    }
}
