use acta_boundary::*;
use acta_core::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct View {
    blocks: BTreeMap<ActId, BlockType>,
}
impl ValidationView for View {
    fn block_of(&self, id: &ActId) -> Option<BlockType> {
        self.blocks.get(id).copied()
    }
    fn parent_of(&self, _: &ActId) -> Option<&ActId> {
        None
    }
}

/// A minimal ancestor path, which is what the one render policy reads from.
#[derive(Default)]
struct Trace {
    acta: BTreeMap<ActId, Actum>,
}
impl TraceView for Trace {
    fn get(&self, id: &ActId) -> Option<&Actum> {
        self.acta.get(id)
    }
}
impl Trace {
    /// Commit `artifact` at `parent` and return the new tip.
    fn push(&mut self, parent: ActId, artifact: Artifact) -> ActId {
        let actum = Actum::success(
            parent,
            "input".into(),
            artifact,
            None,
            Metadata::default(),
            0,
        );
        let id = actum.id.clone();
        self.acta.insert(id.clone(), actum);
        id
    }
}

/// Commit `artifact` and fold it, returning everything a render needs.
fn one_actum_trace(artifact: Artifact) -> (Trace, ActId, Projection) {
    let mut trace = Trace::default();
    let id = trace.push(ActId::root(), artifact.clone());
    let projection = apply(&Projection::new("goal"), &id, &artifact);
    (trace, id, projection)
}

#[test]
fn render_selects_active_target_candidates() {
    let (trace, id, projection) = one_actum_trace(Artifact::Claim(Claim {
        statement: "statement".into(),
        refuted_by: "counter".into(),
    }));
    let context = render_trace_budgeted(&trace, &projection, &id, BlockType::Critique, 0).unwrap();
    assert_eq!(context.material.len(), 1);
    assert_eq!(context.material[0].id, id);
    assert_eq!(context.material[0].role, ExhibitRole::TargetCandidate);
    assert!(context.obligations.is_object());
    assert!(serialize(&context).contains("statement"));
}

/// A block's precondition is what decides its prompt material, so every
/// exhibited artifact must supply something that precondition names. This is
/// the property `relevant` is derived from; asserting it here keeps the
/// derivation honest against the concrete render.
#[test]
fn rendered_material_always_satisfies_the_blocks_precondition() {
    for block in BlockType::ALL {
        let required = block.requires();
        if required.is_empty() {
            continue;
        }
        for candidate in [
            Artifact::Claim(Claim {
                statement: "s".into(),
                refuted_by: "r".into(),
            }),
            Artifact::Hypothesis(Hypothesis {
                explanation: "e".into(),
                predicts: "p".into(),
            }),
            Artifact::Assumption(Assumption {
                premise: "p".into(),
                scope: "s".into(),
            }),
            Artifact::Test(Test {
                target: ActId::root(),
                procedure: "p".into(),
                pass_condition: "c".into(),
            }),
        ] {
            let (trace, id, projection) = one_actum_trace(candidate.clone());
            let context = render_trace_budgeted(&trace, &projection, &id, block, 0).unwrap();
            let shown = !context.material.is_empty();
            let supplies_what_it_needs = candidate
                .block()
                .supplies()
                .is_some_and(|material| required.contains(&material));
            assert_eq!(
                shown,
                supplies_what_it_needs,
                "{block:?} requires {required:?}; showing {:?} was wrong",
                candidate.block()
            );
        }
    }
}

#[test]
fn human_injection_uses_the_same_validation_path() {
    let raw = serde_json::to_string(&Artifact::Claim(Claim {
        statement: "statement".into(),
        refuted_by: "counter".into(),
    }))
    .unwrap();
    let (trace, tip, projection) = one_actum_trace(Artifact::Thought(Thought {
        text: "reasoning".into(),
    }));
    let context = render_trace_budgeted(&trace, &projection, &tip, BlockType::Claim, 0).unwrap();
    let (artifact, metadata) = human_artifact(
        &raw,
        BlockType::Claim,
        &context,
        &projection,
        &View::default(),
        &tip,
    )
    .unwrap();
    assert_eq!(artifact.block(), BlockType::Claim);
    assert_eq!(metadata.producer, ProducerKind::Human);
}

