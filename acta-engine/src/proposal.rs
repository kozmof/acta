//! Producing one actum at one position: the model call, its retries, the
//! deterministic injection that skips it, and the prefetch that overlaps
//! independent calls.

use crate::scheduler::{
    into_effects, now_ms, with_effects, PrefetchedOutcome, PrefetchedProposal, ProposeCache,
    Scheduler,
};
use acta_boundary::{encode, human_artifact, render_trace_budgeted, StringPropose};
use acta_core::{
    decode_and_validate, identified, ActId, Actum, Artifact, BlockType, Context, InputKind,
    Metadata, ProducerKind, Projection, Reject, ValidationView,
};
use acta_store::ActaStore;
use std::sync::Arc;
use std::time::Instant;

/// A draw already handed to the producer: where to file it, when it started,
/// and the task that will carry it back.
type InFlightDraw = (
    String,
    Instant,
    tokio::task::JoinHandle<Result<acta_boundary::StringProposal, acta_boundary::ProduceError>>,
);

impl<S, P, C> Scheduler<'_, S, P, C>
where
    S: ActaStore,
    P: StringPropose + 'static,
    C: ProposeCache,
{
    /// Decode, validate, and commit one proposal for `block`, retrying while
    /// the producer keeps violating the contract. Every rejected draw is
    /// recorded as a failure actum before the next attempt.
    pub(crate) async fn propose_one(
        &mut self,
        parent: ActId,
        block: BlockType,
        sample_index: Option<usize>,
        initial_retry_count: usize,
        max_retries: usize,
        budget: &super::Budget,
    ) -> Result<Arc<Actum>, super::EngineError> {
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
            let (identity, input_hash) =
                self.identified_proposal(block, &projection, &context, sample_index);
            // Only unsampled draws are memoizable: a fan-out replica is drawn
            // precisely because a fresh sample is the point.
            let memoizable = sample_index.is_none();
            // A prefetched draw has already been made and charged when it
            // completed, so re-gating it would reject work that is already paid for.
            // This applies to sampled draws too: parking a result and
            // then calling the producer again for the same input hash would
            // bill the same draw twice.
            let has_prefetched = self.prefetched.contains_key(&input_hash);
            if !has_prefetched {
                self.gate(budget)?;
            }
            let call_started = Instant::now();
            let mut call_cost = 0;
            let mut invoked = false;
            let mut already_charged = false;
            let mut prefetched_latency = None;
            let mut prefetched_error_effects = None;

            let cached = if memoizable {
                self.cache.get(&input_hash).await
            } else {
                None
            };
            let proposal = match cached {
                Some(hit) => hit,
                None => {
                    invoked = true;
                    let outcome = match self.prefetched.remove(&input_hash) {
                        Some(prefetched) => {
                            prefetched_latency = Some(prefetched.latency_ms);
                            already_charged = true;
                            match prefetched.outcome {
                                PrefetchedOutcome::Success(proposal) => Ok(proposal),
                                PrefetchedOutcome::Failure {
                                    error,
                                    cost_micros,
                                    tool_calls,
                                } => {
                                    prefetched_error_effects = Some((cost_micros, tool_calls));
                                    Err(error)
                                }
                            }
                        }
                        None => {
                            let remaining = self.remaining(budget)?;
                            self.producer
                                .propose_with_metadata_timeout(&prompt, sample_index, remaining)
                                .await
                        }
                    };
                    match outcome {
                        Ok(proposal) => Arc::new(proposal),
                        Err(error) => {
                            let timed_out = matches!(error, acta_boundary::ProduceError::Timeout);
                            let latency = prefetched_latency
                                .unwrap_or_else(|| call_started.elapsed().as_millis() as u64);
                            let (error, effect_cost, effect_tools) =
                                if let Some((cost, tools)) = prefetched_error_effects.take() {
                                    (error, cost, tools)
                                } else {
                                    error.into_effects()
                                };
                            if !already_charged {
                                self.charge(effect_cost);
                            }
                            let reject = Reject {
                                rule: if timed_out {
                                    "budget.exhausted".into()
                                } else {
                                    "produce.error".into()
                                },
                                field: if timed_out {
                                    "budget".into()
                                } else {
                                    "producer".into()
                                },
                                detail: if timed_out {
                                    "wall-clock limit exceeded".into()
                                } else {
                                    error.to_string()
                                },
                            };
                            self.record_failure(
                                parent.clone(),
                                input_hash,
                                block,
                                reject,
                                with_effects(
                                    &identity,
                                    None,
                                    attempts as u64,
                                    effect_cost,
                                    latency,
                                    effect_tools,
                                ),
                            )?;
                            return if timed_out {
                                Err(super::EngineError::BudgetExhausted)
                            } else {
                                Err(error.into())
                            };
                        }
                    }
                }
            };
            let call_latency =
                prefetched_latency.unwrap_or_else(|| call_started.elapsed().as_millis() as u64);
            if invoked {
                call_cost = proposal.cost_micros;
                if !already_charged {
                    self.charge(call_cost);
                }
                if let Some(reject) = self.post_call_budget_reject(budget) {
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        block,
                        reject,
                        with_effects(
                            &identity,
                            Some(proposal.raw.clone()),
                            attempts as u64,
                            call_cost,
                            call_latency,
                            proposal.tool_calls.clone(),
                        ),
                    )?;
                    return Err(super::EngineError::BudgetExhausted);
                }
            }
            let decoded = decode_proposal(
                &proposal.raw,
                block,
                &context,
                &projection,
                self.store,
                &parent,
            );
            match decoded {
                Ok(artifact) => {
                    if memoizable {
                        self.cache
                            .put(input_hash.clone(), Arc::clone(&proposal))
                            .await;
                    }
                    let actum = Arc::new(Actum::success(
                        parent,
                        input_hash,
                        artifact,
                        None,
                        // Terminal: the identity is not needed for another
                        // attempt, so it is moved rather than copied.
                        into_effects(
                            identity,
                            None,
                            attempts as u64,
                            call_cost,
                            call_latency,
                            proposal.tool_calls.clone(),
                        ),
                        now_ms(),
                    ));
                    self.store.append(Arc::clone(&actum))?;
                    self.session.record(&actum);
                    self.successful += 1;
                    return Ok(actum);
                }
                Err(reject) => {
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        block,
                        reject.clone(),
                        with_effects(
                            &identity,
                            Some(proposal.raw.clone()),
                            attempts as u64,
                            call_cost,
                            call_latency,
                            proposal.tool_calls.clone(),
                        ),
                    )?;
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
    pub(crate) fn inject_one(
        &mut self,
        parent: ActId,
        block: BlockType,
        raw: &str,
        budget: &super::Budget,
    ) -> Result<Arc<Actum>, super::EngineError> {
        self.gate(budget)?;
        let projection = acta_store::replay_checked(self.session, self.store, &parent)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        let context = render_trace_budgeted(self.store, &projection, &parent, block, 0)?;
        let (metadata, input_hash) = identified(
            Metadata {
                producer: ProducerKind::Injected,
                model: None,
                sampling: None,
                composed_step: self.composed_step.clone(),
                ..Metadata::default()
            },
            InputKind::Injected,
            block,
            &projection,
            &context,
            &raw,
        );
        match human_artifact(raw, block, &context, &projection, self.store, &parent) {
            Ok((artifact, _)) => {
                let actum = Arc::new(Actum::success(
                    parent,
                    input_hash,
                    artifact,
                    None,
                    metadata,
                    now_ms(),
                ));
                self.store.append(Arc::clone(&actum))?;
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

    /// Issue independent graph-layer calls concurrently and park the results.
    /// `propose_one` picks them up by input hash. Effects are charged when the
    /// calls complete, including results that later control flow never consumes.
    pub(crate) async fn prefetch_graph_blocks(
        &mut self,
        items: &[(ActId, BlockType)],
        budget: &super::Budget,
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
            let (_, input_hash) = self.identified_proposal(*block, &projection, &context, None);
            if self.cache.get(&input_hash).await.is_some() {
                continue;
            }
            let producer = Arc::clone(&self.producer);
            let prompt = encode(&context);
            let remaining = self.remaining(budget)?;
            let started = Instant::now();
            tasks.push((
                input_hash,
                started,
                tokio::spawn(async move {
                    producer
                        .propose_with_metadata_timeout(&prompt, None, remaining)
                        .await
                }),
            ));
        }
        self.collect_prefetched(tasks).await
    }

    pub(crate) async fn prefetch_samples(
        &mut self,
        parent: &ActId,
        block: BlockType,
        sample_indices: impl IntoIterator<Item = usize>,
        budget: &super::Budget,
    ) -> Result<(), super::EngineError> {
        let draws = sample_indices
            .into_iter()
            .map(|sample_index| (parent.clone(), block, sample_index))
            .collect::<Vec<_>>();
        self.prefetch_draws(&draws, budget).await
    }

    /// Issue a batch of sampled draws concurrently, each at its own parent.
    /// Every task is spawned before any is awaited, so a replica family at one
    /// pipeline position overlaps instead of running in series.
    pub(crate) async fn prefetch_draws(
        &mut self,
        draws: &[(ActId, BlockType, usize)],
        budget: &super::Budget,
    ) -> Result<(), super::EngineError> {
        let mut tasks = Vec::with_capacity(draws.len());
        for (parent, block, sample_index) in draws {
            let projection = acta_store::replay_checked(self.session, self.store, parent)
                .map_err(|error| super::EngineError::System(error.to_string()))?;
            let context = render_trace_budgeted(
                self.store,
                &projection,
                parent,
                *block,
                self.producer.render_token_budget(),
            )?;
            let (_, input_hash) =
                self.identified_proposal(*block, &projection, &context, Some(*sample_index));
            let producer = Arc::clone(&self.producer);
            let prompt = encode(&context);
            let sample_index = *sample_index;
            let remaining = self.remaining(budget)?;
            let started = Instant::now();
            tasks.push((
                input_hash,
                started,
                tokio::spawn(async move {
                    producer
                        .propose_with_metadata_timeout(&prompt, Some(sample_index), remaining)
                        .await
                }),
            ));
        }
        self.collect_prefetched(tasks).await
    }

    async fn collect_prefetched(
        &mut self,
        tasks: Vec<InFlightDraw>,
    ) -> Result<(), super::EngineError> {
        let mut first_join_error = None;
        for (input_hash, started, task) in tasks {
            let outcome = match task.await {
                Ok(Ok(proposal)) => {
                    self.charge(proposal.cost_micros);
                    PrefetchedOutcome::Success(proposal)
                }
                Ok(Err(error)) => {
                    let (error, cost_micros, tool_calls) = error.into_effects();
                    self.charge(cost_micros);
                    PrefetchedOutcome::Failure {
                        error,
                        cost_micros,
                        tool_calls,
                    }
                }
                Err(error) => {
                    first_join_error.get_or_insert_with(|| error.to_string());
                    continue;
                }
            };
            self.prefetched.insert(
                input_hash,
                PrefetchedProposal {
                    outcome,
                    latency_ms: started.elapsed().as_millis() as u64,
                },
            );
        }
        match first_join_error {
            Some(error) => Err(super::EngineError::System(error)),
            None => Ok(()),
        }
    }
}

/// Parse, decode, and validate one raw completion. Shared by every producer
/// path so a proposal, a fan-out draw, and a synthesis join all reject the
/// same strings for the same reasons — and delegating to the kernel keeps
/// those reasons identical to a human injection's and a store re-validation's.
pub(crate) fn decode_proposal<V: ValidationView>(
    raw: &str,
    block: BlockType,
    context: &Context,
    projection: &Projection,
    view: &V,
    parent: &ActId,
) -> Result<Artifact, Reject> {
    decode_and_validate(raw, block, context, projection, view, parent)
}
