//! The scheduler's state and the accounting every execution path shares.
//! Proposal, aggregation, pipeline execution, and ablation each extend this
//! type from their own module.

use acta_boundary::{
    StringProposal, StringPropose, PARSE_VERSION, RENDER_POLICY_VERSION,
    SERIALIZE_TEMPLATE_VERSION, VALIDATE_VERSION,
};
use acta_core::{
    identified, ActId, Actum, Artifact, BlockType, ComposedStep, Context, Execution, InputKind,
    Metadata, Outcome, Projection, Reject, Route, Severity, StageVersions, ToolCall, VoteAnalysis,
};
use acta_store::{ActaStore, Session};
use async_trait::async_trait;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[async_trait]
pub trait ProposeCache: Send + Sync {
    async fn get(&self, key: &str) -> Option<Arc<StringProposal>>;
    async fn put(&self, key: String, value: Arc<StringProposal>);
}

#[derive(Default)]
pub struct InMemoryProposeCache(Mutex<BTreeMap<String, Arc<StringProposal>>>);

#[async_trait]
impl ProposeCache for InMemoryProposeCache {
    async fn get(&self, key: &str) -> Option<Arc<StringProposal>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned()
    }
    async fn put(&self, key: String, value: Arc<StringProposal>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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

/// What a committed actum tells the scheduler to do next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ControlDirective {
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

pub(crate) enum PrefetchedOutcome {
    Success(StringProposal),
    Failure {
        error: acta_boundary::ProduceError,
        cost_micros: u64,
        tool_calls: Vec<ToolCall>,
    },
}

pub(crate) struct PrefetchedProposal {
    pub(crate) outcome: PrefetchedOutcome,
    pub(crate) latency_ms: u64,
}

pub struct Scheduler<'a, S, P, C> {
    pub(crate) store: &'a mut S,
    pub(crate) session: &'a mut Session,
    pub(crate) producer: Arc<P>,
    pub(crate) cache: &'a C,
    pub(crate) ranker: Arc<dyn RankValue>,
    pub(crate) adaptive: Arc<dyn AdaptiveFanOut>,
    pub(crate) started: Instant,
    pub(crate) successful: u64,
    pub(crate) failed: u64,
    pub(crate) cost_micros: u64,
    pub(crate) composed_step: Option<ComposedStep>,
    pub(crate) proposal_kind: InputKind,
    pub(crate) prefetched: BTreeMap<String, PrefetchedProposal>,
}

