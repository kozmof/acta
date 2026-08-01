//! Fan-out and the joins that close it. A fan-out draws replicas at one
//! position, or replays a whole sub-pipeline, and then folds the family into a
//! single `Aggregate` actum.

use crate::proposal::decode_proposal;
use crate::scheduler::{now_ms, with_effects, ControlDirective, ProposeCache, Scheduler};
use crate::{ExecutablePipeline, PipelineNode};
use acta_boundary::{
    aggregate_rank, aggregate_union, aggregate_vote, encode, extend_with_siblings,
    render_trace_budgeted, Sibling, StringPropose,
};
use acta_core::{
    analyze_vote, identified, validate, ActId, Actum, Artifact, BlockType, ComposedStep, Context,
    InputKind, Metadata, ProducerKind, Projection, Reject, Strategy, ToolCall, VoteAnalysis,
};
use acta_store::ActaStore;
use std::sync::Arc;
use std::time::Instant;

/// One drawn replica, held as a share of the actum that was committed for it.
/// A join reads every replica's artifact repeatedly — to classify it, to
/// recompute the join without it, to exhibit it — and never needs to own one,
/// so the family is carried by share rather than by copy.
type Replica = Arc<Actum>;

/// The family as the boundary's join functions want it. Total in practice: a
/// replica is only recorded once its actum has committed successfully.
fn borrowed(siblings: &[Replica]) -> Vec<Sibling<'_>> {
    siblings
        .iter()
        .filter_map(|actum| Some((&actum.id, actum.artifact.as_ref()?)))
        .collect()
}

/// Rank replicas by control value, using draw order only to break ties.
fn ranked<'a>(
    ranker: &dyn crate::RankValue,
    siblings: &'a [Replica],
) -> Vec<(&'a ActId, &'a Artifact, i64)> {
    borrowed(siblings)
        .into_iter()
        .enumerate()
        .map(|(index, (id, artifact))| {
            (id, artifact, ranker.score(artifact) * 1_000 - index as i64)
        })
        .collect()
}