#[test]
fn deterministic_union_rejects_non_commuting_artifacts() {
    let decision = Artifact::Decision(Decision {
        question: "q".into(),
        choice: "c".into(),
        rationale: "r".into(),
        resolves: vec![],
        route: Route::Continue,
    });
    let id = ActId("d".into());
    assert!(aggregate_union(&[(&id, &decision)]).is_err());
}

#[test]
fn deterministic_union_combines_all_evidence_content() {
    let test = ActId("test".into());
    let evidence = |observation: &str, source: &str| {
        Artifact::Evidence(Evidence {
            test: test.clone(),
            observation: observation.into(),
            source: vec![EvidenceSource::Dataset {
                name: source.into(),
            }],
            outcome: Outcome::Pass,
        })
    };
    let (first, second) = (ActId("a".into()), ActId("b".into()));
    let (one, two) = (evidence("one", "source-a"), evidence("two", "source-b"));
    let aggregate = aggregate_union(&[(&first, &one), (&second, &two)]).unwrap();
    let Artifact::Aggregate(value) = aggregate else {
        panic!("aggregate")
    };
    let Artifact::Evidence(result) = *value.result else {
        panic!("evidence")
    };
    assert!(result.observation.contains("one"));
    assert!(result.observation.contains("two"));
    assert!(result.source.contains(&EvidenceSource::Dataset {
        name: "source-a".into()
    }));
    assert!(result.source.contains(&EvidenceSource::Dataset {
        name: "source-b".into()
    }));
}

#[test]
fn budgeted_render_limits_material_and_preserves_target_priority() {
    let claim = Artifact::Claim(Claim {
        statement: "important".into(),
        refuted_by: "counter".into(),
    });
    let (trace, target, projection) = one_actum_trace(claim.clone());
    let required = serde_json::to_string(&claim).unwrap().len().div_ceil(4) as u64;
    let context =
        render_trace_budgeted(&trace, &projection, &target, BlockType::Critique, required).unwrap();
    assert_eq!(context.material.len(), 1);
    assert_eq!(context.material[0].id, target);
    assert_eq!(
        serde_json::from_str::<Artifact>(&context.material[0].content).unwrap(),
        claim
    );
}

#[test]
fn deterministic_union_is_order_insensitive() {
    let left_id = ActId("left".into());
    let right_id = ActId("right".into());
    let left = Artifact::Thought(Thought {
        text: "alpha".into(),
    });
    let right = Artifact::Thought(Thought {
        text: "beta".into(),
    });
    let forward = aggregate_union(&[(&left_id, &left), (&right_id, &right)]).unwrap();
    let reverse = aggregate_union(&[(&right_id, &right), (&left_id, &left)]).unwrap();
    let (Artifact::Aggregate(forward), Artifact::Aggregate(reverse)) = (forward, reverse) else {
        panic!("aggregate")
    };
    assert_eq!(forward.result, reverse.result);
}

#[test]
fn vote_and_pivotality_share_tie_breaking() {
    let decision = |choice: &str| {
        Artifact::Decision(Decision {
            question: "q".into(),
            choice: choice.into(),
            rationale: "r".into(),
            resolves: vec![],
            route: Route::Continue,
        })
    };
    let (first, second) = (ActId("a".into()), ActId("b".into()));
    let (left, right) = (decision("a"), decision("b"));
    let aggregate = aggregate_vote(&[(&first, &left), (&second, &right)]).unwrap();
    let Artifact::Aggregate(value) = aggregate else {
        panic!("aggregate")
    };
    let Artifact::Decision(result) = value.result.as_ref() else {
        panic!("decision")
    };
    assert_eq!(result.choice, "a");
    let pivotal = vote_pivotality(&value);
    assert!(pivotal[&ActId("a".into())]);
    assert!(!pivotal[&ActId("b".into())]);
}

struct Backend;
#[async_trait::async_trait]
impl CompletionBackend for Backend {
    fn identity(&self) -> String {
        "fixture-llm".into()
    }
    fn sampling_parameters(&self) -> String {
        "temperature=0".into()
    }
    async fn complete(&self, _: &str, _: Option<usize>) -> Result<StringProposal, ProduceError> {
        Ok(StringProposal {
            raw: "ok".into(),
            cost_micros: 7,
            tool_calls: vec![],
        })
    }
}

