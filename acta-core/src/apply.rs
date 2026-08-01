use crate::*;

pub fn apply(projection: &Projection, id: &ActId, artifact: &Artifact) -> Projection {
    let mut p = projection.clone();
    let mut advance_pipeline = true;
    match artifact {
        Artifact::Thought(_) => {}
        Artifact::Hypothesis(_) => {
            p.active
                .get_mut()
                .hypotheses
                .insert(id.clone(), artifact.clone());
        }
        Artifact::Claim(_) => {
            p.active
                .get_mut()
                .claims
                .insert(id.clone(), artifact.clone());
        }
        Artifact::Assumption(_) => {
            p.active
                .get_mut()
                .assumptions
                .insert(id.clone(), artifact.clone());
        }
        Artifact::Critique(x) => match x.severity {
            Severity::Weakening => {
                p.closed.get_mut().contested.insert(x.target.clone());
            }
            Severity::Fatal => close_refuted(&mut p, &x.target),
        },
        Artifact::CounterExample(x) => close_refuted(&mut p, &x.target),
        Artifact::Test(x) => {
            p.pending_tests
                .get_mut()
                .insert(id.clone(), x.target.clone());
        }
        Artifact::Evidence(x) => {
            p.active
                .get_mut()
                .evidence
                .insert(id.clone(), artifact.clone());
            match x.outcome {
                Outcome::Pass => {
                    p.pending_tests.get_mut().remove(&x.test);
                    p.inconclusive_tests.get_mut().remove(&x.test);
                    p.passed_tests.get_mut().insert(x.test.clone());
                }
                Outcome::Fail => {
                    p.pending_tests.get_mut().remove(&x.test);
                    p.inconclusive_tests.get_mut().remove(&x.test);
                    p.closed.get_mut().failed_tests.insert(x.test.clone());
                }
                Outcome::Inconclusive => {
                    p.inconclusive_tests.get_mut().insert(x.test.clone());
                    advance_pipeline = false;
                }
            }
        }
        Artifact::Decision(x) => {
            p.active
                .get_mut()
                .decisions
                .insert(id.clone(), artifact.clone());
            for target in &x.resolves {
                remove_commitment(&mut p, target);
                p.closed.get_mut().resolved.insert(target.clone());
                p.closed.get_mut().contested.remove(target);
            }
            p.control.get_mut().route = Some(x.route.clone());
            if matches!(x.route, Route::GoTo(_)) {
                let count = p
                    .control
                    .iteration_counters
                    .get("goto")
                    .copied()
                    .unwrap_or(0)
                    + 1;
                p.control
                    .get_mut()
                    .iteration_counters
                    .insert("goto".into(), count);
            }
        }
        Artifact::Aggregate(x) => {
            p = apply(&p, id, &x.result);
            // Read through `Deref`: taking `&mut` to inspect a field is what
            // `ReadOnly` exists to prevent.
            advance_pipeline =
                p.control.pipeline_position != projection.control.pipeline_position;
            p.control.get_mut().pipeline_position = projection.control.pipeline_position;
            p.aggregations
                .get_mut()
                .insert(id.clone(), artifact.clone());
        }
        Artifact::Output(x) => {
            p.outputs
                .get_mut()
                .insert(id.clone(), x.deliverable.clone());
            p.completable = true;
        }
    }
    if advance_pipeline {
        p.control.get_mut().pipeline_position += 1;
    }
    p
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("superseding actum {0} requires normalized refolding")]
pub struct IncrementalApplyError(pub ActId);

pub fn apply_actum(
    projection: &Projection,
    actum: &Actum,
) -> Result<Projection, IncrementalApplyError> {
    if actum.supersedes.is_some() {
        return Err(IncrementalApplyError(actum.id.clone()));
    }
    Ok(apply_effective_actum(projection, actum))
}

#[doc(hidden)]
pub fn apply_effective_actum(projection: &Projection, actum: &Actum) -> Projection {
    let Some(artifact) = &actum.artifact else {
        // Failed executions are outside the Artifact sum and skipped by the fold.
        return projection.clone();
    };
    let mut p = apply(projection, &actum.id, artifact);
    // `project` omits a superseded ancestor before folding this replacement.
    // Keep the marker here because it is an effect of the replacement envelope.
    if let Some(old) = &actum.supersedes {
        remove_artifact(&mut p, old);
        p.closed.get_mut().superseded.insert(old.clone());
    }
    p
}

/// Record every envelope omitted by effective-trace normalization. This is
/// separate from artifact application because a superseding actum may itself
/// be superseded and therefore never reach `apply_effective_actum`.
#[doc(hidden)]
pub fn mark_superseded(
    projection: &Projection,
    superseded: impl IntoIterator<Item = ActId>,
) -> Projection {
    let mut p = projection.clone();
    p.closed.get_mut().superseded.extend(superseded);
    p
}

fn remove_artifact(p: &mut Projection, id: &ActId) {
    remove_commitment(p, id);
    p.active.get_mut().evidence.remove(id);
    p.active.get_mut().decisions.remove(id);
    p.pending_tests.get_mut().remove(id);
    p.passed_tests.get_mut().remove(id);
    p.inconclusive_tests.get_mut().remove(id);
    p.closed.get_mut().failed_tests.remove(id);
    p.aggregations.get_mut().remove(id);
    p.outputs.get_mut().remove(id);
    if p.outputs.get_mut().is_empty() {
        p.completable = false;
    }
    p.closed.get_mut().contested.remove(id);
    p.closed.get_mut().refuted.remove(id);
    p.closed.get_mut().resolved.remove(id);
}

fn remove_commitment(p: &mut Projection, id: &ActId) {
    p.active.get_mut().claims.remove(id);
    p.active.get_mut().assumptions.remove(id);
    p.active.get_mut().hypotheses.remove(id);
}
fn close_refuted(p: &mut Projection, id: &ActId) {
    remove_commitment(p, id);
    p.closed.get_mut().contested.remove(id);
    p.closed.get_mut().refuted.insert(id.clone());
}
