use crate::{ProduceError, Propose};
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
    let distribution = siblings
        .iter()
        .map(|(id, artifact)| (id.clone(), canonical_hash(artifact)))
        .collect();
    Ok(Artifact::Aggregate(Aggregate {
        strategy: Strategy::Union,
        result: Box::new(first),
        siblings: siblings.iter().map(|x| x.0.clone()).collect(),
        distribution,
    }))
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
