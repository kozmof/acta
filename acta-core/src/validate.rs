use crate::*;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[error("{rule} at {field}: {detail}")]
pub struct Reject {
    pub rule: String,
    pub field: String,
    pub detail: String,
}
impl Reject {
    fn new(rule: &str, field: &str, detail: impl Into<String>) -> Self {
        Self {
            rule: rule.into(),
            field: field.into(),
            detail: detail.into(),
        }
    }
}
pub trait ValidationView {
    fn block_of(&self, id: &ActId) -> Option<BlockType>;
    fn parent_of(&self, id: &ActId) -> Option<ActId>;
    fn composed_step_of(&self, _id: &ActId) -> Option<ComposedStep> {
        None
    }
}
fn present(field: &str, value: &str) -> Result<(), Reject> {
    if value.trim().is_empty() {
        Err(Reject::new("content.presence", field, "must be non-empty"))
    } else {
        Ok(())
    }
}
fn allowed_refs(artifact: &Artifact, ctx: &Context) -> Result<(), Reject> {
    let shown: BTreeSet<_> = ctx.material.iter().map(|e| e.id.clone()).collect();
    for id in artifact.references() {
        if !shown.contains(&id) {
            return Err(Reject::new(
                "ref.closure",
                "reference",
                format!("{id} was not exhibited"),
            ));
        }
    }
    Ok(())
}
fn composed_child_of<V: ValidationView>(view: &V, terminal: &ActId, base: &ActId) -> bool {
    let Some(terminal_step) = view.composed_step_of(terminal) else {
        return false;
    };
    if &terminal_step.base != base
        || terminal_step.length == 0
        || terminal_step.position + 1 != terminal_step.length
    {
        return false;
    }
    let mut cursor = terminal.clone();
    for expected in (0..terminal_step.length).rev() {
        let Some(step) = view.composed_step_of(&cursor) else {
            return false;
        };
        if step.base != terminal_step.base
            || step.sample_index != terminal_step.sample_index
            || step.length != terminal_step.length
            || step.position != expected
        {
            return false;
        }
        let Some(parent) = view.parent_of(&cursor) else {
            return false;
        };
        cursor = parent;
    }
    cursor == *base
}

