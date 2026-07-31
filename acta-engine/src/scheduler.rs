use acta_boundary::{
    aggregate_rank, aggregate_union, aggregate_vote, encode, human_artifact, parse_raw,
    render_trace_budgeted, StringProposal, StringPropose, PARSE_VERSION, RENDER_POLICY_VERSION,
    SERIALIZE_TEMPLATE_VERSION, VALIDATE_VERSION,
};
use acta_core::*;
use acta_store::{ActaStore, Session};
use async_trait::async_trait;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Debug)]
pub enum PipelineNode {
    Block(BlockType),
    /// Skip the LLM phase: fold `raw` (a serialized artifact) for `block` with
    /// no model call. Decoded and validated on the same path as an LLM
    /// proposal, so it must still satisfy the block's precondition and
    /// `validate_b`; it simply supplies the content deterministically.
    InjectedBlock {
        block: BlockType,
        raw: String,
    },
    FanOut {
        block: BlockType,
        samples: usize,
        strategy: Strategy,
    },
    FanOutPipeline {
        nodes: Vec<PipelineNode>,
        samples: usize,
        strategy: Strategy,
    },
    SubPipeline(Vec<PipelineNode>),
}

#[derive(Clone, Debug)]
pub struct ExecutablePipeline {
    pub nodes: Vec<PipelineNode>,
    pub budget: super::Budget,
    pub max_retries: usize,
}

#[derive(Clone, Debug)]
pub struct PipelineGraphNode {
    pub id: String,
    pub node: PipelineNode,
    pub after: BTreeSet<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PipelineGraph {
    pub nodes: Vec<PipelineGraphNode>,
}

impl PipelineGraph {
    pub fn topological_nodes(&self) -> Result<Vec<PipelineGraphNode>, super::EngineError> {
        let ids = self
            .nodes
            .iter()
            .map(|node| node.id.clone())
            .collect::<BTreeSet<_>>();
        if ids.len() != self.nodes.len() {
            return Err(super::EngineError::InvalidPipelineGraph(
                "duplicate node id".into(),
            ));
        }
        if let Some(missing) = self
            .nodes
            .iter()
            .flat_map(|node| node.after.iter())
            .find(|id| !ids.contains(*id))
        {
            return Err(super::EngineError::InvalidPipelineGraph(format!(
                "unknown dependency {missing}"
            )));
        }
        let mut emitted = BTreeSet::new();
        let mut output = Vec::with_capacity(self.nodes.len());
        while output.len() < self.nodes.len() {
            let next = self
                .nodes
                .iter()
                .filter(|node| !emitted.contains(&node.id) && node.after.is_subset(&emitted))
                .min_by(|left, right| left.id.cmp(&right.id));
            let Some(next) = next else {
                return Err(super::EngineError::InvalidPipelineGraph(
                    "dependency cycle".into(),
                ));
            };
            emitted.insert(next.id.clone());
            output.push(next.clone());
        }
        Ok(output)
    }

    pub fn linearize(&self) -> Result<Vec<PipelineNode>, super::EngineError> {
        Ok(self
            .topological_nodes()?
            .into_iter()
            .map(|node| node.node)
            .collect())
    }

    pub fn topological_layers(&self) -> Result<Vec<Vec<PipelineGraphNode>>, super::EngineError> {
        let ordered = self.topological_nodes()?;
        let mut depths = BTreeMap::<String, usize>::new();
        let mut layers = Vec::<Vec<PipelineGraphNode>>::new();
        for node in ordered {
            let depth = node
                .after
                .iter()
                .filter_map(|id| depths.get(id))
                .max()
                .map_or(0, |depth| depth + 1);
            if layers.len() == depth {
                layers.push(Vec::new());
            }
            depths.insert(node.id.clone(), depth);
            layers[depth].push(node);
        }
        Ok(layers)
    }

    pub fn validate_contracts(
        &self,
        budget: &super::Budget,
        max_retries: usize,
    ) -> Result<(), super::EngineError> {
        let mut paths = BTreeMap::<String, Vec<PipelineNode>>::new();
        for node in self.topological_nodes()? {
            if node.after.len() > 1 {
                return Err(super::EngineError::InvalidPipelineGraph(
                    "divergent dependencies require an explicit aggregate or merge".into(),
                ));
            }
            let mut path = node
                .after
                .iter()
                .next()
                .and_then(|id| paths.get(id))
                .cloned()
                .unwrap_or_default();
            path.push(node.node.clone());
            ExecutablePipeline {
                nodes: path.clone(),
                budget: budget.clone(),
                max_retries,
            }
            .validate()?;
            paths.insert(node.id, path);
        }
        Ok(())
    }

    fn is_linear_chain(&self) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let roots = self
            .nodes
            .iter()
            .filter(|node| node.after.is_empty())
            .count();
        let edges = self
            .nodes
            .iter()
            .map(|node| node.after.len())
            .sum::<usize>();
        let mut successor_counts = BTreeMap::<&str, usize>::new();
        for dependency in self.nodes.iter().flat_map(|node| node.after.iter()) {
            *successor_counts.entry(dependency.as_str()).or_default() += 1;
        }
        roots == 1
            && edges == self.nodes.len() - 1
            && self.nodes.iter().all(|node| node.after.len() <= 1)
            && successor_counts.values().all(|count| *count <= 1)
    }
}

#[derive(Clone, Debug, Default)]
struct SymbolicProjection {
    any_material: bool,
    thought: bool,
    claim: bool,
    hypothesis: bool,
    assumption: bool,
    critique: bool,
    pending_test: bool,
    decision: bool,
    evidence: bool,
}

impl ExecutablePipeline {
    pub fn from_graph(
        graph: &PipelineGraph,
        budget: super::Budget,
        max_retries: usize,
    ) -> Result<Self, super::EngineError> {
        if !graph.is_linear_chain() {
            return Err(super::EngineError::InvalidPipelineGraph(
                "use Scheduler::run_graph for a branching pipeline graph".into(),
            ));
        }
        let pipeline = Self {
            nodes: graph.linearize()?,
            budget,
            max_retries,
        };
        pipeline.validate()?;
        Ok(pipeline)
    }

    fn flattened_nodes(&self) -> Vec<PipelineNode> {
        fn append(nodes: &[PipelineNode], out: &mut Vec<PipelineNode>) {
            for node in nodes {
                match node {
                    PipelineNode::SubPipeline(inner) => append(inner, out),
                    other => out.push(other.clone()),
                }
            }
        }
        let mut out = Vec::new();
        append(&self.nodes, &mut out);
        out
    }

    fn terminal_block(&self) -> Option<BlockType> {
        self.flattened_nodes().last().and_then(|node| match node {
            PipelineNode::Block(block)
            | PipelineNode::InjectedBlock { block, .. }
            | PipelineNode::FanOut { block, .. } => Some(*block),
            PipelineNode::FanOutPipeline { nodes, .. } => ExecutablePipeline {
                nodes: nodes.clone(),
                budget: self.budget.clone(),
                max_retries: self.max_retries,
            }
            .terminal_block(),
            PipelineNode::SubPipeline(_) => None,
        })
    }

    pub fn validate(&self) -> Result<(), super::EngineError> {
        self.validate_from(SymbolicProjection::default())
            .map(|_| ())
    }

