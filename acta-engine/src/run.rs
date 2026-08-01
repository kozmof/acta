//! Executing pipelines: the linear run whose program counter lives in the
//! projection, the layered graph run, and the frontier sweep.

use crate::scheduler::{ControlDirective, ProposeCache, Scheduler};
use crate::{ExecutablePipeline, GraphRunReport, PipelineGraph, PipelineNode, RunReport};
use acta_boundary::StringPropose;
use acta_core::{ActId, Actum, Artifact, Projection, Route, VoteAnalysis};
use acta_store::ActaStore;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Why a graph run stopped before its last layer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StopReason {
    /// A Decision routed to `Halt`.
    Halted,
    /// A node moved its branch cursor backwards, so the tips later layers
    /// would extend no longer describe the reasoning they were planned against.
    Rerouted,
}

impl<S, P, C> Scheduler<'_, S, P, C>
where
    S: ActaStore,
    P: StringPropose + 'static,
    C: ProposeCache,
{
    /// Run `pipeline` on `branch`. The next node is read from the projection's
    /// pipeline position, so a backtrack or a `GoTo` rewinds the program
    /// counter for free.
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
                    actum.artifact.as_ref().and_then(Artifact::route),
                    Some(Route::GoTo(_))
                )
            })
            .count() as u64;
        loop {
            let projection = acta_store::replay_checked(self.session, self.store, &cursor)
                .map_err(|error| super::EngineError::System(error.to_string()))?;
            let Some(node) = nodes.get(projection.control.pipeline_position) else {
                break;
            };
            self.gate(pipeline.budget())?;
            let (actum, analysis) = self
                .execute_node(
                    cursor.clone(),
                    node,
                    pipeline.budget(),
                    pipeline.max_retries(),
                )
                .await?;
            analyses.extend(analysis);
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
            match actum.artifact.as_ref().and_then(Artifact::route) {
                Some(Route::Halt) => {
                    halted = true;
                    break;
                }
                Some(Route::GoTo(target)) => {
                    goto_iterations += 1;
                    if goto_iterations > pipeline.budget().goto_iterations() {
                        return Err(super::EngineError::BudgetExhausted);
                    }
                    let target = target.clone();
                    acta_store::move_branch_cursor(
                        self.session,
                        &branch,
                        &actum.id,
                        target.clone(),
                    )?;
                    cursor = target;
                }
                _ => {}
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

    /// Execute one pipeline node at `parent`, whatever its shape.
    async fn execute_node(
        &mut self,
        parent: ActId,
        node: &PipelineNode,
        budget: &super::Budget,
        max_retries: usize,
    ) -> Result<(Arc<Actum>, Option<VoteAnalysis>), super::EngineError> {
        Ok(match node {
            PipelineNode::Block(block) => (
                self.propose_one(parent, *block, None, 0, max_retries, budget)
                    .await?,
                None,
            ),
            PipelineNode::InjectedBlock { block, raw } => {
                (self.inject_one(parent, *block, raw, budget)?, None)
            }
            PipelineNode::FanOut {
                block,
                samples,
                strategy,
            } => {
                self.fan_out(parent, (*block, *samples, *strategy), max_retries, budget)
                    .await?
            }
            PipelineNode::FanOutPipeline {
                nodes,
                samples,
                strategy,
            } => {
                self.fan_out_pipeline(
                    parent,
                    nodes.clone(),
                    *samples,
                    *strategy,
                    max_retries,
                    budget,
                )
                .await?
            }
            PipelineNode::SubPipeline(nodes) => {
                let pipeline = ExecutablePipeline::new(nodes.clone(), budget.clone(), max_retries)?;
                let composed = self.run_composed_step(parent, 0, &pipeline).await?;
                let actum = self.store.share(&composed.tip).ok_or_else(|| {
                    super::EngineError::System("composed graph tip is missing".into())
                })?;
                (actum, None)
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
        graph.validate_contracts()?;
        self.initialize_accounting();
        let base = self
            .session
            .branches
            .get(branch_prefix)
            .cloned()
            .ok_or_else(|| super::EngineError::UnknownBranch(branch_prefix.to_owned()))?;
        let mut tips = BTreeMap::<String, ActId>::new();
        // Why the graph stopped, kept distinct from *whether* it stopped. Both
        // reasons end the run — a rerouted node has moved its branch cursor
        // backwards, so a later layer extending that tip would be reasoning
        // from a position the trace has already reconsidered — but calling a
        // reroute a halt made the code claim something that was not true.
        let mut stopped: Option<StopReason> = None;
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
            self.prefetch_graph_blocks(&prefetch, budget).await?;

            let mut layer_error = None;
            for (graph_node, parent) in prepared {
                let branch = format!("{branch_prefix}-{}", graph_node.id);
                self.session.branch(&branch, parent.clone())?;
                let mut next_parent = parent;
                let outcome = loop {
                    let actum = match self
                        .execute_node(next_parent.clone(), &graph_node.node, budget, max_retries)
                        .await
                    {
                        Ok((actum, _)) => actum,
                        Err(error) => break Err(error),
                    };
                    acta_store::advance_branch(self.session, &branch, &actum);
                    // Control transfer ends this node; it does not end the run.
                    // Later layers still depend on this node's tip, so only an
                    // explicit Halt stops the graph.
                    let target = match self.control_directive(&actum) {
                        ControlDirective::Continue => break Ok(actum.id.clone()),
                        ControlDirective::Halt => {
                            stopped = Some(StopReason::Halted);
                            break Ok(actum.id.clone());
                        }
                        ControlDirective::Repeat => {
                            next_parent = actum.id.clone();
                            if let Err(error) = self.gate(budget) {
                                break Err(error);
                            }
                            continue;
                        }
                        ControlDirective::Backtrack(target) => target,
                        ControlDirective::GoTo(target) => {
                            goto_iterations += 1;
                            if goto_iterations > budget.goto_iterations {
                                break Err(super::EngineError::BudgetExhausted);
                            }
                            target
                        }
                    };
                    if let Err(error) = acta_store::move_branch_cursor(
                        self.session,
                        &branch,
                        &actum.id,
                        target.clone(),
                    ) {
                        break Err(error.into());
                    }
                    stopped = Some(StopReason::Rerouted);
                    break Ok(target);
                };
                match outcome {
                    Ok(tip) => {
                        tips.insert(graph_node.id.clone(), tip);
                    }
                    Err(error) => layer_error = layer_error.or(Some(error)),
                }
            }
            if let Some(error) = layer_error {
                return Err(error);
            }
            if stopped.is_some() {
                break;
            }
        }
        Ok(GraphRunReport { branches: tips })
    }

    /// Extend the best-scoring frontier positions, widest first.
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
