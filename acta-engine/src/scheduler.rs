use acta_boundary::{
    aggregate_rank, aggregate_union, aggregate_vote, encode, parse_raw, render_active,
    StringProposal, StringPropose, PARSE_VERSION, RENDER_POLICY_VERSION,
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
    FanOut {
        block: BlockType,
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
    pub fn linearize(&self) -> Result<Vec<PipelineNode>, super::EngineError> {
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
            output.push(next.node.clone());
        }
        Ok(output)
    }
}

#[derive(Clone, Debug, Default)]
struct SymbolicProjection {
    thought: bool,
    claim: bool,
    hypothesis: bool,
    assumption: bool,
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

    pub fn validate(&self) -> Result<(), super::EngineError> {
        let nodes = self.flattened_nodes();
        if nodes.is_empty() {
            return Err(super::EngineError::IllTyped(BlockType::Thought));
        }
        let mut p = SymbolicProjection::default();
        for node in &nodes {
            let block = match node {
                PipelineNode::Block(block) => *block,
                PipelineNode::FanOut { block, samples, .. } => {
                    if *samples == 0 {
                        return Err(super::EngineError::EmptyFanOut);
                    }
                    *block
                }
                PipelineNode::SubPipeline(_) => unreachable!("sub-pipelines are flattened"),
            };
            let legal = match block {
                BlockType::Thought | BlockType::Assumption => true,
                BlockType::Hypothesis => p.thought,
                BlockType::Claim => p.thought || p.evidence,
                BlockType::Critique => p.claim || p.hypothesis || p.assumption,
                BlockType::CounterExample | BlockType::Test => p.claim || p.hypothesis,
                BlockType::Evidence => p.pending_test,
                BlockType::Decision => true,
                BlockType::Aggregate => false,
                BlockType::Output => p.decision,
            };
            if !legal {
                return Err(super::EngineError::IllTyped(block));
            }
            match block {
                BlockType::Thought => p.thought = true,
                BlockType::Hypothesis => p.hypothesis = true,
                BlockType::Claim => p.claim = true,
                BlockType::Assumption => p.assumption = true,
                BlockType::Test => p.pending_test = true,
                BlockType::Evidence => {
                    p.evidence = true;
                    // The runtime outcome may be inconclusive, which preserves pending.
                    p.pending_test = true;
                }
                BlockType::Decision => p.decision = true,
                _ => {}
            }
        }
        Ok(())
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
}

impl<'a, S, P, C> Scheduler<'a, S, P, C>
where
    S: ActaStore,
    P: StringPropose + 'static,
    C: ProposeCache,
{
    pub fn new(store: &'a mut S, session: &'a mut Session, producer: Arc<P>, cache: &'a C) -> Self {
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

    fn input_hash(
        &self,
        block: BlockType,
        projection: &Projection,
        sample_index: Option<usize>,
    ) -> String {
        canonical_hash(&(
            block,
            projection,
            RENDER_POLICY_VERSION,
            SERIALIZE_TEMPLATE_VERSION,
            PARSE_VERSION,
            VALIDATE_VERSION,
            self.producer.producer_identity(),
            self.producer.sampling_parameters(),
            self.producer.render_token_budget(),
            sample_index,
        ))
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
            stages: StageVersions {
                render: RENDER_POLICY_VERSION.into(),
                serialize: SERIALIZE_TEMPLATE_VERSION.into(),
                parse: PARSE_VERSION.into(),
                validate: VALIDATE_VERSION.into(),
            },
            raw_rejected,
            retry_count,
            cost_micros,
            latency_ms,
            tool_calls,
        }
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
            self.gate(budget)?;
            let projection = acta_store::replay_checked(self.session, self.store, &parent)
                .map_err(|error| super::EngineError::System(error.to_string()))?;
            let context = render_active(&projection, block);
            let prompt = encode(&context);
            let input_hash = self.input_hash(block, &projection, sample_index);
            let call_started = Instant::now();
            let mut call_cost = 0;
            let proposal = if sample_index.is_none() {
                if let Some(hit) = self.cache.get(&input_hash).await {
                    hit
                } else {
                    self.cost_micros += 1;
                    call_cost = 1;
                    self.producer
                        .propose_with_metadata(&prompt, sample_index)
                        .await?
                }
            } else {
                self.cost_micros += 1;
                call_cost = 1;
                self.producer
                    .propose_with_metadata(&prompt, sample_index)
                    .await?
            };
            let call_latency = call_started.elapsed().as_millis() as u64;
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
                        self.metadata(
                            None,
                            attempts as u64,
                            call_cost,
                            call_latency,
                            proposal.tool_calls,
                        ),
                        now_ms(),
                    );
                    self.store.append(actum.clone())?;
                    self.successful += 1;
                    return Ok(actum);
                }
                Err(reject) => {
                    let failed = Actum::failure(
                        parent.clone(),
                        input_hash,
                        reject.clone(),
                        self.metadata(
                            Some(proposal.raw),
                            attempts as u64,
                            call_cost,
                            call_latency,
                            proposal.tool_calls,
                        ),
                        now_ms(),
                    );
                    self.store.append(failed)?;
                    self.failed += 1;
                    attempts += 1;
                    if attempts > final_attempt {
                        return Err(super::EngineError::Reject(reject));
                    }
                }
            }
        }
    }

    async fn propose_commuting(
        &mut self,
        parent: ActId,
        blocks: &[BlockType],
        budget: &super::Budget,
    ) -> Result<Actum, super::EngineError> {
        let projection = acta_store::replay_checked(self.session, self.store, &parent)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        if self.successful + self.failed + blocks.len() as u64 > budget.max_acta {
            return Err(super::EngineError::BudgetExhausted);
        }
        let mut tasks = Vec::with_capacity(blocks.len());
        let mut misses = 0_u64;
        for block in blocks.iter().copied() {
            let producer = Arc::clone(&self.producer);
            let context = render_active(&projection, block);
            let prompt = encode(&context);
            let input_hash = self.input_hash(block, &projection, None);
            let cached = self.cache.get(&input_hash).await;
            let is_miss = cached.is_none();
            if is_miss {
                misses += 1;
            }
            tasks.push((
                block,
                context,
                input_hash,
                is_miss,
                tokio::spawn(async move {
                    match cached {
                        Some(raw) => Ok(raw),
                        None => producer.propose_with_metadata(&prompt, None).await,
                    }
                }),
            ));
        }
        if budget.cost_ceiling_micros > 0 && self.cost_micros + misses > budget.cost_ceiling_micros
        {
            return Err(super::EngineError::BudgetExhausted);
        }
        self.cost_micros += misses;
        let mut cursor = parent.clone();
        let mut last = None;
        for (block, context, input_hash, is_miss, task) in tasks {
            let proposal = task
                .await
                .map_err(|error| super::EngineError::System(error.to_string()))??;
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
            let artifact = match decoded {
                Ok(artifact) => artifact,
                Err(reject) => {
                    let failed = Actum::failure(
                        parent.clone(),
                        input_hash,
                        reject.clone(),
                        self.metadata(
                            Some(proposal.raw),
                            0,
                            u64::from(is_miss),
                            0,
                            proposal.tool_calls,
                        ),
                        now_ms(),
                    );
                    self.store.append(failed)?;
                    self.failed += 1;
                    return Err(super::EngineError::Reject(reject));
                }
            };
            if is_miss {
                self.cache.put(input_hash.clone(), proposal.clone()).await;
            }
            let actum = Actum::success(
                cursor,
                input_hash,
                artifact,
                None,
                self.metadata(None, 0, u64::from(is_miss), 0, proposal.tool_calls),
                now_ms(),
            );
            self.store.append(actum.clone())?;
            self.successful += 1;
            cursor = actum.id.clone();
            last = Some(actum);
        }
        last.ok_or_else(|| super::EngineError::System("empty commuting segment".into()))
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
        if budget.cost_ceiling_micros > 0
            && self.cost_micros + samples as u64 > budget.cost_ceiling_micros
        {
            return Err(super::EngineError::BudgetExhausted);
        }
        let projection = acta_store::replay_checked(self.session, self.store, &parent)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        let context = render_active(&projection, block);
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
        self.cost_micros += samples as u64;
        let mut siblings = Vec::with_capacity(samples);
        for (sample_index, task) in tasks.into_iter().enumerate() {
            let proposal = task
                .await
                .map_err(|error| super::EngineError::System(error.to_string()))??;
            let call_latency = fanout_started.elapsed().as_millis() as u64;
            let input_hash = self.input_hash(block, &projection, Some(sample_index));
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
                        self.metadata(None, 0, 1, call_latency, proposal.tool_calls),
                        now_ms(),
                    );
                    self.store.append(actum.clone())?;
                    self.successful += 1;
                    siblings.push((actum.id, artifact));
                }
                Err(reject) => {
                    let failed = Actum::failure(
                        parent.clone(),
                        input_hash,
                        reject.clone(),
                        self.metadata(Some(proposal.raw), 0, 1, call_latency, proposal.tool_calls),
                        now_ms(),
                    );
                    self.store.append(failed)?;
                    self.failed += 1;
                    if max_retries == 0 {
                        return Err(super::EngineError::Reject(reject));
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
                    let proposal = self
                        .producer
                        .propose_with_metadata(&encode(&synthesis_context), None)
                        .await?;
                    self.cost_micros += 1;
                    let latency = started.elapsed().as_millis() as u64;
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
                            aggregate_cost = 1;
                            aggregate_latency = latency;
                            aggregate_producer = self.producer.producer_kind();
                            aggregate_tool_calls = proposal.tool_calls;
                            break artifact;
                        }
                        Err(reject) => {
                            let input_hash = canonical_hash(&(
                                BlockType::Aggregate,
                                &projection,
                                &expected_siblings,
                                attempt,
                            ));
                            let failed = Actum::failure(
                                parent.clone(),
                                input_hash,
                                reject.clone(),
                                self.metadata(
                                    Some(proposal.raw),
                                    attempt as u64,
                                    1,
                                    latency,
                                    proposal.tool_calls,
                                ),
                                now_ms(),
                            );
                            self.store.append(failed)?;
                            self.failed += 1;
                            if attempt >= max_retries {
                                return Err(super::EngineError::Reject(reject));
                            }
                            attempt += 1;
                        }
                    }
                }
            }
        };
        let mut aggregate_context = context;
        aggregate_context.move_.block = BlockType::Aggregate;
        aggregate_context.move_.instruction = "Join sibling artifacts.".into();
        aggregate_context.obligations = acta_boundary::obligations(BlockType::Aggregate);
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
        let input_hash = canonical_hash(&(
            BlockType::Aggregate,
            &projection,
            &strategy,
            siblings.iter().map(|x| &x.0).collect::<Vec<_>>(),
        ));
        let aggregate_actum = Actum::success(
            parent,
            input_hash,
            aggregate,
            None,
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
            now_ms(),
        );
        self.store.append(aggregate_actum.clone())?;
        self.successful += 1;
        Ok((aggregate_actum, analysis))
    }

    fn backtrack_target(&self, actum: &Actum) -> Option<ActId> {
        match actum.artifact.as_ref()?.delegated() {
            Artifact::Critique(value) if value.severity == Severity::Fatal => {
                self.store.parent_of(&value.target)
            }
            Artifact::Evidence(value) if value.outcome == Outcome::Fail => {
                self.store.parent_of(&value.test)
            }
            _ => None,
        }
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
        self.successful = self
            .store
            .ids()
            .iter()
            .filter_map(|id| self.store.get(id))
            .filter(|a| matches!(a.execution, Execution::Success))
            .count() as u64;
        self.failed = self
            .store
            .ids()
            .iter()
            .filter_map(|id| self.store.get(id))
            .filter(|a| matches!(a.execution, Execution::Failure { .. }))
            .count() as u64;
        self.cost_micros = self
            .store
            .ids()
            .iter()
            .filter_map(|id| self.store.get(id))
            .map(|a| a.metadata.cost_micros)
            .sum();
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
            .unwrap_or_else(ActId::root);
        let mut halted = false;
        let mut analyses = Vec::new();
        let mut goto_iterations = self
            .store
            .ids()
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
            let commuting = nodes[node_index..]
                .iter()
                .map_while(|candidate| match candidate {
                    PipelineNode::Block(block) if block.commutes() => {
                        let precondition = match block {
                            BlockType::Thought | BlockType::Assumption => true,
                            BlockType::Hypothesis => projection
                                .material
                                .values()
                                .any(|artifact| matches!(artifact, Artifact::Thought(_))),
                            BlockType::Evidence => !projection.pending_tests.is_empty(),
                            _ => false,
                        };
                        precondition.then_some(*block)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            let actum = if commuting.len() > 1 {
                self.propose_commuting(cursor.clone(), &commuting, &pipeline.budget)
                    .await?
            } else {
                match node {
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
                    PipelineNode::SubPipeline(_) => unreachable!("sub-pipelines are flattened"),
                }
            };
            acta_store::advance_branch(self.session, &branch, &actum);
            cursor = actum.id.clone();
            if let Some(backtrack) = self.backtrack_target(&actum) {
                cursor = backtrack;
                self.session.branches.insert(branch.clone(), cursor.clone());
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
                        cursor = target.clone();
                        self.session.branches.insert(branch.clone(), cursor.clone());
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
            self.session.branch(&branch, tip);
            reports.push(self.run(branch, pipeline).await?);
        }
        Ok(reports)
    }
}