impl<'a, S, P, C> Scheduler<'a, S, P, C>
where
    S: ActaStore,
    P: StringPropose + 'static,
    C: ProposeCache,
{
    /// Bind a scheduler to a store and session.
    ///
    /// Fails when the store already holds acta folded from a different root
    /// than the session declares — a mismatch that would silently reproject
    /// every subsequent commit against the wrong initial state.
    pub fn new(
        store: &'a mut S,
        session: &'a mut Session,
        producer: Arc<P>,
        cache: &'a C,
    ) -> Result<Self, super::EngineError> {
        store.bind_root_projection(session.root().clone())?;
        Ok(Self {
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
            proposal_kind: InputKind::Proposal,
            prefetched: BTreeMap::new(),
        })
    }

    pub fn with_ranker(mut self, ranker: Arc<dyn RankValue>) -> Self {
        self.ranker = ranker;
        self
    }

    pub fn with_adaptive_fan_out(mut self, adaptive: Arc<dyn AdaptiveFanOut>) -> Self {
        self.adaptive = adaptive;
        self
    }

    pub(crate) fn initialize_accounting(&mut self) {
        let (successful, failed, cost_micros) = self
            .session
            .acta
            .iter()
            .filter_map(|id| self.store.get(id))
            .fold((0, 0, 0), |(successful, failed, cost), actum| {
                let cost = cost + actum.metadata.cost_micros;
                match actum.execution {
                    Execution::Success => (successful + 1, failed, cost),
                    Execution::Failure { .. } => (successful, failed + 1, cost),
                }
            });
        self.successful = successful;
        self.failed = failed;
        self.cost_micros = cost_micros;
        // Setup and replay accounting are outside the execution deadline.
        self.started = Instant::now();
    }

    pub(crate) fn gate(&self, budget: &super::Budget) -> Result<(), super::EngineError> {
        if self.successful + self.failed >= budget.max_acta
            || (budget.cost_ceiling_micros > 0 && self.cost_micros >= budget.cost_ceiling_micros)
            || self.started.elapsed() >= budget.wall_clock
        {
            Err(super::EngineError::BudgetExhausted)
        } else {
            Ok(())
        }
    }

    pub(crate) fn remaining(&self, budget: &super::Budget) -> Result<Duration, super::EngineError> {
        budget
            .wall_clock
            .checked_sub(self.started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or(super::EngineError::BudgetExhausted)
    }

    pub(crate) fn charge(&mut self, cost_micros: u64) {
        self.cost_micros = self.cost_micros.saturating_add(cost_micros);
    }

    pub(crate) fn post_call_budget_reject(&self, budget: &super::Budget) -> Option<Reject> {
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

    /// The envelope every producer path starts from, before a call is made and
    /// therefore before any effect is known.
    pub(crate) fn metadata(&self) -> Metadata {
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
            raw_rejected: None,
            composed_step: self.composed_step.clone(),
            retry_count: 0,
            cost_micros: 0,
            latency_ms: 0,
            tool_calls: vec![],
        }
    }

    /// Identify a proposal and derive its input hash together. The hash is
    /// taken before the call, which is sound because none of the fields filled
    /// in afterwards by [`with_effects`] participate in the identity.
    pub(crate) fn identified_proposal(
        &self,
        block: BlockType,
        projection: &Projection,
        context: &Context,
        sample_index: Option<usize>,
    ) -> (Metadata, String) {
        identified(
            self.metadata(),
            self.proposal_kind.clone(),
            block,
            projection,
            context,
            &sample_index,
        )
    }

    pub(crate) fn identified_join<T: serde::Serialize>(
        &self,
        projection: &Projection,
        context: &Context,
        variation: &T,
    ) -> (Metadata, String) {
        identified(
            self.metadata(),
            InputKind::Aggregate,
            BlockType::Aggregate,
            projection,
            context,
            variation,
        )
    }

    pub(crate) fn record_failure(
        &mut self,
        parent: ActId,
        input_hash: String,
        block: BlockType,
        reject: Reject,
        metadata: Metadata,
    ) -> Result<(), super::EngineError> {
        // The rejected completion and any pinned tool output ride along in
        // `metadata`, so this envelope can be large; the store takes a share.
        let failed = Arc::new(Actum::failure(
            parent,
            input_hash,
            block,
            reject,
            metadata,
            now_ms(),
        ));
        self.store.append(Arc::clone(&failed))?;
        self.session.record(&failed);
        self.failed += 1;
        Ok(())
    }

    pub(crate) fn control_directive(&self, actum: &Actum) -> ControlDirective {
        match actum.artifact.as_ref().map(Artifact::delegated) {
            Some(Artifact::Evidence(value)) if value.outcome == Outcome::Inconclusive => {
                ControlDirective::Repeat
            }
            Some(Artifact::Critique(value)) if value.severity == Severity::Fatal => self
                .store
                .parent_of(&value.target)
                .map(|parent| ControlDirective::Backtrack(parent.clone()))
                .unwrap_or(ControlDirective::Continue),
            Some(Artifact::Evidence(value)) if value.outcome == Outcome::Fail => self
                .store
                .parent_of(&value.test)
                .map(|parent| ControlDirective::Backtrack(parent.clone()))
                .unwrap_or(ControlDirective::Continue),
            Some(Artifact::Decision(value)) => match &value.route {
                Route::Continue => ControlDirective::Continue,
                Route::GoTo(target) => ControlDirective::GoTo(target.clone()),
                Route::Halt => ControlDirective::Halt,
            },
            _ => ControlDirective::Continue,
        }
    }

    pub(crate) fn backtrack_target(&self, actum: &Actum) -> Option<ActId> {
        match self.control_directive(actum) {
            ControlDirective::Backtrack(target) => Some(target),
            _ => None,
        }
    }
}

/// Fill in what a call actually cost onto an already-identified envelope.
/// These fields are outside the input identity by construction, so writing
/// them here cannot change the actum's input hash.
pub(crate) fn with_effects(
    base: &Metadata,
    raw_rejected: Option<String>,
    retry_count: u64,
    cost_micros: u64,
    latency_ms: u64,
    tool_calls: Vec<ToolCall>,
) -> Metadata {
    into_effects(
        base.clone(),
        raw_rejected,
        retry_count,
        cost_micros,
        latency_ms,
        tool_calls,
    )
}

/// [`with_effects`] for a caller that is done with the envelope. A retry loop
/// reuses its identity across attempts and must borrow; a terminal commit does
/// not, and moving spares it a `Metadata` copy per actum.
pub(crate) fn into_effects(
    base: Metadata,
    raw_rejected: Option<String>,
    retry_count: u64,
    cost_micros: u64,
    latency_ms: u64,
    tool_calls: Vec<ToolCall>,
) -> Metadata {
    Metadata {
        raw_rejected,
        retry_count,
        cost_micros,
        latency_ms,
        tool_calls,
        ..base
    }
}
