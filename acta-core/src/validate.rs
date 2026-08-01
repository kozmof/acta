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
/// Read-only access to the graph shape a validator needs. The reference
/// returns lend from the view rather than cloning: ancestor walks are the
/// hottest loop in validation and every hop used to allocate.
pub trait ValidationView {
    fn block_of(&self, id: &ActId) -> Option<BlockType>;
    fn parent_of(&self, id: &ActId) -> Option<&ActId>;
    fn composed_step_of(&self, _id: &ActId) -> Option<&ComposedStep> {
        None
    }
}

/// Is `candidate` on the parent path of `from`, inclusive of `from` itself?
///
/// The walk reborrows from the view at each hop, so an ancestry question costs
/// no allocation. Stated once because three call sites — `Decision.route`
/// validation, the store's supersedes check, and session replay — used to
/// hand-roll it with subtly different handling of a missing parent.
pub fn is_ancestor<V: ValidationView>(view: &V, candidate: &ActId, from: &ActId) -> bool {
    let root = ActId::root();
    let mut cursor = from;
    loop {
        if cursor == candidate {
            return true;
        }
        if cursor == &root {
            return false;
        }
        let Some(next) = view.parent_of(cursor) else {
            return false;
        };
        cursor = next;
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

/// Does the rendered position supply at least one of the block's declared
/// input materials? Preconditions are disjunctive, matching
/// [`BlockType::requires`]. Reading the Context (rather than Projection alone)
/// is essential because structurally inert material such as Thought and
/// Critique intentionally lives only in the trace.
pub fn precondition_satisfied(block: BlockType, ctx: &Context) -> bool {
    let required = block.requires();
    required.is_empty()
        || ctx.material.iter().any(|exhibit| {
            exhibit
                .block
                .supplies()
                .is_some_and(|material| required.contains(&material))
        })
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
    let mut cursor = terminal;
    for expected in (0..terminal_step.length).rev() {
        let Some(step) = view.composed_step_of(cursor) else {
            return false;
        };
        if step.base != terminal_step.base
            || step.sample_index != terminal_step.sample_index
            || step.length != terminal_step.length
            || step.position != expected
        {
            return false;
        }
        let Some(parent) = view.parent_of(cursor) else {
            return false;
        };
        cursor = parent;
    }
    cursor == base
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

/// Enforce the block's target contract: every structural reference must have
/// an allowed block type and, where the contract demands it, still be live.
/// Both facts come from `BlockType::target_contract`, the single place they
/// are stated.
fn targets<V: ValidationView>(artifact: &Artifact, p: &Projection, view: &V) -> Result<(), Reject> {
    let block = artifact.block();
    let contract = block.target_contract();
    for (field, id) in artifact.targets() {
        integrity(view, id, contract.types, field)?;
        if let Some(liveness) = contract.live {
            if !legal_target(p, block, id) {
                return Err(Reject::new(
                    liveness.rule,
                    field,
                    format!("{id} is not {}", liveness.state),
                ));
            }
        }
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
    targets(artifact, p, view)?;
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
            present("objection", &x.objection)?;
        }
        Artifact::CounterExample(x) => {
            present("case.instance", &x.case.instance)?;
            present("case.contradiction", &x.case.contradiction)?;
        }
        Artifact::Test(x) => {
            present("procedure", &x.procedure)?;
            present("pass_condition", &x.pass_condition)?;
        }
        Artifact::Evidence(x) => {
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
            if let Route::GoTo(id) = &x.route {
                if !is_ancestor(view, id, parent) {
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
            // Both sets are transient checks over ids the artifact already
            // owns, so they borrow rather than copying every id twice.
            let unique_siblings: BTreeSet<&ActId> = x.siblings.iter().collect();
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
                if view.parent_of(id) != Some(parent) && !composed_child_of(view, id, parent) {
                    return Err(Reject::new(
                        "aggregate.family",
                        "siblings",
                        "siblings must share aggregate parent",
                    ));
                }
            }
            let keys: BTreeSet<&ActId> = x.distribution.keys().collect();
            if keys != unique_siblings {
                return Err(Reject::new(
                    "distribution.total",
                    "distribution",
                    "keys must equal siblings",
                ));
            }
        }
        Artifact::Output(x) => present("deliverable", &x.deliverable)?,
    }
    Ok(())
}