impl<S, P, C> Scheduler<'_, S, P, C>
where
    S: ActaStore,
    P: StringPropose + 'static,
    C: ProposeCache,
{
    /// The committed actum a replica terminated at, as a share. Rejects a
    /// position that carries no artifact, since a family cannot be joined on a
    /// failure.
    fn terminal_replica(&self, tip: &ActId) -> Result<Replica, super::EngineError> {
        self.store
            .share(tip)
            .filter(|actum| actum.artifact.is_some())
            .ok_or_else(|| {
                super::EngineError::System("composed step has no terminal artifact".into())
            })
    }

    /// Deterministic joins over an already-drawn family.
    fn join(
        &self,
        strategy: Strategy,
        siblings: &[Replica],
    ) -> Result<Artifact, super::EngineError> {
        Ok(match strategy {
            Strategy::Vote => aggregate_vote(&borrowed(siblings))?,
            Strategy::Union => aggregate_union(&borrowed(siblings))?,
            Strategy::Rank => aggregate_rank(&ranked(self.ranker.as_ref(), siblings))?,
            Strategy::Synthesize => {
                return Err(super::EngineError::System(
                    "synthesis is a model call, not a deterministic join".into(),
                ))
            }
        })
    }

    /// The context an `Aggregate` is validated against: the trace render for
    /// the position plus the replicas being joined.
    fn aggregate_context(
        &self,
        projection: &Projection,
        parent: &ActId,
        siblings: &[Replica],
    ) -> Result<Context, super::EngineError> {
        let mut context = render_trace_budgeted(
            self.store,
            projection,
            parent,
            BlockType::Aggregate,
            self.producer.render_token_budget(),
        )?;
        extend_with_siblings(&mut context, borrowed(siblings));
        Ok(context)
    }

    /// Ask the producer for a synthesis of the drawn family, retrying while it
    /// fails to return a well-formed `Aggregate` over exactly those siblings.
    async fn synthesize(
        &mut self,
        parent: &ActId,
        projection: &Projection,
        context: &Context,
        siblings: &[Replica],
        max_retries: usize,
        budget: &super::Budget,
    ) -> Result<(Artifact, Metadata), super::EngineError> {
        let expected = siblings
            .iter()
            .map(|actum| actum.id.clone())
            .collect::<Vec<_>>();
        let mut attempt = 0;
        loop {
            self.gate(budget)?;
            let started = Instant::now();
            let (identity, input_hash) =
                self.identified_join(projection, context, &(&expected, attempt));
            let proposal = match self
                .producer
                .propose_with_metadata_timeout(&encode(context), None, self.remaining(budget)?)
                .await
            {
                Ok(proposal) => proposal,
                Err(error) => {
                    let latency = started.elapsed().as_millis() as u64;
                    let (error, effect_cost, effect_tools) = error.into_effects();
                    self.charge(effect_cost);
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        BlockType::Aggregate,
                        Reject {
                            rule: "produce.error".into(),
                            field: "producer".into(),
                            detail: error.to_string(),
                        },
                        with_effects(
                            &identity,
                            None,
                            attempt as u64,
                            effect_cost,
                            latency,
                            effect_tools,
                        ),
                    )?;
                    return Err(error.into());
                }
            };
            let cost = proposal.cost_micros;
            self.charge(cost);
            let latency = started.elapsed().as_millis() as u64;
            let effects = |raw: Option<String>, tool_calls: Vec<ToolCall>| {
                with_effects(&identity, raw, attempt as u64, cost, latency, tool_calls)
            };
            if let Some(reject) = self.post_call_budget_reject(budget) {
                self.record_failure(
                    parent.clone(),
                    input_hash,
                    BlockType::Aggregate,
                    reject,
                    effects(Some(proposal.raw), proposal.tool_calls),
                )?;
                return Err(super::EngineError::BudgetExhausted);
            }
            let decoded = decode_proposal(
                &proposal.raw,
                BlockType::Aggregate,
                context,
                projection,
                self.store,
                parent,
            )
            .and_then(|artifact| {
                let Artifact::Aggregate(value) = &artifact else {
                    unreachable!("decoded as Aggregate")
                };
                if value.strategy != Strategy::Synthesize {
                    return Err(Reject {
                        rule: "aggregate.strategy".into(),
                        field: "strategy".into(),
                        detail: "expected synthesize".into(),
                    });
                }
                if value.siblings != expected {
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
                    return Ok((artifact, effects(None, proposal.tool_calls)));
                }
                Err(reject) => {
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        BlockType::Aggregate,
                        reject.clone(),
                        effects(Some(proposal.raw), proposal.tool_calls),
                    )?;
                    if attempt >= max_retries {
                        return Err(super::EngineError::Reject(reject));
                    }
                    attempt += 1;
                }
            }
        }
    }

    /// Commit the join itself as an actum at `parent`.
    async fn commit_aggregate(
        &mut self,
        parent: ActId,
        projection: &Projection,
        siblings: &[Replica],
        strategy: Strategy,
        aggregate: Artifact,
        metadata: Metadata,
    ) -> Result<(Arc<Actum>, Option<VoteAnalysis>), super::EngineError> {
        let context = self.aggregate_context(projection, &parent, siblings)?;
        validate(
            &aggregate,
            BlockType::Aggregate,
            &context,
            projection,
            self.store,
            &parent,
        )?;
        let analysis = match &aggregate {
            Artifact::Aggregate(value) if strategy == Strategy::Vote => Some(analyze_vote(value)),
            _ => None,
        };
        let variation = (
            strategy,
            siblings.iter().map(|actum| &actum.id).collect::<Vec<_>>(),
        );
        let (metadata, input_hash) = identified(
            metadata,
            InputKind::Aggregate,
            BlockType::Aggregate,
            projection,
            &context,
            &variation,
        );
        let actum = Arc::new(Actum::success(
            parent,
            input_hash,
            aggregate,
            None,
            metadata,
            now_ms(),
        ));
        self.store.append(Arc::clone(&actum))?;
        self.session.record(&actum);
        self.successful += 1;
        Ok((actum, analysis))
    }

    /// Draw `samples` replicas of one block at `parent` and join them.
    pub(crate) async fn fan_out(
        &mut self,
        parent: ActId,
        fan_out: (BlockType, usize, Strategy),
        max_retries: usize,
        budget: &super::Budget,
    ) -> Result<(Arc<Actum>, Option<VoteAnalysis>), super::EngineError> {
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
        let prompt: Arc<str> = encode(&context).into();
        let fanout_started = Instant::now();
        let remaining = self.remaining(budget)?;
        let mut tasks = Vec::with_capacity(samples);
        for sample_index in 0..samples {
            let producer = Arc::clone(&self.producer);
            let prompt = Arc::clone(&prompt);
            tasks.push(tokio::spawn(async move {
                producer
                    .propose_with_metadata_timeout(&prompt, Some(sample_index), remaining)
                    .await
            }));
        }
        let mut outcomes = Vec::with_capacity(samples);
        for (sample_index, task) in tasks.into_iter().enumerate() {
            outcomes.push((sample_index, task.await));
        }
        let mut siblings = Vec::with_capacity(samples);
        // Every draw was issued before any of them returned, so all of them are
        // already paid for. Recording each outcome costs nothing further and
        // keeps the trace a complete account of what happened; the first error
        // is what the caller sees, and no *new* call is made once one is set.
        let mut terminal_error = None;
        for (sample_index, outcome) in outcomes {
            let (identity, input_hash) =
                self.identified_proposal(block, &projection, &context, Some(sample_index));
            let latency = fanout_started.elapsed().as_millis() as u64;
            let proposal = match outcome {
                Ok(Ok(proposal)) => proposal,
                Ok(Err(error)) => {
                    let (error, effect_cost, effect_tools) = error.into_effects();
                    self.charge(effect_cost);
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        block,
                        Reject {
                            rule: "produce.error".into(),
                            field: "producer".into(),
                            detail: error.to_string(),
                        },
                        with_effects(&identity, None, 0, effect_cost, latency, effect_tools),
                    )?;
                    terminal_error = terminal_error.or(Some(super::EngineError::Produce(error)));
                    continue;
                }
                Err(error) => {
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        block,
                        Reject {
                            rule: "produce.join".into(),
                            field: "producer".into(),
                            detail: error.to_string(),
                        },
                        with_effects(&identity, None, 0, 0, latency, vec![]),
                    )?;
                    terminal_error =
                        terminal_error.or(Some(super::EngineError::System(error.to_string())));
                    continue;
                }
            };
            let call_cost = proposal.cost_micros;
            self.charge(call_cost);
            if let Some(reject) = self.post_call_budget_reject(budget) {
                self.record_failure(
                    parent.clone(),
                    input_hash,
                    block,
                    reject,
                    with_effects(
                        &identity,
                        Some(proposal.raw),
                        0,
                        call_cost,
                        latency,
                        proposal.tool_calls,
                    ),
                )?;
                terminal_error = Some(super::EngineError::BudgetExhausted);
                continue;
            }
            match decode_proposal(
                &proposal.raw,
                block,
                &context,
                &projection,
                self.store,
                &parent,
            ) {
                Ok(artifact) => {
                    let actum = Arc::new(Actum::success(
                        parent.clone(),
                        input_hash,
                        artifact,
                        None,
                        with_effects(&identity, None, 0, call_cost, latency, proposal.tool_calls),
                        now_ms(),
                    ));
                    self.store.append(Arc::clone(&actum))?;
                    self.session.record(&actum);
                    self.successful += 1;
                    siblings.push(actum);
                }
                Err(reject) => {
                    self.record_failure(
                        parent.clone(),
                        input_hash,
                        block,
                        reject.clone(),
                        with_effects(
                            &identity,
                            Some(proposal.raw),
                            0,
                            call_cost,
                            latency,
                            proposal.tool_calls,
                        ),
                    )?;
                    // A retry is a new call, so it is skipped once the family is
                    // already doomed.
                    if max_retries == 0 || terminal_error.is_some() {
                        terminal_error =
                            terminal_error.or(Some(super::EngineError::Reject(reject)));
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
                    siblings.push(retry);
                }
            }
        }
        if let Some(error) = terminal_error {
            return Err(error);
        }
        if strategy == Strategy::Vote {
            self.widen_vote(&parent, block, &mut siblings, max_retries, budget)
                .await?;
        }
        let (aggregate, metadata) = if strategy == Strategy::Synthesize {
            let mut synthesis_context = context;
            synthesis_context.move_.block = BlockType::Aggregate;
            synthesis_context.move_.instruction =
                "Synthesize all sibling artifacts into one result.".into();
            synthesis_context.obligations = acta_boundary::obligations(BlockType::Aggregate);
            extend_with_siblings(&mut synthesis_context, borrowed(&siblings));
            self.synthesize(
                &parent,
                &projection,
                &synthesis_context,
                &siblings,
                max_retries,
                budget,
            )
            .await?
        } else {
            (
                self.join(strategy, &siblings)?,
                Metadata {
                    producer: ProducerKind::Engine,
                    ..self.metadata()
                },
            )
        };
        self.commit_aggregate(
            parent,
            &projection,
            &siblings,
            strategy,
            aggregate,
            metadata,
        )
        .await
    }

    /// Keep drawing while the adaptive policy says the vote is too close to
    /// call.
    async fn widen_vote(
        &mut self,
        parent: &ActId,
        block: BlockType,
        siblings: &mut Vec<Replica>,
        max_retries: usize,
        budget: &super::Budget,
    ) -> Result<(), super::EngineError> {
        loop {
            let provisional = aggregate_vote(&borrowed(siblings))?;
            let Artifact::Aggregate(value) = &provisional else {
                unreachable!("aggregate_vote returns an Aggregate")
            };
            let additional = self
                .adaptive
                .additional_samples(&analyze_vote(value), siblings.len());
            if additional == 0 {
                return Ok(());
            }
            let first_index = siblings.len();
            self.prefetch_samples(parent, block, first_index..first_index + additional, budget)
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
                siblings.push(draw);
            }
        }
    }

    /// Replicate a whole sub-pipeline `samples` times and join the terminals.
    pub(crate) async fn fan_out_pipeline(
        &mut self,
        parent: ActId,
        nodes: Vec<PipelineNode>,
        samples: usize,
        strategy: Strategy,
        max_retries: usize,
        budget: &super::Budget,
    ) -> Result<(Arc<Actum>, Option<VoteAnalysis>), super::EngineError> {
        if samples == 0 {
            return Err(super::EngineError::EmptyFanOut);
        }
        let pipeline = ExecutablePipeline::new(nodes, budget.clone(), max_retries)?;
        let flattened = pipeline.flattened_nodes();
        let mut siblings = Vec::with_capacity(samples);
        if flattened
            .iter()
            .all(|node| matches!(node, PipelineNode::Block(_)))
        {
            // A replica family of plain blocks advances in lockstep, so each
            // position's calls can be issued together.
            let length = flattened.len();
            let mut cursors = vec![parent.clone(); samples];
            for (position, node) in flattened.iter().enumerate() {
                let PipelineNode::Block(block) = node else {
                    unreachable!("checked to be plain blocks")
                };
                let variation = |sample_index: usize| {
                    sample_index.saturating_mul(length).saturating_add(position)
                };
                let draws = cursors
                    .iter()
                    .enumerate()
                    .map(|(sample_index, cursor)| (cursor.clone(), *block, variation(sample_index)))
                    .collect::<Vec<_>>();
                self.prefetch_draws(&draws, budget).await?;
                for (sample_index, cursor) in cursors.iter_mut().enumerate() {
                    self.composed_step = Some(ComposedStep {
                        base: parent.clone(),
                        sample_index,
                        position,
                        length,
                    });
                    let actum = self
                        .propose_one(
                            cursor.clone(),
                            *block,
                            Some(variation(sample_index)),
                            0,
                            max_retries,
                            budget,
                        )
                        .await?;
                    *cursor = actum.id.clone();
                }
            }
            self.composed_step = None;
            for cursor in cursors {
                siblings.push(self.terminal_replica(&cursor)?);
            }
        } else {
            for sample_index in 0..samples {
                let run = Box::pin(self.run_composed_step(parent.clone(), sample_index, &pipeline))
                    .await?;
                siblings.push(self.terminal_replica(&run.tip)?);
            }
        }
        self.gate(budget)?;
        let projection = acta_store::replay_checked(self.session, self.store, &parent)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        let context = self.aggregate_context(&projection, &parent, &siblings)?;
        let (aggregate, metadata) = if strategy == Strategy::Synthesize {
            self.synthesize(
                &parent,
                &projection,
                &context,
                &siblings,
                max_retries,
                budget,
            )
            .await?
        } else {
            (
                self.join(strategy, &siblings)?,
                Metadata {
                    producer: ProducerKind::Engine,
                    ..self.metadata()
                },
            )
        };
        self.commit_aggregate(
            parent,
            &projection,
            &siblings,
            strategy,
            aggregate,
            metadata,
        )
        .await
    }

    /// Run one replica of a sub-pipeline, stopping early if a committed actum
    /// transfers control.
    pub async fn run_composed_step(
        &mut self,
        base: ActId,
        sample_index: usize,
        pipeline: &ExecutablePipeline,
    ) -> Result<crate::ComposedRun, super::EngineError> {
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
                        pipeline.max_retries(),
                        pipeline.budget(),
                    )
                    .await
                    .map(|actum| (actum, None)),
                PipelineNode::InjectedBlock { block, raw } => self
                    .inject_one(cursor.clone(), *block, raw, pipeline.budget())
                    .map(|actum| (actum, None)),
                PipelineNode::FanOut {
                    block,
                    samples,
                    strategy,
                } => {
                    self.fan_out(
                        cursor.clone(),
                        (*block, *samples, *strategy),
                        pipeline.max_retries(),
                        pipeline.budget(),
                    )
                    .await
                }
                PipelineNode::FanOutPipeline {
                    nodes,
                    samples,
                    strategy,
                } => {
                    Box::pin(self.fan_out_pipeline(
                        cursor.clone(),
                        nodes.clone(),
                        *samples,
                        *strategy,
                        pipeline.max_retries(),
                        pipeline.budget(),
                    ))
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
        Ok(crate::ComposedRun {
            base,
            tip: cursor,
            acta,
            result: terminal,
        })
    }
}
