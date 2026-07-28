use crate::*;

pub fn decode_value(
    value: serde_json::Value,
    expected: BlockType,
) -> Result<Artifact, Reject> {
    if value.get("block").is_some() {
        return serde_json::from_value(value).map_err(|error| Reject {
            rule: "parse.artifact".into(),
            field: "$".into(),
            detail: error.to_string(),
        });
    }
    macro_rules! fiber {
        ($variant:ident, $ty:ty) => {
            serde_json::from_value::<$ty>(value)
                .map(Artifact::$variant)
                .map_err(|error| Reject {
                    rule: "parse.fiber".into(),
                    field: "$".into(),
                    detail: error.to_string(),
                })
        };
    }
    match expected {
        BlockType::Thought => fiber!(Thought, Thought),
        BlockType::Hypothesis => fiber!(Hypothesis, Hypothesis),
        BlockType::Claim => fiber!(Claim, Claim),
        BlockType::Assumption => fiber!(Assumption, Assumption),
        BlockType::Critique => fiber!(Critique, Critique),
        BlockType::CounterExample => fiber!(CounterExample, CounterExample),
        BlockType::Test => fiber!(Test, Test),
        BlockType::Evidence => fiber!(Evidence, Evidence),
        BlockType::Decision => fiber!(Decision, Decision),
        BlockType::Aggregate => fiber!(Aggregate, Aggregate),
        BlockType::Output => fiber!(Output, Output),
    }
}

pub fn decode_and_validate<V: ValidationView>(
    raw: &str,
    expected: BlockType,
    context: &Context,
    projection: &Projection,
    view: &V,
    parent: &ActId,
) -> Result<Artifact, Reject> {
    let value = serde_json::from_str(raw).map_err(|error| Reject {
        rule: "parse.json".into(),
        field: "$".into(),
        detail: error.to_string(),
    })?;
    let artifact = decode_value(value, expected)?;
    validate(
        &artifact,
        expected,
        context,
        projection,
        view,
        parent,
    )?;
    Ok(artifact)
}
