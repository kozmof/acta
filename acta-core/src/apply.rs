use crate::*;

pub fn apply(projection: &Projection, id: &ActId, artifact: &Artifact) -> Projection {
    let mut p = projection.clone();
    let mut advance_pipeline = true;
    match artifact {
        Artifact::Thought(_) => {}
        Artifact::Hypothesis(_) => {
            p.active.hypotheses.insert(id.clone(), artifact.clone());
        }
        Artifact::Claim(_) => {
            p.active.claims.insert(id.clone(), artifact.clone());
        }
        Artifact::Assumption(_) => {
            p.active.assumptions.insert(id.clone(), artifact.clone());
        }
        Artifact::Critique(x) => match x.severity {
            Severity::Weakening => {
                p.closed.contested.insert(x.target.clone());
            }
            Severity::Fatal => close_refuted(&mut p, &x.target),
        },
        Artifact::CounterExample(x) => close_refuted(&mut p, &x.target),
        Artifact::Test(x) => {
            p.pending_tests.insert(id.clone(), x.target.clone());
        }
        Artifact::Evidence(x) => {
            p.active.evidence.insert(id.clone(), artifact.clone());
            match x.outcome {
                Outcome::Pass => {
                    p.pending_tests.remove(&x.test);
                    p.passed_tests.insert(x.test.clone());
                }
                Outcome::Fail => {
                    p.pending_tests.remove(&x.test);
                    p.closed.failed_tests.insert(x.test.clone());
                }
                Outcome::Inconclusive => {
                    p.inconclusive_tests.insert(x.test.clone());
                    advance_pipeline = false;
                }
            }
        }
        Artifact::Decision(x) => {
            p.active.decisions.insert(id.clone(), artifact.clone());
            for target in &x.resolves {
                remove_commitment(&mut p, target);
                p.closed.resolved.insert(target.clone());
                p.closed.contested.remove(target);
            }
            p.control.route = Some(x.route.clone());
            if matches!(x.route, Route::GoTo(_)) {
                let count = p
                    .control
                    .iteration_counters
                    .get("goto")
                    .copied()
                    .unwrap_or(0)
                    + 1;
                p.control.iteration_counters.insert("goto".into(), count);
            }
        }
        Artifact::Aggregate(x) => {
            p = apply(&p, id, &x.result);
            advance_pipeline = p.control.pipeline_position != projection.control.pipeline_position;
            p.control.pipeline_position = projection.control.pipeline_position;
            p.aggregations.insert(id.clone(), artifact.clone());
        }
        Artifact::Output(x) => {
            p.outputs.insert(id.clone(), x.deliverable.clone());
            p.completable = true;
        }
    }
    if advance_pipeline {
        p.control.pipeline_position += 1;
    }
    p
}

pub fn apply_actum(projection: &Projection, actum: &Actum) -> Projection {
    let Some(artifact) = &actum.artifact else {
        // Failed executions are outside the Artifact sum and skipped by the fold.
        return projection.clone();
    };
    let mut p = apply(projection, &actum.id, artifact);
    if let Some(old) = &actum.supersedes {
        remove_artifact(&mut p, old);
        p.closed.superseded.insert(old.clone());
    }
    p
}
fn remove_artifact(p: &mut Projection, id: &ActId) {
    remove_commitment(p, id);
    p.active.evidence.remove(id);
    p.active.decisions.remove(id);
    p.pending_tests.remove(id);
    p.passed_tests.remove(id);
    p.inconclusive_tests.remove(id);
    p.closed.failed_tests.remove(id);
    p.aggregations.remove(id);
    p.outputs.remove(id);
    if p.outputs.is_empty() {
        p.completable = false;
    }
    p.closed.contested.remove(id);
    p.closed.refuted.remove(id);
    p.closed.resolved.remove(id);
}

fn remove_commitment(p: &mut Projection, id: &ActId) {
    p.active.claims.remove(id);
    p.active.assumptions.remove(id);
    p.active.hypotheses.remove(id);
}
fn close_refuted(p: &mut Projection, id: &ActId) {
    remove_commitment(p, id);
    p.closed.contested.remove(id);
    p.closed.refuted.insert(id.clone());
}