fn integrity<V: ValidationView>(
    view: &V,
    id: &ActId,
    allowed: &[BlockType],
    field: &str,
) -> Result<(), Reject> {
    let Some(actual) = view.block_of(id) else {
        return Err(Reject::new(
            "ref.integrity",
            field,
            format!("unknown id {id}"),
        ));
    };
    if !allowed.contains(&actual) {
        return Err(Reject::new(
            "ref.type",
            field,
            format!("expected {allowed:?}, got {actual:?}"),
        ));
    }
    Ok(())
}
pub fn validate<V: ValidationView>(
    artifact: &Artifact,
    expected: BlockType,
    ctx: &Context,
    p: &Projection,
    view: &V,
    parent: &ActId,
) -> Result<(), Reject> {
    if artifact.block() != expected {
        return Err(Reject::new(
            "tag.coherence",
            "block",
            "artifact tag differs from requested block",
        ));
    }
    allowed_refs(artifact, ctx)?;
    match artifact {
        Artifact::Thought(x) => present("text", &x.text)?,
        Artifact::Hypothesis(x) => {
            present("explanation", &x.explanation)?;
            present("predicts", &x.predicts)?;
        }
        Artifact::Claim(x) => {
            present("statement", &x.statement)?;
            present("refuted_by", &x.refuted_by)?;
        }
        Artifact::Assumption(x) => {
            present("premise", &x.premise)?;
            present("scope", &x.scope)?;
        }
        Artifact::Critique(x) => {
            integrity(
                view,
                &x.target,
                &[
                    BlockType::Claim,
                    BlockType::Assumption,
                    BlockType::Hypothesis,
                ],
                "target",
            )?;
            if !p.contains_active(&x.target) {
                return Err(Reject::new("ref.active", "target", "target is not active"));
            }
            present("objection", &x.objection)?;
        }
        Artifact::CounterExample(x) => {
            integrity(
                view,
                &x.target,
                &[BlockType::Claim, BlockType::Hypothesis],
                "target",
            )?;
            if !p.contains_active(&x.target) {
                return Err(Reject::new("ref.active", "target", "target is not active"));
            }
            present("case.instance", &x.case.instance)?;
            present("case.contradiction", &x.case.contradiction)?;
        }
        Artifact::Test(x) => {
            integrity(
                view,
                &x.target,
                &[BlockType::Claim, BlockType::Hypothesis],
                "target",
            )?;
            if !p.contains_active(&x.target) {
                return Err(Reject::new("ref.active", "target", "target is not active"));
            }
            present("procedure", &x.procedure)?;
            present("pass_condition", &x.pass_condition)?;
        }
        Artifact::Evidence(x) => {
            integrity(view, &x.test, &[BlockType::Test], "test")?;
            if !p.pending_tests.contains_key(&x.test) {
                return Err(Reject::new("ref.pending", "test", "test is not pending"));
            }
            present("observation", &x.observation)?;
            if x.source.is_empty() {
                return Err(Reject::new(
                    "evidence.source",
                    "source",
                    "must contain at least one provenance reference",
                ));
            }
            let mut unique = BTreeSet::new();
            for source in &x.source {
                let value = match source {
                    EvidenceSource::ToolCall { id } => id,
                    EvidenceSource::Url { url } => url,
                    EvidenceSource::Dataset { name } => name,
                };
                present("source", value)?;
                if !unique.insert(source) {
                    return Err(Reject::new(
                        "evidence.source",
                        "source",
                        "provenance references must be distinct",
                    ));
                }
            }
        }
        Artifact::Decision(x) => {
            present("question", &x.question)?;
            present("choice", &x.choice)?;
            present("rationale", &x.rationale)?;
            for id in &x.resolves {
                integrity(
                    view,
                    id,
                    &[BlockType::Claim, BlockType::Hypothesis],
                    "resolves",
                )?;
                if !p.contains_active(id) {
                    return Err(Reject::new(
                        "ref.active",
                        "resolves",
                        format!("{id} is not active"),
                    ));
                }
            }
            if let Route::GoTo(id) = &x.route {
                let mut cursor = parent.clone();
                let mut found = false;
                loop {
                    if &cursor == id {
                        found = true;
                        break;
                    }
                    if cursor == ActId::root() {
                        break;
                    }
                    let Some(next) = view.parent_of(&cursor) else {
                        break;
                    };
                    cursor = next;
                }
                if !found {
                    return Err(Reject::new(
                        "route.ancestor",
                        "route",
                        "GoTo target is not an ancestor",
                    ));
                }
            }
        }
        Artifact::Aggregate(x) => {
            validate(&x.result, x.result.block(), ctx, p, view, parent)?;
            if x.siblings.is_empty() {
                return Err(Reject::new(
                    "aggregate.siblings",
                    "siblings",
                    "must be non-empty",
                ));
            }
            let unique_siblings: BTreeSet<_> = x.siblings.iter().cloned().collect();
            if unique_siblings.len() != x.siblings.len() {
                return Err(Reject::new(
                    "aggregate.siblings",
                    "siblings",
                    "must contain distinct actum ids",
                ));
            }
            let expected_inner = x.result.block();
            match x.strategy {
                Strategy::Vote if expected_inner != BlockType::Decision => {
                    return Err(Reject::new(
                        "aggregate.strategy",
                        "strategy",
                        "vote requires Decision siblings",
                    ));
                }
                Strategy::Union if !expected_inner.commutes() => {
                    return Err(Reject::new(
                        "aggregate.strategy",
                        "strategy",
                        "union requires a commuting artifact type",
                    ));
                }
                _ => {}
            }
            for id in &x.siblings {
                integrity(view, id, &[expected_inner], "siblings")?;
                if view.parent_of(id).as_ref() != Some(parent)
                    && !composed_child_of(view, id, parent)
                {
                    return Err(Reject::new(
                        "aggregate.family",
                        "siblings",
                        "siblings must share aggregate parent",
                    ));
                }
            }
            let keys: BTreeSet<_> = x.distribution.keys().cloned().collect();
            if keys != unique_siblings {
                return Err(Reject::new(
                    "distribution.total",
                    "distribution",
                    "keys must equal siblings",
                ));
            }
        }
        Artifact::Output(x) => {
            present("deliverable", &x.deliverable)?;
            for id in &x.grounds {
                integrity(view, id, &[BlockType::Decision], "grounds")?;
            }
        }
    }
    Ok(())
}

pub fn parse_and_validate<V: ValidationView>(
    raw: &str,
    expected: BlockType,
    ctx: &Context,
    p: &Projection,
    view: &V,
    parent: &ActId,
) -> Result<Artifact, Reject> {
    crate::decode_and_validate(raw, expected, ctx, p, view, parent)
}