    fn validate_from(
        &self,
        mut p: SymbolicProjection,
    ) -> Result<SymbolicProjection, super::EngineError> {
        let nodes = self.flattened_nodes();
        if nodes.is_empty() {
            return Err(super::EngineError::IllTyped(BlockType::Thought));
        }
        for node in &nodes {
            let block = match node {
                PipelineNode::Block(block) => *block,
                // An injected block carries the same contract as its LLM
                // counterpart: same precondition, same postcondition. Only the
                // producer differs, so type-checking treats it identically.
                PipelineNode::InjectedBlock { block, .. } => *block,
                PipelineNode::FanOut { block, samples, .. } => {
                    if *samples == 0 {
                        return Err(super::EngineError::EmptyFanOut);
                    }
                    *block
                }
                PipelineNode::FanOutPipeline { nodes, samples, .. } => {
                    if *samples == 0 {
                        return Err(super::EngineError::EmptyFanOut);
                    }
                    let nested = ExecutablePipeline {
                        nodes: nodes.clone(),
                        budget: self.budget.clone(),
                        max_retries: self.max_retries,
                    };
                    if nested
                        .flattened_nodes()
                        .iter()
                        .any(|node| matches!(node, PipelineNode::InjectedBlock { .. }))
                    {
                        return Err(super::EngineError::InvalidPipelineGraph(
                            "injected blocks are not allowed inside a fan-out".into(),
                        ));
                    }
                    // A replicated sub-pipeline is a step at the surrounding
                    // position, so its first node inherits the projection
                    // established by the outer pipeline.
                    nested.validate_from(p.clone())?;
                    nested
                        .terminal_block()
                        .ok_or(super::EngineError::IllTyped(BlockType::Aggregate))?
                }
                PipelineNode::SubPipeline(_) => unreachable!("sub-pipelines are flattened"),
            };
            let legal = if matches!(node, PipelineNode::FanOutPipeline { .. }) {
                true
            } else {
                match block {
                    BlockType::Thought | BlockType::Assumption => true,
                    BlockType::Hypothesis => p.thought,
                    BlockType::Claim => p.thought || p.evidence,
                    BlockType::Critique => p.claim || p.hypothesis || p.assumption,
                    BlockType::CounterExample | BlockType::Test => p.claim || p.hypothesis,
                    BlockType::Evidence => p.pending_test,
                    BlockType::Decision => {
                        p.thought || p.claim || p.hypothesis || p.evidence || p.critique
                    }
                    BlockType::Aggregate => false,
                    BlockType::Output => p.decision,
                }
            };
            if !legal {
                return Err(super::EngineError::IllTyped(block));
            }
            if let PipelineNode::FanOut {
                strategy, block, ..
            } = node
            {
                match strategy {
                    Strategy::Vote if *block != BlockType::Decision => {
                        return Err(super::EngineError::IllTyped(*block));
                    }
                    Strategy::Union if !block.commutes() => {
                        return Err(super::EngineError::IllTyped(*block));
                    }
                    _ => {}
                }
            }
            if let PipelineNode::FanOutPipeline {
                strategy, nodes, ..
            } = node
            {
                let terminal = ExecutablePipeline {
                    nodes: nodes.clone(),
                    budget: self.budget.clone(),
                    max_retries: self.max_retries,
                }
                .terminal_block()
                .ok_or(super::EngineError::IllTyped(BlockType::Aggregate))?;
                match strategy {
                    Strategy::Vote if terminal != BlockType::Decision => {
                        return Err(super::EngineError::IllTyped(terminal));
                    }
                    Strategy::Union if !terminal.commutes() => {
                        return Err(super::EngineError::IllTyped(terminal));
                    }
                    _ => {}
                }
            }
            p.any_material = true;
            match block {
                BlockType::Thought => p.thought = true,
                BlockType::Hypothesis => p.hypothesis = true,
                BlockType::Claim => p.claim = true,
                BlockType::Assumption => p.assumption = true,
                BlockType::Critique => {
                    // Fatal is a legal result, so no existing commitment is
                    // guaranteed to survive this step.
                    p.claim = false;
                    p.hypothesis = false;
                    p.assumption = false;
                    p.critique = true;
                }
                BlockType::CounterExample => {
                    p.claim = false;
                    p.hypothesis = false;
                }
                BlockType::Test => p.pending_test = true,
                BlockType::Evidence => {
                    p.evidence = true;
                    // Pass/Fail consume the test, so another Evidence is not
                    // guaranteed to satisfy its precondition.
                    p.pending_test = false;
                }
                BlockType::Decision => {
                    p.claim = false;
                    p.hypothesis = false;
                    p.decision = true;
                }
                _ => {}
            }
        }
        Ok(p)
    }
}

#[async_trait]
pub trait ProposeCache: Send + Sync {
    async fn get(&self, key: &str) -> Option<StringProposal>;
    async fn put(&self, key: String, value: StringProposal);
}

#[derive(Default)]
pub struct InMemoryProposeCache(Mutex<BTreeMap<String, StringProposal>>);

#[async_trait]
impl ProposeCache for InMemoryProposeCache {
    async fn get(&self, key: &str) -> Option<StringProposal> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned()
    }
    async fn put(&self, key: String, value: StringProposal) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, value);
    }
}

#[derive(Clone, Debug)]
pub struct ComposedRun {
    pub base: ActId,
    pub tip: ActId,
    pub acta: Vec<ActId>,
    pub result: Artifact,
}

#[derive(Clone, Debug)]
pub struct GraphRunReport {
    pub branches: BTreeMap<String, ActId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ControlDirective {
    Continue,
    Repeat,
    Backtrack(ActId),
    GoTo(ActId),
    Halt,
}

#[derive(Clone, Debug)]
pub struct VisibilityAblationRun {
    pub branch: String,
    pub base: ActId,
    pub tip: ActId,
    pub invalidated: BTreeSet<ActId>,
    pub reproposed: Vec<ActId>,
    pub recommitted: Vec<ActId>,
}

#[derive(Clone, Debug)]
pub struct RunReport {
    pub branch: String,
    pub tip: ActId,
    pub successful_acta: u64,
    pub failed_acta: u64,
    pub cost_micros: u64,
    pub halted: bool,
    pub vote_analyses: Vec<VoteAnalysis>,
}

pub trait AdaptiveFanOut: Send + Sync {
    fn additional_samples(&self, analysis: &VoteAnalysis, current: usize) -> usize;
}

pub trait RankValue: Send + Sync {
    fn score(&self, artifact: &Artifact) -> i64;
}

pub struct ControlRankValue;
impl RankValue for ControlRankValue {
    fn score(&self, artifact: &Artifact) -> i64 {
        match artifact.delegated() {
            Artifact::Critique(value) => match value.severity {
                Severity::Weakening => 0,
                Severity::Fatal => 1,
            },
            Artifact::Evidence(value) => match value.outcome {
                Outcome::Fail => 0,
                Outcome::Inconclusive => 1,
                Outcome::Pass => 2,
            },
            Artifact::Decision(value) => match value.route {
                Route::Continue => 0,
                Route::GoTo(_) => 1,
                Route::Halt => 2,
            },
            _ => 0,
        }
    }
}

pub struct FixedFanOut;
impl AdaptiveFanOut for FixedFanOut {
    fn additional_samples(&self, _: &VoteAnalysis, _: usize) -> usize {
        0
    }
}

pub struct PrefetchedProposal {
    outcome: Result<StringProposal, acta_boundary::ProduceError>,
    latency_ms: u64,
}

pub struct Scheduler<'a, S, P, C> {
    store: &'a mut S,
    session: &'a mut Session,
    producer: Arc<P>,
    cache: &'a C,
    ranker: Arc<dyn RankValue>,
    adaptive: Arc<dyn AdaptiveFanOut>,
    started: Instant,
    successful: u64,
    failed: u64,
    cost_micros: u64,
    composed_step: Option<ComposedStep>,
    prefetched: BTreeMap<String, PrefetchedProposal>,
}

