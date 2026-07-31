use crate::{aggregate_vote, ProduceError, Propose};
use acta_core::{
    canonical_hash, validate, ActId, Aggregate, Artifact, BlockType, Context, Metadata,
    ProducerKind, Projection, Strategy, ValidationView,
};
use async_trait::async_trait;
use std::collections::BTreeMap;

pub fn parse(raw: &str) -> Result<serde_json::Value, ProduceError> {
    serde_json::from_str(raw).map_err(|error| ProduceError::Malformed(error.to_string()))
}

pub fn human_artifact<V: ValidationView>(
    raw: &str,
    block: BlockType,
    context: &Context,
    projection: &Projection,
    view: &V,
    parent: &ActId,
) -> Result<(Artifact, Metadata), acta_core::Reject> {
    let value = serde_json::from_str(raw).map_err(|error| acta_core::Reject {
        rule: "parse.json".into(),
        field: "$".into(),
        detail: error.to_string(),
    })?;
    let artifact = acta_core::decode_value(value, block)?;
    validate(&artifact, block, context, projection, view, parent)?;
    Ok((
        artifact,
        Metadata {
            producer: ProducerKind::Human,
            ..Metadata::default()
        },
    ))
}

pub fn aggregate_rank(siblings: Vec<(ActId, Artifact, i64)>) -> Result<Artifact, ProduceError> {
    let (_, result, _) = siblings
        .iter()
        .max_by(|a, b| a.2.cmp(&b.2).then_with(|| b.0.cmp(&a.0)))
        .cloned()
        .ok_or_else(|| ProduceError::Other("cannot rank no siblings".into()))?;
    let distribution = siblings
        .iter()
        .map(|(id, _, score)| (id.clone(), score.to_string()))
        .collect();
    Ok(Artifact::Aggregate(Aggregate {
        strategy: Strategy::Rank,
        result: Box::new(result),
        siblings: siblings.into_iter().map(|x| x.0).collect(),
        distribution,
    }))
}

pub fn aggregate_union(siblings: &[(ActId, Artifact)]) -> Result<Artifact, ProduceError> {
    let first = siblings
        .first()
        .map(|x| x.1.clone())
        .ok_or_else(|| ProduceError::Other("cannot union no siblings".into()))?;
    if siblings
        .iter()
        .any(|(_, artifact)| !artifact.block().commutes())
    {
        return Err(ProduceError::Other(
            "union requires a commuting artifact type".into(),
        ));
    }
    if siblings
        .iter()
        .any(|(_, artifact)| artifact.block() != first.block())
    {
        return Err(ProduceError::Other(
            "union requires homogeneous siblings".into(),
        ));
    }
    let result = siblings
        .iter()
        .skip(1)
        .try_fold(first, |left, (_, right)| union_pair(left, right))?;
    let distribution = siblings
        .iter()
        .map(|(id, artifact)| (id.clone(), canonical_hash(artifact)))
        .collect();
    Ok(Artifact::Aggregate(Aggregate {
        strategy: Strategy::Union,
        result: Box::new(result),
        siblings: siblings.iter().map(|x| x.0.clone()).collect(),
        distribution,
    }))
}

fn joined(left: String, right: &str) -> String {
    let mut values = left
        .lines()
        .chain(right.lines())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    values.sort();
    values.dedup();
    values.join("\n")
}

fn union_pair(left: Artifact, right: &Artifact) -> Result<Artifact, ProduceError> {
    let incompatible = || ProduceError::Other("artifacts have no lawful union".into());
    match (left, right) {
        (Artifact::Thought(mut a), Artifact::Thought(b)) => {
            a.text = joined(a.text, &b.text);
            Ok(Artifact::Thought(a))
        }
        (Artifact::Hypothesis(mut a), Artifact::Hypothesis(b)) => {
            a.explanation = joined(a.explanation, &b.explanation);
            a.predicts = joined(a.predicts, &b.predicts);
            Ok(Artifact::Hypothesis(a))
        }
        (Artifact::Assumption(mut a), Artifact::Assumption(b)) => {
            a.premise = joined(a.premise, &b.premise);
            a.scope = joined(a.scope, &b.scope);
            Ok(Artifact::Assumption(a))
        }
        (Artifact::Evidence(mut a), Artifact::Evidence(b)) if a.test == b.test => {
            a.observation = joined(a.observation, &b.observation);
            a.source.extend(b.source.iter().cloned());
            a.source.sort();
            a.source.dedup();
            a.outcome = union_outcome(&a.outcome, &b.outcome);
            Ok(Artifact::Evidence(a))
        }
        _ => Err(incompatible()),
    }
}