#[tokio::test]
async fn standard_llm_blocks_forward_prompt_and_metadata() {
    let blocks = StandardLlmBlocks::new(Backend, 2048);
    let proposal = blocks
        .propose_with_metadata("prompt", Some(2))
        .await
        .unwrap();
    assert_eq!(proposal.raw, "ok");
    assert_eq!(blocks.producer_kind(), ProducerKind::Llm);
    assert_eq!(blocks.producer_identity(), "fixture-llm");
    assert_eq!(blocks.render_token_budget(), 2048);
}

#[test]
fn budgeted_render_is_unicode_safe() {
    let (trace, id, projection) = one_actum_trace(Artifact::Claim(Claim {
        statement: "éééééé".into(),
        refuted_by: "反例".into(),
    }));
    let context = render_trace_budgeted(&trace, &projection, &id, BlockType::Critique, 1).unwrap();
    assert!(context.material.is_empty());
}

#[test]
fn pivotality_covers_rank_union_and_synthesis() {
    let a = (
        ActId("a".into()),
        Artifact::Thought(Thought { text: "one".into() }),
    );
    let b = (
        ActId("b".into()),
        Artifact::Thought(Thought { text: "two".into() }),
    );
    let family = [(&a.0, &a.1), (&b.0, &b.1)];
    let Artifact::Aggregate(rank) = aggregate_rank(&[(&a.0, &a.1, 2), (&b.0, &b.1, 1)]).unwrap()
    else {
        panic!()
    };
    let ranked = analyze_pivotality(&rank, &family).unwrap();
    assert_eq!(ranked.pivotal[&a.0], Some(true));
    assert_eq!(ranked.pivotal[&b.0], Some(false));
    let Artifact::Aggregate(union) = aggregate_union(&family).unwrap() else {
        panic!()
    };
    let united = analyze_pivotality(&union, &family).unwrap();
    assert!(united.pivotal.values().all(|value| *value == Some(true)));
    let synth = Aggregate {
        strategy: Strategy::Synthesize,
        result: Box::new(a.1.clone()),
        siblings: vec![a.0.clone(), b.0.clone()],
        distribution: BTreeMap::from([(a.0.clone(), "x".into()), (b.0.clone(), "y".into())]),
    };
    let synthesized = analyze_pivotality(&synth, &family).unwrap();
    assert!(synthesized.requires_reexecution);
    assert!(synthesized.pivotal.values().all(Option::is_none));
}

#[test]
fn trace_render_reports_unknown_positions() {
    struct EmptyTrace;
    impl TraceView for EmptyTrace {
        fn get(&self, _: &ActId) -> Option<&Actum> {
            None
        }
    }
    let error = render_trace_budgeted(
        &EmptyTrace,
        &Projection::new("goal"),
        &ActId("missing".into()),
        BlockType::Thought,
        0,
    )
    .unwrap_err();
    assert_eq!(error, FoldError::Unknown(ActId("missing".into())));
}

#[test]
fn evidence_union_pools_differing_outcomes_conservatively() {
    let test = ActId("test".into());
    let evidence = |id: &str, outcome| {
        (
            ActId(id.into()),
            Artifact::Evidence(Evidence {
                test: test.clone(),
                observation: id.into(),
                source: vec![EvidenceSource::Dataset { name: id.into() }],
                outcome,
            }),
        )
    };
    let drawn = [
        evidence("pass", Outcome::Pass),
        evidence("inconclusive", Outcome::Inconclusive),
        evidence("fail", Outcome::Fail),
    ];
    let family = drawn
        .iter()
        .map(|(id, artifact)| (id, artifact))
        .collect::<Vec<_>>();
    let Artifact::Aggregate(value) = aggregate_union(&family).unwrap() else {
        panic!("aggregate")
    };
    let Artifact::Evidence(result) = *value.result else {
        panic!("evidence")
    };
    assert_eq!(result.outcome, Outcome::Fail);
}

#[test]
fn token_pricing_uses_reported_input_and_output_usage() {
    let pricing = TokenPricing {
        input_micros_per_million: 2_000_000,
        output_micros_per_million: 6_000_000,
    };
    assert_eq!(pricing.cost_micros(3, 5), 36);
}