impl<'a, S, P, C> Scheduler<'a, S, P, C>
where
    S: ActaStore,
    P: StringPropose + 'static,
    C: ProposeCache,
{
    pub fn new(store: &'a mut S, session: &'a mut Session, producer: Arc<P>, cache: &'a C) -> Self {
        store
            .bind_root_projection(session.root().clone())
            .expect("scheduler store root must match its non-empty session");
        Self {
            store,
            session,
            producer,
            cache,
            ranker: Arc::new(ControlRankValue),
            adaptive: Arc::new(FixedFanOut),
            started: Instant::now(),
            successful: 0,
            failed: 0,
            cost_micros: 0,
            composed_step: None,
            prefetched: BTreeMap::new(),
        }
    }

    pub fn with_ranker(mut self, ranker: Arc<dyn RankValue>) -> Self {
        self.ranker = ranker;
        self
    }

    pub fn with_adaptive_fan_out(mut self, adaptive: Arc<dyn AdaptiveFanOut>) -> Self {
        self.adaptive = adaptive;
        self
    }

    fn initialize_accounting(&mut self) {
        self.started = Instant::now();
        self.successful = self
            .session
            .acta
            .iter()
            .filter_map(|id| self.store.get(id))
            .filter(|actum| matches!(actum.execution, Execution::Success))
            .count() as u64;
        self.failed = self
            .session
            .acta
            .iter()
            .filter_map(|id| self.store.get(id))
            .filter(|actum| matches!(actum.execution, Execution::Failure { .. }))
            .count() as u64;
        self.cost_micros = self
            .session
            .acta
            .iter()
            .filter_map(|id| self.store.get(id))
            .map(|actum| actum.metadata.cost_micros)
            .sum();
    }

    fn gate(&self, budget: &super::Budget) -> Result<(), super::EngineError> {
        if self.successful + self.failed >= budget.max_acta
            || (budget.cost_ceiling_micros > 0 && self.cost_micros >= budget.cost_ceiling_micros)
            || self.started.elapsed() >= budget.wall_clock
        {
            Err(super::EngineError::BudgetExhausted)
        } else {
            Ok(())
        }
    }

    fn charge(&mut self, cost_micros: u64) {
        self.cost_micros = self.cost_micros.saturating_add(cost_micros);
    }

    fn post_call_budget_reject(&self, budget: &super::Budget) -> Option<Reject> {
        let detail =
            if budget.cost_ceiling_micros > 0 && self.cost_micros > budget.cost_ceiling_micros {
                "cost ceiling exceeded"
            } else if self.started.elapsed() >= budget.wall_clock {
                "wall-clock limit exceeded"
            } else {
                return None;
            };
        Some(Reject {
            rule: "budget.exhausted".into(),
            field: "budget".into(),
            detail: detail.into(),
        })
    }

    fn input_hash(
        &self,
        block: BlockType,
        projection: &Projection,
        sample_index: Option<usize>,
        context: &Context,
    ) -> String {
        let mut metadata = self.metadata(None, 0, 0, 0, vec![]);
        metadata.input_identity = Some(InputIdentity::new(
            InputKind::Proposal,
            context,
            &sample_index,
        ));
        acta_core::input_hash(block, projection, &metadata).expect("input identity")
    }

    fn metadata(
        &self,
        raw_rejected: Option<String>,
        retry_count: u64,
        cost_micros: u64,
        latency_ms: u64,
        tool_calls: Vec<ToolCall>,
    ) -> Metadata {
        Metadata {
            producer: self.producer.producer_kind(),
            model: Some(self.producer.producer_identity()),
            sampling: Some(self.producer.sampling_parameters()),
            token_budget: Some(self.producer.render_token_budget()),
            input_identity: None,
            stages: StageVersions {
                render: RENDER_POLICY_VERSION.into(),
                serialize: SERIALIZE_TEMPLATE_VERSION.into(),
                parse: PARSE_VERSION.into(),
                validate: VALIDATE_VERSION.into(),
            },
            raw_rejected,
            composed_step: self.composed_step.clone(),
            retry_count,
            cost_micros,
            latency_ms,
            tool_calls,
        }
    }

    fn with_input_identity<T: serde::Serialize>(
        &self,
        mut metadata: Metadata,
        kind: InputKind,
        context: &Context,
        variation: &T,
    ) -> Metadata {
        metadata.input_identity = Some(InputIdentity::new(kind, context, variation));
        metadata
    }

    fn proposal_metadata(
        &self,
        input: (&Context, Option<usize>),
        raw_rejected: Option<String>,
        retry_count: u64,
        cost_micros: u64,
        latency_ms: u64,
        tool_calls: Vec<ToolCall>,
    ) -> Metadata {
        let (context, sample_index) = input;
        let mut metadata = self.metadata(
            raw_rejected,
            retry_count,
            cost_micros,
            latency_ms,
            tool_calls,
        );
        metadata.input_identity = Some(InputIdentity::new(
            InputKind::Proposal,
            context,
            &sample_index,
        ));
        metadata
    }

    fn record_failure(
        &mut self,
        parent: ActId,
        input_hash: String,
        block: BlockType,
        reject: Reject,
        metadata: Metadata,
    ) -> Result<(), super::EngineError> {
        let failed = Actum::failure(parent, input_hash, block, reject, metadata, now_ms());
        self.store.append(failed.clone())?;
        self.session.record(&failed);
        self.failed += 1;
        Ok(())
    }

    async fn propose_one(
        &mut self,
        parent: ActId,
        block: BlockType,
        sample_index: Option<usize>,
        initial_retry_count: usize,
        max_retries: usize,
        budget: &super::Budget,
    ) -> Result<Actum, super::EngineError> {
        let mut attempts = initial_retry_count;
        let final_attempt = initial_retry_count + max_retries;
        loop {
            let projection = acta_store::replay_checked(self.session, self.store, &parent)
                .map_err(|error| super::EngineError::System(error.to_string()))?;
            let context = render_trace_budgeted(
                self.store,
                &projection,
                &parent,
                block,
                self.producer.render_token_budget(),
            )?;
            let prompt = encode(&context);
            let input_hash = self.input_hash(block, &projection, sample_index, &context);
            let has_prefetched =
                sample_index.is_none() && self.prefetched.contains_key(&input_hash);
            if !has_prefetched {
                self.gate(budget)?;
            }
            let call_started = Instant::now();
            let mut call_cost = 0;
            let mut invoked = false;
            let mut prefetched_latency = None;
            let proposal = if sample_index.is_none() {
                if let Some(hit) = self.cache.get(&input_hash).await {
                    hit
                } else {
                    invoked = true;
                    let outcome = if let Some(prefetched) = self.prefetched.remove(&input_hash) {
                        prefetched_latency = Some(prefetched.latency_ms);
                        prefetched.outcome
                    } else {
                        self.producer
                            .propose_with_metadata(&prompt, sample_index)
                            .await
                    };
                    match outcome {
                        Ok(proposal) => proposal,
                        Err(error) => {
                            let latency = prefetched_latency
                                .unwrap_or_else(|| call_started.elapsed().as_millis() as u64);
                            let effect_cost = error.cost_micros();
                            let effect_tools = error.tool_calls();
                            self.charge(effect_cost);
                            let reject = Reject {
                                rule: "produce.error".into(),
                                field: "producer".into(),
                                detail: error.to_string(),
                            };
                            self.record_failure(
                                parent.clone(),
                                input_hash,
                                block,
                                reject,
                                self.proposal_metadata(
                                    (&context, sample_index),
                                    None,
                                    attempts as u64,
                                    effect_cost,
                                    latency,
                                    effect_tools,
                                ),
                            )?;
                            return Err(error.into());
                        }
                    }
                }
            } else {
                invoked = true;
                match self
                    .producer
                    .propose_with_metadata(&prompt, sample_index)
                    .await
                {
                    Ok(proposal) => proposal,
                    Err(error) => {
                        let latency = call_started.elapsed().as_millis() as u64;
                        let effect_cost = error.cost_micros();
                        let effect_tools = error.tool_calls();
                        self.charge(effect_cost);
                        let reject = Reject {
                            rule: "produce.error".into(),
                            field: "producer".into(),
                            detail: error.to_string(),
                        };
                        self.record_failure(
                            parent.clone(),
                            input_hash,
                            block,
                            reject,
                            self.proposal_metadata(
                                (&context, sample_index),
                                None,
                                attempts as u64,
                                effect_cost,
                                latency,
                                effect_tools,
                            ),
                        )?;
                        return Err(error.into());
                    }
                }
            };
            let call_latency =
                prefetched_latency.unwrap_or_else(|| call_started.elapsed().as_millis() as u64);
            if invoked {
                call_cost = proposal.cost_micros;
                self.charge(call_cost);
                if let Some(reject) = self.post_call_budget_reject(budget) {
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        block,
                        reject,
                        self.proposal_metadata(
                            (&context, sample_index),
                            Some(proposal.raw),
                            attempts as u64,
                            call_cost,
                            call_latency,
                            proposal.tool_calls,
                        ),
                    )?;
                    return Err(super::EngineError::BudgetExhausted);
                }
            }
            let decoded = parse_raw(&proposal.raw)
                .map_err(|error| Reject {
                    rule: "parse.json".into(),
                    field: "$".into(),
                    detail: error.to_string(),
                })
                .and_then(|value| decode_value(value, block))
                .and_then(|artifact| {
                    validate(&artifact, block, &context, &projection, self.store, &parent)
                        .map(|_| artifact)
                });
            match decoded {
                Ok(artifact) => {
                    if sample_index.is_none() {
                        self.cache.put(input_hash.clone(), proposal.clone()).await;
                    }
                    let actum = Actum::success(
                        parent,
                        input_hash,
                        artifact,
                        None,
                        self.proposal_metadata(
                            (&context, sample_index),
                            None,
                            attempts as u64,
                            call_cost,
                            call_latency,
                            proposal.tool_calls,
                        ),
                        now_ms(),
                    );
                    self.store.append(actum.clone())?;
                    self.session.record(&actum);
                    self.successful += 1;
                    return Ok(actum);
                }
                Err(reject) => {
                    let failed = Actum::failure(
                        parent.clone(),
                        input_hash,
                        block,
                        reject.clone(),
                        self.proposal_metadata(
                            (&context, sample_index),
                            Some(proposal.raw),
                            attempts as u64,
                            call_cost,
                            call_latency,
                            proposal.tool_calls,
                        ),
                        now_ms(),
                    );
                    self.store.append(failed.clone())?;
                    self.session.record(&failed);
                    self.failed += 1;
                    attempts += 1;
                    if attempts > final_attempt {
                        return Err(super::EngineError::Reject(reject));
                    }
                }
            }
        }
    }

    /// Fold a pipeline-declared artifact for `block` without a model call (the
    /// skip-LLM producer). `raw` is decoded and validated on the same path an
    /// LLM proposal would take, so a malformed or contract-violating injection
    /// records a failure actum and errors — there is nothing stochastic to
    /// retry. The full trace context (budget 0) is rendered so ref closure can
    /// see every ancestor the injection might legally target.
    fn inject_one(
        &mut self,
        parent: ActId,
        block: BlockType,
        raw: &str,
        budget: &super::Budget,
    ) -> Result<Actum, super::EngineError> {
        self.gate(budget)?;
        let projection = acta_store::replay_checked(self.session, self.store, &parent)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        let context = render_trace_budgeted(self.store, &projection, &parent, block, 0)?;
        let metadata = self.with_input_identity(
            Metadata {
                producer: ProducerKind::Injected,
                model: None,
                sampling: None,
                composed_step: self.composed_step.clone(),
                ..Metadata::default()
            },
            InputKind::Injected,
            &context,
            &raw,
        );
        let input_hash =
            acta_core::input_hash(block, &projection, &metadata).expect("input identity");
        match human_artifact(raw, block, &context, &projection, self.store, &parent) {
            Ok((artifact, _)) => {
                let actum = Actum::success(parent, input_hash, artifact, None, metadata, now_ms());
                self.store.append(actum.clone())?;
                self.session.record(&actum);
                self.successful += 1;
                Ok(actum)
            }
            Err(reject) => {
                self.record_failure(parent, input_hash, block, reject.clone(), metadata)?;
                Err(super::EngineError::Reject(reject))
            }
        }
    }

    async fn prefetch_graph_blocks(
        &mut self,
        items: &[(ActId, BlockType)],
    ) -> Result<(), super::EngineError> {
        let mut tasks = Vec::new();
        for (parent, block) in items {
            let projection = acta_store::replay_checked(self.session, self.store, parent)
                .map_err(|error| super::EngineError::System(error.to_string()))?;
            let context = render_trace_budgeted(
                self.store,
                &projection,
                parent,
                *block,
                self.producer.render_token_budget(),
            )?;
            let input_hash = self.input_hash(*block, &projection, None, &context);
            if self.cache.get(&input_hash).await.is_some() {
                continue;
            }
            let producer = Arc::clone(&self.producer);
            let prompt = encode(&context);
            let started = Instant::now();
            tasks.push((
                input_hash,
                started,
                tokio::spawn(async move { producer.propose_with_metadata(&prompt, None).await }),
            ));
        }
        for (input_hash, started, task) in tasks {
            let outcome = task
                .await
                .map_err(|error| super::EngineError::System(error.to_string()))?;
            self.prefetched.insert(
                input_hash,
                PrefetchedProposal {
                    outcome,
                    latency_ms: started.elapsed().as_millis() as u64,
                },
            );
        }
        Ok(())
    }

    async fn prefetch_samples(
        &mut self,
        parent: &ActId,
        block: BlockType,
        sample_indices: impl IntoIterator<Item = usize>,
    ) -> Result<(), super::EngineError> {
        let projection = acta_store::replay_checked(self.session, self.store, parent)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        let context = render_trace_budgeted(
            self.store,
            &projection,
            parent,
            block,
            self.producer.render_token_budget(),
        )?;
        let prompt = encode(&context);
        let mut tasks = Vec::new();
        for sample_index in sample_indices {
            let input_hash = self.input_hash(block, &projection, Some(sample_index), &context);
            let producer = Arc::clone(&self.producer);
            let prompt = prompt.clone();
            let started = Instant::now();
            tasks.push((
                input_hash,
                started,
                tokio::spawn(async move {
                    producer
                        .propose_with_metadata(&prompt, Some(sample_index))
                        .await
                }),
            ));
        }
        for (input_hash, started, task) in tasks {
            let outcome = task
                .await
                .map_err(|error| super::EngineError::System(error.to_string()))?;
            self.prefetched.insert(
                input_hash,
                PrefetchedProposal {
                    outcome,
                    latency_ms: started.elapsed().as_millis() as u64,
                },
            );
        }
        Ok(())
    }

    async fn fan_out(
        &mut self,
        parent: ActId,
        fan_out: (BlockType, usize, Strategy),
        max_retries: usize,
        budget: &super::Budget,
    ) -> Result<(Actum, Option<VoteAnalysis>), super::EngineError> {
        let (block, samples, strategy) = fan_out;
        if samples == 0 {
            return Err(super::EngineError::EmptyFanOut);
        }
        self.gate(budget)?;
        if self.successful + self.failed + samples as u64 + 1 > budget.max_acta {
            return Err(super::EngineError::BudgetExhausted);
        }
        let projection = acta_store::replay_checked(self.session, self.store, &parent)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        if strategy == Strategy::Union
            && block == BlockType::Evidence
            && projection.pending_tests.len() != 1
        {
            return Err(super::EngineError::InvalidPipelineGraph(
                "Evidence union requires exactly one pending Test at the fan-out position".into(),
            ));
        }
        let context = render_trace_budgeted(
            self.store,
            &projection,
            &parent,
            block,
            self.producer.render_token_budget(),
        )?;
        let prompt = encode(&context);
        let fanout_started = Instant::now();
        let mut tasks = Vec::with_capacity(samples);
        for sample_index in 0..samples {
            let producer = Arc::clone(&self.producer);
            let prompt = prompt.clone();
            tasks.push(tokio::spawn(async move {
                producer
                    .propose_with_metadata(&prompt, Some(sample_index))
                    .await
            }));
        }
        let mut outcomes = Vec::with_capacity(samples);
        for (sample_index, task) in tasks.into_iter().enumerate() {
            outcomes.push((sample_index, task.await));
        }
        let mut siblings = Vec::with_capacity(samples);
        let mut terminal_error = None;
        for (sample_index, outcome) in outcomes {
            let input_hash = self.input_hash(block, &projection, Some(sample_index), &context);
            let proposal = match outcome {
                Ok(Ok(proposal)) => proposal,
                Ok(Err(error)) => {
                    let effect_cost = error.cost_micros();
                    let effect_tools = error.tool_calls();
                    self.charge(effect_cost);
                    let reject = Reject {
                        rule: "produce.error".into(),
                        field: "producer".into(),
                        detail: error.to_string(),
                    };
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        block,
                        reject,
                        self.proposal_metadata(
                            (&context, Some(sample_index)),
                            None,
                            0,
                            effect_cost,
                            fanout_started.elapsed().as_millis() as u64,
                            effect_tools,
                        ),
                    )?;
                    if terminal_error.is_none() {
                        terminal_error = Some(super::EngineError::Produce(error));
                    }
                    continue;
                }
                Err(error) => {
                    let reject = Reject {
                        rule: "produce.join".into(),
                        field: "producer".into(),
                        detail: error.to_string(),
                    };
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        block,
                        reject,
                        self.proposal_metadata(
                            (&context, Some(sample_index)),
                            None,
                            0,
                            0,
                            fanout_started.elapsed().as_millis() as u64,
                            vec![],
                        ),
                    )?;
                    if terminal_error.is_none() {
                        terminal_error = Some(super::EngineError::System(error.to_string()));
                    }
                    continue;
                }
            };
            let call_cost = proposal.cost_micros;
            self.charge(call_cost);
            let call_latency = fanout_started.elapsed().as_millis() as u64;
            if let Some(reject) = self.post_call_budget_reject(budget) {
                self.record_failure(
                    parent.clone(),
                    input_hash,
                    block,
                    reject,
                    self.proposal_metadata(
                        (&context, Some(sample_index)),
                        Some(proposal.raw),
                        0,
                        call_cost,
                        call_latency,
                        proposal.tool_calls,
                    ),
                )?;
                terminal_error = Some(super::EngineError::BudgetExhausted);
                continue;
            }
            let decoded = parse_raw(&proposal.raw)
                .map_err(|error| Reject {
                    rule: "parse.json".into(),
                    field: "$".into(),
                    detail: error.to_string(),
                })
                .and_then(|value| decode_value(value, block))
                .and_then(|artifact| {
                    validate(&artifact, block, &context, &projection, self.store, &parent)
                        .map(|_| artifact)
                });
            match decoded {
                Ok(artifact) => {
                    let actum = Actum::success(
                        parent.clone(),
                        input_hash,
                        artifact.clone(),
                        None,
                        self.proposal_metadata(
                            (&context, Some(sample_index)),
                            None,
                            0,
                            call_cost,
                            call_latency,
                            proposal.tool_calls,
                        ),
                        now_ms(),
                    );
                    self.store.append(actum.clone())?;
                    self.session.record(&actum);
                    self.successful += 1;
                    siblings.push((actum.id, artifact));
                }
                Err(reject) => {
                    let failed = Actum::failure(
                        parent.clone(),
                        input_hash,
                        block,
                        reject.clone(),
                        self.proposal_metadata(
                            (&context, Some(sample_index)),
                            Some(proposal.raw),
                            0,
                            call_cost,
                            call_latency,
                            proposal.tool_calls,
                        ),
                        now_ms(),
                    );
                    self.store.append(failed.clone())?;
                    self.session.record(&failed);
                    self.failed += 1;
                    if max_retries == 0 || terminal_error.is_some() {
                        if terminal_error.is_none() {
                            terminal_error = Some(super::EngineError::Reject(reject));
                        }
                        continue;
                    }
                    // Retry this draw without moving the named branch; only the
                    // completed aggregate advances it.
                    let retry = self
                        .propose_one(
                            parent.clone(),
                            block,
                            Some(sample_index),
                            1,
                            max_retries - 1,
                            budget,
                        )
                        .await?;
                    let artifact = retry.artifact.ok_or_else(|| {
                        super::EngineError::System("successful retry had no artifact".into())
                    })?;
                    siblings.push((retry.id, artifact));
                }
            }
        }
        if let Some(error) = terminal_error {
            return Err(error);
        }
        if strategy == Strategy::Vote {
            loop {
                let provisional = aggregate_vote(&siblings)?;
                let Artifact::Aggregate(value) = &provisional else {
                    unreachable!()
                };
                let analysis = analyze_vote(value);
                let additional = self.adaptive.additional_samples(&analysis, siblings.len());
                if additional == 0 {
                    break;
                }
                let first_index = siblings.len();
                self.prefetch_samples(&parent, block, first_index..first_index + additional)
                    .await?;
                for sample_index in first_index..first_index + additional {
                    let draw = self
                        .propose_one(
                            parent.clone(),
                            block,
                            Some(sample_index),
                            0,
                            max_retries,
                            budget,
                        )
                        .await?;
                    let artifact = draw.artifact.ok_or_else(|| {
                        super::EngineError::System(
                            "successful adaptive draw had no artifact".into(),
                        )
                    })?;
                    siblings.push((draw.id, artifact));
                }
            }
        }
        let mut aggregate_cost = 0;
        let mut aggregate_latency = 0;
        let mut aggregate_producer = ProducerKind::Engine;
        let mut aggregate_tool_calls = Vec::new();
        let aggregate = match &strategy {
            Strategy::Vote => aggregate_vote(&siblings)?,
            Strategy::Union => aggregate_union(&siblings)?,
            Strategy::Rank => aggregate_rank(
                siblings
                    .iter()
                    .enumerate()
                    .map(|(index, (id, artifact))| {
                        (
                            id.clone(),
                            artifact.clone(),
                            self.ranker.score(artifact) * 1_000 - index as i64,
                        )
                    })
                    .collect(),
            )?,
            Strategy::Synthesize => {
                let mut synthesis_context = context.clone();
                synthesis_context.move_.block = BlockType::Aggregate;
                synthesis_context.move_.instruction =
                    "Synthesize all sibling artifacts into one result.".into();
                synthesis_context.obligations = acta_boundary::obligations(BlockType::Aggregate);
                synthesis_context
                    .material
                    .extend(siblings.iter().map(|(id, artifact)| Exhibit {
                        id: id.clone(),
                        block: artifact.block(),
                        content: serde_json::to_string(artifact).expect("artifact serialization"),
                        role: ExhibitRole::TargetCandidate,
                    }));
                let expected_siblings = siblings.iter().map(|x| x.0.clone()).collect::<Vec<_>>();
                let mut attempt = 0;
                loop {
                    self.gate(budget)?;
                    let started = Instant::now();
                    let proposal = match self
                        .producer
                        .propose_with_metadata(&encode(&synthesis_context), None)
                        .await
                    {
                        Ok(proposal) => proposal,
                        Err(error) => {
                            let latency = started.elapsed().as_millis() as u64;
                            let effect_cost = error.cost_micros();
                            let effect_tools = error.tool_calls();
                            self.charge(effect_cost);
                            let variation = (&expected_siblings, attempt);
                            let metadata = self.with_input_identity(
                                self.metadata(
                                    None,
                                    attempt as u64,
                                    effect_cost,
                                    latency,
                                    effect_tools,
                                ),
                                InputKind::Aggregate,
                                &synthesis_context,
                                &variation,
                            );
                            let input_hash =
                                acta_core::input_hash(BlockType::Aggregate, &projection, &metadata)
                                    .expect("input identity");
                            self.record_failure(
                                parent.clone(),
                                input_hash,
                                BlockType::Aggregate,
                                Reject {
                                    rule: "produce.error".into(),
                                    field: "producer".into(),
                                    detail: error.to_string(),
                                },
                                metadata,
                            )?;
                            return Err(error.into());
                        }
                    };
                    let proposal_cost = proposal.cost_micros;
                    self.charge(proposal_cost);
                    let latency = started.elapsed().as_millis() as u64;
                    if let Some(reject) = self.post_call_budget_reject(budget) {
                        let variation = (&expected_siblings, attempt);
                        let metadata = self.with_input_identity(
                            self.metadata(
                                Some(proposal.raw),
                                attempt as u64,
                                proposal_cost,
                                latency,
                                proposal.tool_calls,
                            ),
                            InputKind::Aggregate,
                            &synthesis_context,
                            &variation,
                        );
                        let input_hash =
                            acta_core::input_hash(BlockType::Aggregate, &projection, &metadata)
                                .expect("input identity");
                        self.record_failure(
                            parent.clone(),
                            input_hash,
                            BlockType::Aggregate,
                            reject,
                            metadata,
                        )?;
                        return Err(super::EngineError::BudgetExhausted);
                    }
                    let decoded = parse_raw(&proposal.raw)
                        .map_err(|error| Reject {
                            rule: "parse.json".into(),
                            field: "$".into(),
                            detail: error.to_string(),
                        })
                        .and_then(|value| decode_value(value, BlockType::Aggregate))
                        .and_then(|artifact| {
                            validate(
                                &artifact,
                                BlockType::Aggregate,
                                &synthesis_context,
                                &projection,
                                self.store,
                                &parent,
                            )?;
                            let Artifact::Aggregate(value) = &artifact else {
                                unreachable!()
                            };
                            if value.strategy != Strategy::Synthesize {
                                return Err(Reject {
                                    rule: "aggregate.strategy".into(),
                                    field: "strategy".into(),
                                    detail: "expected synthesize".into(),
                                });
                            }
                            if value.siblings != expected_siblings {
                                return Err(Reject {
                                    rule: "aggregate.siblings".into(),
                                    field: "siblings".into(),
                                    detail: "must include every sibling in order".into(),
                                });
                            }
                            Ok(artifact)
                        });
                    match decoded {
                        Ok(artifact) => {
                            aggregate_cost = proposal_cost;
                            aggregate_latency = latency;
                            aggregate_producer = self.producer.producer_kind();
                            aggregate_tool_calls = proposal.tool_calls;
                            break artifact;
                        }
                        Err(reject) => {
                            let variation = (&expected_siblings, attempt);
                            let metadata = self.with_input_identity(
                                self.metadata(
                                    Some(proposal.raw),
                                    attempt as u64,
                                    proposal_cost,
                                    latency,
                                    proposal.tool_calls,
                                ),
                                InputKind::Aggregate,
                                &synthesis_context,
                                &variation,
                            );
                            let input_hash =
                                acta_core::input_hash(BlockType::Aggregate, &projection, &metadata)
                                    .expect("input identity");
                            self.record_failure(
                                parent.clone(),
                                input_hash,
                                BlockType::Aggregate,
                                reject.clone(),
                                metadata,
                            )?;
                            if attempt >= max_retries {
                                return Err(super::EngineError::Reject(reject));
                            }
                            attempt += 1;
                        }
                    }
                }
            }
        };
        let mut aggregate_context = render_trace_budgeted(
            self.store,
            &projection,
            &parent,
            BlockType::Aggregate,
            self.producer.render_token_budget(),
        )?;
        aggregate_context
            .material
            .extend(siblings.iter().map(|(id, artifact)| Exhibit {
                id: id.clone(),
                block: artifact.block(),
                content: serde_json::to_string(artifact).expect("artifact serialization"),
                role: ExhibitRole::TargetCandidate,
            }));
        validate(
            &aggregate,
            BlockType::Aggregate,
            &aggregate_context,
            &projection,
            self.store,
            &parent,
        )?;
        let analysis = match &aggregate {
            Artifact::Aggregate(value) if strategy == Strategy::Vote => Some(analyze_vote(value)),
            _ => None,
        };
        let variation = (&strategy, siblings.iter().map(|x| &x.0).collect::<Vec<_>>());
        let aggregate_metadata = self.with_input_identity(
            Metadata {
                producer: aggregate_producer,
                ..self.metadata(
                    None,
                    0,
                    aggregate_cost,
                    aggregate_latency,
                    aggregate_tool_calls,
                )
            },
            InputKind::Aggregate,
            &aggregate_context,
            &variation,
        );
        let input_hash =
            acta_core::input_hash(BlockType::Aggregate, &projection, &aggregate_metadata)
                .expect("input identity");
        let aggregate_actum = Actum::success(
            parent,
            input_hash,
            aggregate,
            None,
            aggregate_metadata,
            now_ms(),
        );
        self.store.append(aggregate_actum.clone())?;
        self.session.record(&aggregate_actum);
        self.successful += 1;
        Ok((aggregate_actum, analysis))
    }

    fn control_directive(&self, actum: &Actum) -> ControlDirective {
        match actum.artifact.as_ref().map(Artifact::delegated) {
            Some(Artifact::Evidence(value)) if value.outcome == Outcome::Inconclusive => {
                ControlDirective::Repeat
            }
            Some(Artifact::Critique(value)) if value.severity == Severity::Fatal => self
                .store
                .parent_of(&value.target)
                .map(ControlDirective::Backtrack)
                .unwrap_or(ControlDirective::Continue),
            Some(Artifact::Evidence(value)) if value.outcome == Outcome::Fail => self
                .store
                .parent_of(&value.test)
                .map(ControlDirective::Backtrack)
                .unwrap_or(ControlDirective::Continue),
            Some(Artifact::Decision(value)) => match &value.route {
                Route::Continue => ControlDirective::Continue,
                Route::GoTo(target) => ControlDirective::GoTo(target.clone()),
                Route::Halt => ControlDirective::Halt,
            },
            _ => ControlDirective::Continue,
        }
    }

    fn backtrack_target(&self, actum: &Actum) -> Option<ActId> {
        match self.control_directive(actum) {
            ControlDirective::Backtrack(target) => Some(target),
            _ => None,
        }
    }

    async fn fan_out_pipeline(
        &mut self,
        parent: ActId,
        nodes: Vec<PipelineNode>,
        samples: usize,
        strategy: Strategy,
        max_retries: usize,
        budget: &super::Budget,
    ) -> Result<(Actum, Option<VoteAnalysis>), super::EngineError> {
        if samples == 0 {
            return Err(super::EngineError::EmptyFanOut);
        }
        let pipeline = ExecutablePipeline {
            nodes,
            budget: budget.clone(),
            max_retries,
        };
        pipeline.validate()?;
        let flattened = pipeline.flattened_nodes();
        let mut siblings = Vec::with_capacity(samples);
        if flattened
            .iter()
            .all(|node| matches!(node, PipelineNode::Block(_)))
        {
            let length = flattened.len();
            let mut cursors = vec![parent.clone(); samples];
            for (position, node) in flattened.iter().enumerate() {
                let PipelineNode::Block(block) = node else {
                    unreachable!()
                };
                let mut tasks = Vec::with_capacity(samples);
                for (sample_index, cursor) in cursors.iter().enumerate() {
                    let projection =
                        acta_store::replay_checked(self.session, self.store, cursor)
                            .map_err(|error| super::EngineError::System(error.to_string()))?;
                    let context = render_trace_budgeted(
                        self.store,
                        &projection,
                        cursor,
                        *block,
                        self.producer.render_token_budget(),
                    )?;
                    let variation = sample_index.saturating_mul(length).saturating_add(position);
                    let input_hash =
                        self.input_hash(*block, &projection, Some(variation), &context);
                    let producer = Arc::clone(&self.producer);
                    let prompt = encode(&context);
                    let started = Instant::now();
                    tasks.push((
                        input_hash,
                        started,
                        tokio::spawn(async move {
                            producer
                                .propose_with_metadata(&prompt, Some(variation))
                                .await
                        }),
                    ));
                }
                for (input_hash, started, task) in tasks {
                    let outcome = task
                        .await
                        .map_err(|error| super::EngineError::System(error.to_string()))?;
                    self.prefetched.insert(
                        input_hash,
                        PrefetchedProposal {
                            outcome,
                            latency_ms: started.elapsed().as_millis() as u64,
                        },
                    );
                }
                for (sample_index, cursor) in cursors.iter_mut().enumerate() {
                    self.composed_step = Some(ComposedStep {
                        base: parent.clone(),
                        sample_index,
                        position,
                        length,
                    });
                    let variation = sample_index.saturating_mul(length).saturating_add(position);
                    let actum = self
                        .propose_one(
                            cursor.clone(),
                            *block,
                            Some(variation),
                            0,
                            max_retries,
                            budget,
                        )
                        .await?;
                    *cursor = actum.id;
                }
            }
            self.composed_step = None;
            for cursor in cursors {
                let artifact = self
                    .store
                    .get(&cursor)
                    .and_then(|actum| actum.artifact.clone())
                    .ok_or_else(|| {
                        super::EngineError::System("composed step has no terminal artifact".into())
                    })?;
                siblings.push((cursor, artifact));
            }
        } else {
            for sample_index in 0..samples {
                let run = Box::pin(self.run_composed_step(parent.clone(), sample_index, &pipeline))
                    .await?;
                siblings.push((run.tip, run.result));
            }
        }
        self.gate(budget)?;
        let projection = acta_store::replay_checked(self.session, self.store, &parent)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        let mut context = render_trace_budgeted(
            self.store,
            &projection,
            &parent,
            BlockType::Aggregate,
            self.producer.render_token_budget(),
        )?;
        context
            .material
            .extend(siblings.iter().map(|(id, artifact)| Exhibit {
                id: id.clone(),
                block: artifact.block(),
                content: serde_json::to_string(artifact).expect("artifact serialization"),
                role: ExhibitRole::TargetCandidate,
            }));
        let mut aggregate_metadata = Metadata {
            producer: ProducerKind::Engine,
            ..self.metadata(None, 0, 0, 0, vec![])
        };
        let aggregate = match strategy {
            Strategy::Vote => aggregate_vote(&siblings)?,
            Strategy::Rank => aggregate_rank(
                siblings
                    .iter()
                    .enumerate()
                    .map(|(index, (id, artifact))| {
                        (
                            id.clone(),
                            artifact.clone(),
                            self.ranker.score(artifact) * 1_000 - index as i64,
                        )
                    })
                    .collect(),
            )?,
            Strategy::Union => aggregate_union(&siblings)?,
            Strategy::Synthesize => {
                let expected = siblings
                    .iter()
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>();
                let mut attempt = 0;
                loop {
                    self.gate(budget)?;
                    let started = Instant::now();
                    let proposal = self
                        .producer
                        .propose_with_metadata(&encode(&context), None)
                        .await?;
                    self.charge(proposal.cost_micros);
                    let variation = (&expected, attempt);
                    let metadata = self.with_input_identity(
                        self.metadata(
                            None,
                            attempt as u64,
                            proposal.cost_micros,
                            started.elapsed().as_millis() as u64,
                            proposal.tool_calls.clone(),
                        ),
                        InputKind::Aggregate,
                        &context,
                        &variation,
                    );
                    let input_hash =
                        acta_core::input_hash(BlockType::Aggregate, &projection, &metadata)
                            .expect("input identity");
                    let decoded = parse_raw(&proposal.raw)
                        .map_err(|error| Reject {
                            rule: "parse.json".into(),
                            field: "$".into(),
                            detail: error.to_string(),
                        })
                        .and_then(|value| decode_value(value, BlockType::Aggregate))
                        .and_then(|artifact| {
                            validate(
                                &artifact,
                                BlockType::Aggregate,
                                &context,
                                &projection,
                                self.store,
                                &parent,
                            )?;
                            let Artifact::Aggregate(value) = &artifact else {
                                unreachable!()
                            };
                            if value.strategy != Strategy::Synthesize || value.siblings != expected
                            {
                                return Err(Reject {
                                    rule: "aggregate.synthesize".into(),
                                    field: "siblings".into(),
                                    detail: "strategy and ordered siblings must match".into(),
                                });
                            }
                            Ok(artifact)
                        });
                    match decoded {
                        Ok(artifact) => {
                            aggregate_metadata = metadata;
                            break artifact;
                        }
                        Err(reject) => {
                            self.record_failure(
                                parent.clone(),
                                input_hash,
                                BlockType::Aggregate,
                                reject.clone(),
                                Metadata {
                                    raw_rejected: Some(proposal.raw),
                                    ..metadata
                                },
                            )?;
                            if attempt >= max_retries {
                                return Err(super::EngineError::Reject(reject));
                            }
                            attempt += 1;
                        }
                    }
                }
            }
        };
        validate(
            &aggregate,
            BlockType::Aggregate,
            &context,
            &projection,
            self.store,
            &parent,
        )?;
        let analysis = match &aggregate {
            Artifact::Aggregate(value) if strategy == Strategy::Vote => Some(analyze_vote(value)),
            _ => None,
        };
        let variation = (
            &strategy,
            siblings.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        );
        aggregate_metadata = self.with_input_identity(
            aggregate_metadata,
            InputKind::Aggregate,
            &context,
            &variation,
        );
        let input_hash =
            acta_core::input_hash(BlockType::Aggregate, &projection, &aggregate_metadata)
                .expect("input identity");
        let actum = Actum::success(
            parent,
            input_hash,
            aggregate,
            None,
            aggregate_metadata,
            now_ms(),
        );
        self.store.append(actum.clone())?;
        self.session.record(&actum);
        self.successful += 1;
        Ok((actum, analysis))
    }

    pub async fn run_composed_step(
        &mut self,
        base: ActId,
        sample_index: usize,
        pipeline: &ExecutablePipeline,
    ) -> Result<ComposedRun, super::EngineError> {
        pipeline.validate()?;
        let nodes = pipeline.flattened_nodes();
        let length = nodes.len();
        let mut cursor = base.clone();
        let mut acta = Vec::with_capacity(length);
        for (position, node) in nodes.iter().enumerate() {
            self.composed_step = Some(ComposedStep {
                base: base.clone(),
                sample_index,
                position,
                length,
            });
            let outcome = match node {
                PipelineNode::Block(block) => self
                    .propose_one(
                        cursor.clone(),
                        *block,
                        Some(sample_index.saturating_mul(length).saturating_add(position)),
                        0,
                        pipeline.max_retries,
                        &pipeline.budget,
                    )
                    .await
                    .map(|actum| (actum, None)),
                PipelineNode::InjectedBlock { block, raw } => self
                    .inject_one(cursor.clone(), *block, raw, &pipeline.budget)
                    .map(|actum| (actum, None)),
                PipelineNode::FanOut {
                    block,
                    samples,
                    strategy,
                } => {
                    self.fan_out(
                        cursor.clone(),
                        (*block, *samples, strategy.clone()),
                        pipeline.max_retries,
                        &pipeline.budget,
                    )
                    .await
                }
                PipelineNode::FanOutPipeline {
                    nodes,
                    samples,
                    strategy,
                } => {
                    self.fan_out_pipeline(
                        cursor.clone(),
                        nodes.clone(),
                        *samples,
                        strategy.clone(),
                        pipeline.max_retries,
                        &pipeline.budget,
                    )
                    .await
                }
                PipelineNode::SubPipeline(_) => unreachable!("sub-pipelines are flattened"),
            };
            self.composed_step = None;
            let (actum, _) = outcome?;
            cursor = actum.id.clone();
            acta.push(cursor.clone());
            if self.control_directive(&actum) != ControlDirective::Continue {
                break;
            }
        }
        let terminal = self
            .store
            .get(&cursor)
            .and_then(|actum| actum.artifact.clone())
            .ok_or_else(|| {
                super::EngineError::System("composed step has no terminal artifact".into())
            })?;
        Ok(ComposedRun {
            base,
            tip: cursor,
            acta,
            result: terminal,
        })
    }

    pub async fn run(
        &mut self,
        branch: impl Into<String>,
        pipeline: &ExecutablePipeline,
    ) -> Result<RunReport, super::EngineError> {
        pipeline.validate()?;
        self.session
            .verify_version()
            .map_err(super::EngineError::System)?;
        self.initialize_accounting();
        let initial_successful = self.successful;
        let initial_failed = self.failed;
        let initial_cost = self.cost_micros;
        let branch = branch.into();
        let nodes = pipeline.flattened_nodes();
        let mut cursor = self
            .session
            .branches
            .get(&branch)
            .cloned()
            .ok_or_else(|| super::EngineError::UnknownBranch(branch.clone()))?;
        let mut halted = false;
        let mut analyses = Vec::new();
        let mut goto_iterations = self
            .session
            .acta
            .iter()
            .filter_map(|id| self.store.get(id))
            .filter(|actum| {
                matches!(
                    actum.artifact.as_ref().map(Artifact::delegated),
                    Some(Artifact::Decision(Decision {
                        route: Route::GoTo(_),
                        ..
                    }))
                )
            })
            .count() as u64;
        loop {
            let projection = acta_store::replay_checked(self.session, self.store, &cursor)
                .map_err(|error| super::EngineError::System(error.to_string()))?;
            let node_index = projection.control.pipeline_position;
            let Some(node) = nodes.get(node_index) else {
                break;
            };
            self.gate(&pipeline.budget)?;
            let actum = match node {
                PipelineNode::Block(block) => {
                    self.propose_one(
                        cursor.clone(),
                        *block,
                        None,
                        0,
                        pipeline.max_retries,
                        &pipeline.budget,
                    )
                    .await?
                }
                PipelineNode::InjectedBlock { block, raw } => {
                    self.inject_one(cursor.clone(), *block, raw, &pipeline.budget)?
                }
                PipelineNode::FanOut {
                    block,
                    samples,
                    strategy,
                } => {
                    let (aggregate, analysis) = self
                        .fan_out(
                            cursor.clone(),
                            (*block, *samples, strategy.clone()),
                            pipeline.max_retries,
                            &pipeline.budget,
                        )
                        .await?;
                    if let Some(analysis) = analysis {
                        analyses.push(analysis);
                    }
                    aggregate
                }
                PipelineNode::FanOutPipeline {
                    nodes,
                    samples,
                    strategy,
                } => {
                    let (aggregate, analysis) = self
                        .fan_out_pipeline(
                            cursor.clone(),
                            nodes.clone(),
                            *samples,
                            strategy.clone(),
                            pipeline.max_retries,
                            &pipeline.budget,
                        )
                        .await?;
                    if let Some(analysis) = analysis {
                        analyses.push(analysis);
                    }
                    aggregate
                }
                PipelineNode::SubPipeline(_) => unreachable!("sub-pipelines are flattened"),
            };
            acta_store::advance_branch(self.session, &branch, &actum);
            cursor = actum.id.clone();
            if let Some(backtrack) = self.backtrack_target(&actum) {
                acta_store::move_branch_cursor(
                    self.session,
                    &branch,
                    &actum.id,
                    backtrack.clone(),
                )?;
                cursor = backtrack;
                continue;
            }
            if let Some(Artifact::Decision(decision)) =
                actum.artifact.as_ref().map(Artifact::delegated)
            {
                match &decision.route {
                    Route::Continue => {}
                    Route::Halt => {
                        halted = true;
                        break;
                    }
                    Route::GoTo(target) => {
                        goto_iterations += 1;
                        if goto_iterations > pipeline.budget.goto_iterations {
                            return Err(super::EngineError::BudgetExhausted);
                        }
                        acta_store::move_branch_cursor(
                            self.session,
                            &branch,
                            &actum.id,
                            target.clone(),
                        )?;
                        cursor = target.clone();
                    }
                }
            }
        }
        Ok(RunReport {
            branch,
            tip: cursor,
            successful_acta: self.successful - initial_successful,
            failed_acta: self.failed - initial_failed,
            cost_micros: self.cost_micros - initial_cost,
            halted,
            vote_analyses: analyses,
        })
    }

    async fn execute_graph_node(
        &mut self,
        parent: ActId,
        node: PipelineNode,
        budget: &super::Budget,
        max_retries: usize,
    ) -> Result<Actum, super::EngineError> {
        Ok(match node {
            PipelineNode::Block(block) => {
                self.propose_one(parent, block, None, 0, max_retries, budget)
                    .await?
            }
            PipelineNode::InjectedBlock { block, raw } => {
                self.inject_one(parent, block, &raw, budget)?
            }
            PipelineNode::FanOut {
                block,
                samples,
                strategy,
            } => {
                self.fan_out(parent, (block, samples, strategy), max_retries, budget)
                    .await?
                    .0
            }
            PipelineNode::FanOutPipeline {
                nodes,
                samples,
                strategy,
            } => {
                self.fan_out_pipeline(parent, nodes, samples, strategy, max_retries, budget)
                    .await?
                    .0
            }
            PipelineNode::SubPipeline(nodes) => {
                let pipeline = ExecutablePipeline {
                    nodes,
                    budget: budget.clone(),
                    max_retries,
                };
                let composed = self.run_composed_step(parent, 0, &pipeline).await?;
                self.store.get(&composed.tip).cloned().ok_or_else(|| {
                    super::EngineError::System("composed graph tip is missing".into())
                })?
            }
        })
    }

    /// Execute heterogeneous independent graph nodes on separate branches.
    /// A node with one dependency extends that dependency's tip. A multi-parent
    /// node is accepted only when all dependencies resolve to the same position;
    /// divergent tips require an explicit Aggregate or merge operation.
    pub async fn run_graph(
        &mut self,
        branch_prefix: &str,
        graph: &PipelineGraph,
        budget: &super::Budget,
        max_retries: usize,
    ) -> Result<GraphRunReport, super::EngineError> {
        self.session
            .verify_version()
            .map_err(super::EngineError::System)?;
        graph.validate_contracts(budget, max_retries)?;
        self.initialize_accounting();
        let base = self
            .session
            .branches
            .get(branch_prefix)
            .cloned()
            .ok_or_else(|| super::EngineError::UnknownBranch(branch_prefix.to_owned()))?;
        let mut tips = BTreeMap::<String, ActId>::new();
        let mut halted = false;
        let mut goto_iterations = 0_u64;
        for layer in graph.topological_layers()? {
            let mut prepared = Vec::with_capacity(layer.len());
            for graph_node in layer {
                let parent = match graph_node.after.iter().next() {
                    Some(id) => tips.get(id).cloned().ok_or_else(|| {
                        super::EngineError::InvalidPipelineGraph(format!(
                            "dependency {id} has no executed tip"
                        ))
                    })?,
                    None => base.clone(),
                };
                prepared.push((graph_node, parent));
            }
            let prefetch = prepared
                .iter()
                .filter_map(|(node, parent)| match node.node {
                    PipelineNode::Block(block) if block.commutes() => Some((parent.clone(), block)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            self.gate(budget)?;
            if self.successful + self.failed + prefetch.len() as u64 > budget.max_acta {
                return Err(super::EngineError::BudgetExhausted);
            }
            self.prefetch_graph_blocks(&prefetch).await?;

            let mut layer_error = None;
            for (graph_node, parent) in prepared {
                let branch = format!("{branch_prefix}-{}", graph_node.id);
                self.session.branch(&branch, parent.clone())?;
                let mut next_parent = parent;
                let outcome = loop {
                    let actum = match self
                        .execute_graph_node(
                            next_parent.clone(),
                            graph_node.node.clone(),
                            budget,
                            max_retries,
                        )
                        .await
                    {
                        Ok(actum) => actum,
                        Err(error) => break Err(error),
                    };
                    acta_store::advance_branch(self.session, &branch, &actum);
                    match self.control_directive(&actum) {
                        ControlDirective::Continue => break Ok(actum.id),
                        ControlDirective::Repeat => {
                            next_parent = actum.id;
                            if let Err(error) = self.gate(budget) {
                                break Err(error);
                            }
                        }
                        ControlDirective::Backtrack(target) => {
                            acta_store::move_branch_cursor(
                                self.session,
                                &branch,
                                &actum.id,
                                target.clone(),
                            )?;
                            halted = true;
                            break Ok(target);
                        }
                        ControlDirective::GoTo(target) => {
                            goto_iterations += 1;
                            if goto_iterations > budget.goto_iterations {
                                break Err(super::EngineError::BudgetExhausted);
                            }
                            acta_store::move_branch_cursor(
                                self.session,
                                &branch,
                                &actum.id,
                                target.clone(),
                            )?;
                            halted = true;
                            break Ok(target);
                        }
                        ControlDirective::Halt => {
                            halted = true;
                            break Ok(actum.id);
                        }
                    }
                };
                match outcome {
                    Ok(tip) => {
                        tips.insert(graph_node.id, tip);
                    }
                    Err(error) => {
                        if layer_error.is_none() {
                            layer_error = Some(error);
                        }
                    }
                }
            }
            if let Some(error) = layer_error {
                return Err(error);
            }
            if halted {
                break;
            }
        }
        Ok(GraphRunReport { branches: tips })
    }

    /// Remove a target from an addressed path and re-propose every later
    /// stochastic actum whose reconstructed context saw it. The original path
    /// remains immutable; results are written to a new branch.
    pub async fn run_visibility_ablation(
        &mut self,
        original_tip: &ActId,
        target: &ActId,
        new_branch: &str,
        budget: &super::Budget,
        max_retries: usize,
    ) -> Result<VisibilityAblationRun, super::EngineError> {
        self.session
            .verify_version()
            .map_err(super::EngineError::System)?;
        self.initialize_accounting();
        let invalidated = crate::visibility_cone(
            self.store,
            self.session.root(),
            &self.session.acta.iter().cloned().collect::<Vec<_>>(),
            target,
        )
        .map_err(|error| super::EngineError::System(error.to_string()))?;
        let structurally_invalidated = acta_core::structural_cone(
            self.store,
            &self.session.acta.iter().cloned().collect::<Vec<_>>(),
            target,
        );
        let path = parent_path(self.store, original_tip)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        if !path.iter().any(|actum| actum.id == *target) {
            return Err(super::EngineError::System(format!(
                "ablation target {target} is not on the addressed path"
            )));
        }
        let target_actum = self.store.get(target).ok_or_else(|| {
            super::EngineError::System(format!("unknown ablation target {target}"))
        })?;
        let base = target_actum.parent.clone();
        let suffix = path
            .into_iter()
            .skip_while(|actum| actum.id != *target)
            .skip(1)
            .cloned()
            .collect::<Vec<_>>();
        self.session.branch(new_branch, base.clone())?;
        let mut cursor = base.clone();
        let mut reproposed = Vec::new();
        let mut recommitted = Vec::new();
        let mut remapped = BTreeMap::new();
        for source in suffix {
            // The structural reference cone is removed for every producer.
            // Re-proposal applies only to the additional visibility-only cone;
            // otherwise a move that still names an omitted ancestor would fail
            // reference closure or target-lifecycle validation.
            if structurally_invalidated.contains(&source.id) {
                continue;
            }
            // Point-mass injected and engine-replayed artifacts are recommitted
            // with remapped references. An engine Aggregate is the exception:
            // visibility invalidation reaches its replica family, whose inputs
            // must be regenerated before the deterministic join is recomputed.
            let stochastic = match source.metadata.producer {
                ProducerKind::Injected => false,
                ProducerKind::Engine => source.block() == Some(BlockType::Aggregate),
                _ => true,
            };
            let actum = if invalidated.contains(&source.id) && stochastic {
                let configured_identity = self.producer.producer_identity();
                let configured_sampling = self.producer.sampling_parameters();
                let producer_matches = if let Some(Artifact::Aggregate(aggregate)) =
                    &source.artifact
                {
                    aggregate.siblings.iter().all(|id| {
                        self.store.get(id).is_some_and(|sibling| {
                            sibling.metadata.producer == self.producer.producer_kind()
                                && sibling.metadata.model.as_deref()
                                    == Some(configured_identity.as_str())
                                && sibling.metadata.sampling.as_deref()
                                    == Some(configured_sampling.as_str())
                        })
                    })
                } else {
                    source.metadata.producer == self.producer.producer_kind()
                        && source.metadata.model.as_deref() == Some(configured_identity.as_str())
                        && source.metadata.sampling.as_deref() == Some(configured_sampling.as_str())
                };
                if !producer_matches {
                    return Err(super::EngineError::ProducerUnavailable(format!(
                        "actum {} requires {:?} model={:?} sampling={:?}; configured producer is {:?} model={} sampling={}",
                        source.id, source.metadata.producer, source.metadata.model,
                        source.metadata.sampling, self.producer.producer_kind(),
                        configured_identity, configured_sampling,
                    )));
                }
                let block = source.block().ok_or_else(|| {
                    super::EngineError::System(format!(
                        "invalidated actum {} has no block",
                        source.id
                    ))
                })?;
                let proposed = if block == BlockType::Aggregate {
                    let aggregate = match source.artifact.as_ref() {
                        Some(Artifact::Aggregate(value)) => value,
                        _ => {
                            return Err(super::EngineError::System(format!(
                                "aggregate {} has no payload",
                                source.id
                            )))
                        }
                    };
                    let sibling_block = aggregate.result.block();
                    self.fan_out(
                        cursor.clone(),
                        (
                            sibling_block,
                            aggregate.siblings.len(),
                            aggregate.strategy.clone(),
                        ),
                        max_retries,
                        budget,
                    )
                    .await?
                    .0
                } else {
                    self.propose_one(cursor.clone(), block, None, 0, max_retries, budget)
                        .await?
                };
                reproposed.push(proposed.id.clone());
                proposed
            } else {
                let original = source.artifact.as_ref().ok_or_else(|| {
                    super::EngineError::System(format!("path actum {} has no artifact", source.id))
                })?;
                let projection = acta_store::replay_checked(self.session, self.store, &cursor)
                    .map_err(|error| super::EngineError::System(error.to_string()))?;
                let artifact = original.remap_references(&remapped);
                let context = acta_boundary::render_trace_budgeted(
                    self.store,
                    &projection,
                    &cursor,
                    artifact.block(),
                    0,
                )?;
                let variation = ("visibility-replay", &source.id);
                let metadata = self.with_input_identity(
                    Metadata {
                        producer: ProducerKind::Engine,
                        model: Some("acta-engine::visibility-ablation-replay".into()),
                        ..Metadata::default()
                    },
                    InputKind::VisibilityReplay,
                    &context,
                    &variation,
                );
                let input_hash = acta_core::input_hash(artifact.block(), &projection, &metadata)
                    .expect("input identity");
                let replayed = Actum::success(
                    cursor.clone(),
                    input_hash,
                    artifact,
                    None,
                    metadata,
                    source.timestamp_ms,
                );
                self.store.append(replayed.clone())?;
                self.session.record(&replayed);
                self.successful += 1;
                recommitted.push(replayed.id.clone());
                replayed
            };
            remapped.insert(source.id.clone(), actum.id.clone());
            acta_store::advance_branch(self.session, new_branch, &actum);
            cursor = actum.id.clone();
        }
        Ok(VisibilityAblationRun {
            branch: new_branch.into(),
            base,
            tip: cursor,
            invalidated,
            reproposed,
            recommitted,
        })
    }

    pub async fn run_frontier<F>(
        &mut self,
        branch_prefix: &str,
        width: usize,
        pipeline: &ExecutablePipeline,
        score: F,
    ) -> Result<Vec<RunReport>, super::EngineError>
    where
        F: Fn(&Projection) -> i64,
    {
        if width == 0 {
            return Ok(Vec::new());
        }
        let mut candidates = self
            .session
            .frontier
            .iter()
            .map(|id| {
                let projection = acta_store::replay_checked(self.session, self.store, id)
                    .map_err(|error| super::EngineError::System(error.to_string()))?;
                Ok((score(&projection), id.clone()))
            })
            .collect::<Result<Vec<_>, super::EngineError>>()?;
        candidates.sort_by(|left, right| right.cmp(left));
        candidates.truncate(width);
        let mut reports = Vec::with_capacity(candidates.len());
        for (index, (_, tip)) in candidates.into_iter().enumerate() {
            let branch = format!("{branch_prefix}-{index}");
            self.session.branch(&branch, tip)?;
            reports.push(self.run(branch, pipeline).await?);
        }
        Ok(reports)
    }
}