// Conservative evidence pooling: failure dominates uncertainty, which dominates success.
fn union_outcome(left: &acta_core::Outcome, right: &acta_core::Outcome) -> acta_core::Outcome {
    use acta_core::Outcome;
    match (left, right) {
        (Outcome::Fail, _) | (_, Outcome::Fail) => Outcome::Fail,
        (Outcome::Inconclusive, _) | (_, Outcome::Inconclusive) => Outcome::Inconclusive,
        (Outcome::Pass, Outcome::Pass) => Outcome::Pass,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PivotalityAnalysis {
    pub pivotal: BTreeMap<ActId, Option<bool>>,
    pub requires_reexecution: bool,
}

pub fn analyze_pivotality(
    aggregate: &Aggregate,
    siblings: &[(ActId, Artifact)],
) -> Result<PivotalityAnalysis, ProduceError> {
    let by_id = siblings.iter().cloned().collect::<BTreeMap<_, _>>();
    if aggregate.siblings.iter().any(|id| !by_id.contains_key(id)) {
        return Err(ProduceError::Other(
            "missing sibling artifact for pivotality".into(),
        ));
    }
    if aggregate.strategy == Strategy::Synthesize {
        return Ok(PivotalityAnalysis {
            pivotal: aggregate
                .siblings
                .iter()
                .cloned()
                .map(|id| (id, None))
                .collect(),
            requires_reexecution: true,
        });
    }
    let mut pivotal = BTreeMap::new();
    for removed in &aggregate.siblings {
        let remaining = aggregate
            .siblings
            .iter()
            .filter(|id| *id != removed)
            .map(|id| (id.clone(), by_id[id].clone()))
            .collect::<Vec<_>>();
        if remaining.is_empty() {
            pivotal.insert(removed.clone(), Some(true));
            continue;
        }
        let recomputed = match aggregate.strategy {
            Strategy::Vote => aggregate_vote(&remaining)?,
            Strategy::Union => aggregate_union(&remaining)?,
            Strategy::Rank => aggregate_rank(
                remaining
                    .into_iter()
                    .map(|(id, artifact)| {
                        let score = aggregate
                            .distribution
                            .get(&id)
                            .and_then(|value| value.parse::<i64>().ok())
                            .ok_or_else(|| {
                                ProduceError::Other("invalid rank distribution".into())
                            })?;
                        Ok((id, artifact, score))
                    })
                    .collect::<Result<Vec<_>, ProduceError>>()?,
            )?,
            Strategy::Synthesize => unreachable!(),
        };
        pivotal.insert(
            removed.clone(),
            Some(recomputed.delegated() != aggregate.result.delegated()),
        );
    }
    Ok(PivotalityAnalysis {
        pivotal,
        requires_reexecution: false,
    })
}

pub struct DeterministicProducer {
    responses: BTreeMap<BlockType, Artifact>,
}

impl DeterministicProducer {
    pub fn new(responses: BTreeMap<BlockType, Artifact>) -> Self {
        Self { responses }
    }
}

#[async_trait]
impl Propose for DeterministicProducer {
    fn producer_kind(&self) -> ProducerKind {
        ProducerKind::Engine
    }
    async fn propose(
        &self,
        context: &Context,
        _sample_index: Option<usize>,
    ) -> Result<String, ProduceError> {
        let artifact = self
            .responses
            .get(&context.move_.block)
            .ok_or(ProduceError::Exhausted)?;
        serde_json::to_string(artifact).map_err(|error| ProduceError::Other(error.to_string()))
    }
}
