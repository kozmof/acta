//! Visibility ablation: remove one actum from an addressed path and re-propose
//! every later stochastic actum whose reconstructed context saw it. The
//! original path stays immutable; results are written to a new branch.

use crate::scheduler::{ProposeCache, Scheduler};
use crate::VisibilityAblationRun;
use acta_boundary::StringPropose;
use acta_core::{
    identified, parent_path, structural_cone, ActId, Actum, Artifact, BlockType, InputKind,
    Metadata, ProducerKind,
};
use acta_store::ActaStore;
use std::collections::BTreeMap;
use std::sync::Arc;

impl<S, P, C> Scheduler<'_, S, P, C>
where
    S: ActaStore,
    P: StringPropose + 'static,
    C: ProposeCache,
{
    /// Whether the recorded producer of `source` is the one now configured.
    /// Re-proposing with a different model would answer a different question,
    /// so the run refuses rather than silently substituting.
    fn producer_matches(&self, source: &Actum) -> bool {
        let identity = self.producer.producer_identity();
        let sampling = self.producer.sampling_parameters();
        let same = |actum: &Actum| {
            actum.metadata.producer == self.producer.producer_kind()
                && actum.metadata.model.as_deref() == Some(identity.as_str())
                && actum.metadata.sampling.as_deref() == Some(sampling.as_str())
        };
        match &source.artifact {
            // An aggregate is deterministic; what must be reproducible is the
            // replica family underneath it.
            Some(Artifact::Aggregate(aggregate)) => aggregate
                .siblings
                .iter()
                .all(|id| self.store.get(id).is_some_and(same)),
            _ => same(source),
        }
    }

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
        let all = self.session.acta.iter().cloned().collect::<Vec<_>>();
        let invalidated = crate::visibility_cone(self.store, self.session.root(), &all, target)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        let structurally_invalidated = structural_cone(self.store, &all, target);
        let path = parent_path(self.store, original_tip)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        if !path.iter().any(|actum| actum.id == *target) {
            return Err(super::EngineError::System(format!(
                "ablation target {target} is not on the addressed path"
            )));
        }
        let base = self
            .store
            .get(target)
            .ok_or_else(|| super::EngineError::System(format!("unknown ablation target {target}")))?
            .parent
            .clone();
        // Shares, not copies: the loop below appends through `&mut self`, so
        // the read borrow of the store has to be released first. Deep-copying
        // every artifact on the suffix was the price of doing that.
        let suffix = path
            .into_iter()
            .skip_while(|actum| actum.id != *target)
            .skip(1)
            .map(|actum| self.store.share_required(&actum.id))
            .collect::<Result<Vec<_>, _>>()?;
        self.session.branch(new_branch, base.clone())?;
        let mut cursor = base.clone();
        let mut reproposed = Vec::new();
        let mut recommitted = Vec::new();
        let mut remapped = BTreeMap::new();
        for source in suffix {
            // The structural reference cone is removed for every producer.
            // Re-proposal applies only to the additional visibility-only cone;
            // otherwise a move that still named an omitted ancestor would fail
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
                ProducerKind::Engine => source.block_type() == BlockType::Aggregate,
                _ => true,
            };
            let actum = if invalidated.contains(&source.id) && stochastic {
                self.repropose(&source, &cursor, budget, max_retries)
                    .await?
            } else {
                self.replay(&source, &cursor, &remapped)?
            };
            if invalidated.contains(&source.id) && stochastic {
                reproposed.push(actum.id.clone());
            } else {
                recommitted.push(actum.id.clone());
            }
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

    /// Draw the position again from the configured producer.
    async fn repropose(
        &mut self,
        source: &Actum,
        cursor: &ActId,
        budget: &super::Budget,
        max_retries: usize,
    ) -> Result<Arc<Actum>, super::EngineError> {
        if !self.producer_matches(source) {
            return Err(super::EngineError::ProducerUnavailable(format!(
                "actum {} requires {:?} model={:?} sampling={:?}; configured producer is {:?} model={} sampling={}",
                source.id,
                source.metadata.producer,
                source.metadata.model,
                source.metadata.sampling,
                self.producer.producer_kind(),
                self.producer.producer_identity(),
                self.producer.sampling_parameters(),
            )));
        }
        let block = source.block_type();
        let previous_kind = self.proposal_kind.clone();
        self.proposal_kind = InputKind::VisibilityReplay;
        let result = if block == BlockType::Aggregate {
            let Some(Artifact::Aggregate(aggregate)) = source.artifact.as_ref() else {
                return Err(super::EngineError::System(format!(
                    "aggregate {} has no payload",
                    source.id
                )));
            };
            let fan_out = (
                aggregate.result.block(),
                aggregate.siblings.len(),
                aggregate.strategy,
            );
            Ok(self
                .fan_out(cursor.clone(), fan_out, max_retries, budget)
                .await?
                .0)
        } else {
            self.propose_one(cursor.clone(), block, None, 0, max_retries, budget)
                .await
        };
        self.proposal_kind = previous_kind;
        result
    }

    /// Recommit a deterministic artifact on the new branch, rewriting the
    /// references that earlier recommits renamed.
    fn replay(
        &mut self,
        source: &Actum,
        cursor: &ActId,
        remapped: &BTreeMap<ActId, ActId>,
    ) -> Result<Arc<Actum>, super::EngineError> {
        let original = source.artifact.as_ref().ok_or_else(|| {
            super::EngineError::System(format!("path actum {} has no artifact", source.id))
        })?;
        let projection = acta_store::replay_checked(self.session, self.store, cursor)
            .map_err(|error| super::EngineError::System(error.to_string()))?;
        let artifact = original.remap_references(remapped);
        let context = acta_boundary::render_trace_budgeted(
            self.store,
            &projection,
            cursor,
            artifact.block(),
            0,
        )?;
        let (metadata, input_hash) = identified(
            Metadata {
                producer: ProducerKind::Engine,
                model: Some("acta-engine::visibility-ablation-replay".into()),
                ..Metadata::default()
            },
            InputKind::VisibilityReplay,
            artifact.block(),
            &projection,
            &context,
            &("visibility-replay", &source.id),
        );
        let replayed = Arc::new(Actum::success(
            cursor.clone(),
            input_hash,
            artifact,
            None,
            metadata,
            source.timestamp_ms,
        ));
        self.store.append(Arc::clone(&replayed))?;
        self.session.record(&replayed);
        self.successful += 1;
        Ok(replayed)
    }
}
