use acta_boundary::{
    aggregate_union, aggregate_vote, encode, parse_raw, render_active, StringPropose,
    PARSE_VERSION, RENDER_POLICY_VERSION, SERIALIZE_TEMPLATE_VERSION, VALIDATE_VERSION,
};
use acta_core::*;
use acta_store::{ActaStore, Session};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Debug)]
pub enum PipelineNode {
    Block(BlockType),
    FanOut {
        block: BlockType,
        samples: usize,
        strategy: Strategy,
    },
}

#[derive(Clone, Debug)]
pub struct ExecutablePipeline {
    pub nodes: Vec<PipelineNode>,
    pub budget: super::Budget,
    pub max_retries: usize,
}

#[derive(Clone, Debug, Default)]
struct SymbolicProjection {
    claim: bool,
    hypothesis: bool,
    assumption: bool,
    pending_test: bool,
    decision: bool,
}

impl ExecutablePipeline {
    pub fn validate(&self) -> Result<(), super::EngineError> {
        if self.nodes.is_empty() {
            return Err(super::EngineError::IllTyped(BlockType::Thought));
        }
        let mut p = SymbolicProjection::default();
        for node in &self.nodes {
            let block = match node {
                PipelineNode::Block(block) => *block,
                PipelineNode::FanOut { block, samples, .. } => {
                    if *samples == 0 {
                        return Err(super::EngineError::EmptyFanOut);
                    }
                    *block
                }
            };
            let legal = match block {
                BlockType::Thought
                | BlockType::Hypothesis
                | BlockType::Claim
                | BlockType::Assumption => true,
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
                BlockType::Hypothesis => p.hypothesis = true,
                BlockType::Claim => p.claim = true,
                BlockType::Assumption => p.assumption = true,
                BlockType::Test => p.pending_test = true,
                BlockType::Decision => p.decision = true,
                _ => {}
            }
        }
        Ok(())
    }
}

#[async_trait]
pub trait ProposeCache: Send + Sync {
    async fn get(&self, key: &str) -> Option<String>;
    async fn put(&self, key: String, value: String);
}

#[derive(Default)]
pub struct InMemoryProposeCache(Mutex<BTreeMap<String, String>>);

#[async_trait]
impl ProposeCache for InMemoryProposeCache {
    async fn get(&self, key: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned()
    }
    async fn put(&self, key: String, value: String) {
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
    started: Instant,
    successful: u64,
    failed: u64,
    cost_micros: u64,
    goto_count: u64,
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
            started: Instant::now(),
            successful: 0,
            failed: 0,
            cost_micros: 0,
            goto_count: 0,
        }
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

    fn metadata(&self, raw_rejected: Option<String>, retry_count: u64) -> Metadata {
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
            ..Metadata::default()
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
            let raw = if sample_index.is_none() {
                if let Some(hit) = self.cache.get(&input_hash).await {
                    hit
                } else {
                    self.cost_micros += 1;
                    self.producer.propose_str(&prompt, sample_index).await?
                }
            } else {
                self.cost_micros += 1;
                self.producer.propose_str(&prompt, sample_index).await?
            };
            let decoded = parse_raw(&raw)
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
                        self.cache.put(input_hash.clone(), raw.clone()).await;
                    }
                    let actum = Actum::success(
                        parent,
                        input_hash,
                        artifact,
                        None,
                        self.metadata(None, attempts as u64),
                        0,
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
                        self.metadata(Some(raw), attempts as u64),
                        0,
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
        let mut tasks = Vec::with_capacity(samples);
        for sample_index in 0..samples {
            let producer = Arc::clone(&self.producer);
            let prompt = prompt.clone();
            tasks.push(tokio::spawn(async move {
                producer.propose_str(&prompt, Some(sample_index)).await
            }));
        }
        self.cost_micros += samples as u64;
        let mut siblings = Vec::with_capacity(samples);
        for (sample_index, task) in tasks.into_iter().enumerate() {
            let raw = task
                .await
                .map_err(|error| super::EngineError::System(error.to_string()))??;
            let input_hash = self.input_hash(block, &projection, Some(sample_index));
            let decoded = parse_raw(&raw)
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
                        self.metadata(None, 0),
                        0,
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
                        self.metadata(Some(raw), 0),
                        0,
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
        let aggregate = match &strategy {
            Strategy::Vote => aggregate_vote(&siblings)?,
            Strategy::Union => aggregate_union(&siblings)?,
            Strategy::Rank => {
                return Err(super::EngineError::System(
                    "rank fan-out requires an explicit value function".into(),
                ))
            }
            Strategy::Synthesize => {
                return Err(super::EngineError::System(
                    "synthesize is a separate stochastic Aggregate proposal".into(),
                ))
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
                producer: ProducerKind::Engine,
                ..self.metadata(None, 0)
            },
            0,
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
        mut self,
        branch: impl Into<String>,
        pipeline: &ExecutablePipeline,
    ) -> Result<RunReport, super::EngineError> {
        pipeline.validate()?;
        self.session
            .verify_version()
            .map_err(super::EngineError::System)?;
        let branch = branch.into();
        let mut cursor = self
            .session
            .branches
            .get(&branch)
            .cloned()
            .unwrap_or_else(ActId::root);
        let mut halted = false;
        let mut analyses = Vec::new();
        for node in &pipeline.nodes {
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
                        self.goto_count += 1;
                        if self.goto_count > pipeline.budget.goto_iterations {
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
            successful_acta: self.successful,
            failed_acta: self.failed,
            cost_micros: self.cost_micros,
            halted,
            vote_analyses: analyses,
        })
    }
}
