use crate::{
    parent_path, ActId, Aggregate, Artifact, Execution, FoldError, Outcome, Projection, Strategy,
    TraceView,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VoteAnalysis {
    pub winner: Option<String>,
    pub winning_votes: usize,
    pub runner_up_votes: usize,
    pub agreement_numerator: usize,
    pub agreement_denominator: usize,
    pub pivotal: BTreeMap<ActId, bool>,
    pub used_margin_shortcut: bool,
}

pub fn analyze_vote(aggregate: &Aggregate) -> VoteAnalysis {
    if aggregate.strategy != Strategy::Vote {
        return VoteAnalysis {
            winner: None,
            winning_votes: 0,
            runner_up_votes: 0,
            agreement_numerator: 0,
            agreement_denominator: aggregate.distribution.len(),
            pivotal: aggregate
                .siblings
                .iter()
                .cloned()
                .map(|id| (id, false))
                .collect(),
            used_margin_shortcut: false,
        };
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for class in aggregate.distribution.values() {
        *counts.entry(class.clone()).or_default() += 1;
    }
    // Stable lexical tie-breaking makes deterministic aggregation replayable.
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let winner = ranked.first().map(|x| x.0.clone());
    let winning_votes = ranked.first().map_or(0, |x| x.1);
    let runner_up_votes = ranked.get(1).map_or(0, |x| x.1);
    let shortcut = winning_votes.saturating_sub(runner_up_votes) >= 2;
    let pivotal = if shortcut {
        aggregate
            .siblings
            .iter()
            .cloned()
            .map(|id| (id, false))
            .collect()
    } else {
        aggregate
            .siblings
            .iter()
            .cloned()
            .map(|removed| {
                let mut remaining: BTreeMap<String, usize> = BTreeMap::new();
                for (id, class) in &aggregate.distribution {
                    if id != &removed {
                        *remaining.entry(class.clone()).or_default() += 1;
                    }
                }
                let mut reranked: Vec<_> = remaining.into_iter().collect();
                reranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                let next = reranked.first().map(|x| x.0.clone());
                (removed, next != winner)
            })
            .collect()
    };
    VoteAnalysis {
        winner,
        winning_votes,
        runner_up_votes,
        agreement_numerator: winning_votes,
        agreement_denominator: aggregate.distribution.len(),
        pivotal,
        used_margin_shortcut: shortcut,
    }
}

#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct StageKey {
    pub render: String,
    pub serialize: String,
    pub parse: String,
    pub validate: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct StageEvaluation {
    pub attempts: u64,
    pub successes: u64,
    pub failures: u64,
    pub parse_failures: u64,
    pub validation_failures: u64,
    pub cost_micros: u64,
    pub latency_ms: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TraceEvaluation {
    pub acta: u64,
    pub successes: u64,
    pub failures: u64,
    pub tests_passed: u64,
    pub tests_failed: u64,
    pub tests_inconclusive: u64,
    pub cost_micros: u64,
    pub latency_ms: u64,
    /// Number of later acta that directly cite each actum.
    pub downstream_references: BTreeMap<ActId, u64>,
    pub stages: BTreeMap<StageKey, StageEvaluation>,
}

impl TraceEvaluation {
    pub fn execution_success_rate(&self) -> Option<(u64, u64)> {
        (self.acta != 0).then_some((self.successes, self.acta))
    }

    pub fn test_pass_rate(&self) -> Option<(u64, u64)> {
        let total = self.tests_passed + self.tests_failed + self.tests_inconclusive;
        (total != 0).then_some((self.tests_passed, total))
    }
}

/// Derive trace-level metrics exclusively from immutable actum envelopes.
pub fn evaluate_trace<V: TraceView>(view: &V, ids: &[ActId]) -> TraceEvaluation {
    let selected = ids.iter().cloned().collect::<BTreeSet<_>>();
    let mut report = TraceEvaluation::default();
    for id in ids {
        let Some(actum) = view.get(id) else { continue };
        report.acta += 1;
        report.cost_micros = report
            .cost_micros
            .saturating_add(actum.metadata.cost_micros);
        report.latency_ms = report.latency_ms.saturating_add(actum.metadata.latency_ms);
        for reference in &actum.references {
            if selected.contains(reference) {
                *report
                    .downstream_references
                    .entry(reference.clone())
                    .or_default() += 1;
            }
        }
        let key = StageKey {
            render: actum.metadata.stages.render.clone(),
            serialize: actum.metadata.stages.serialize.clone(),
            parse: actum.metadata.stages.parse.clone(),
            validate: actum.metadata.stages.validate.clone(),
        };
        let stage = report.stages.entry(key).or_default();
        stage.attempts += 1;
        stage.cost_micros = stage.cost_micros.saturating_add(actum.metadata.cost_micros);
        stage.latency_ms = stage.latency_ms.saturating_add(actum.metadata.latency_ms);
        match &actum.execution {
            Execution::Success => {
                report.successes += 1;
                stage.successes += 1;
            }
            Execution::Failure { rule, .. } => {
                report.failures += 1;
                stage.failures += 1;
                if rule.starts_with("parse.") {
                    stage.parse_failures += 1;
                } else {
                    stage.validation_failures += 1;
                }
            }
        }
        if let Some(Artifact::Evidence(evidence)) = actum.artifact.as_ref().map(Artifact::delegated)
        {
            match evidence.outcome {
                Outcome::Pass => report.tests_passed += 1,
                Outcome::Fail => report.tests_failed += 1,
                Outcome::Inconclusive => report.tests_inconclusive += 1,
            }
        }
    }
    report
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BranchEvaluation {
    pub tip: ActId,
    pub trace: TraceEvaluation,
    pub outputs: usize,
    pub completable: bool,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct BranchQuality {
    pub completable: bool,
    pub outputs: usize,
    pub net_tests: i128,
    pub net_execution: i128,
    pub negative_cost_micros: i128,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActumBranchPerformance {
    pub containing_branches: u64,
    pub sibling_branches: u64,
    pub wins: u64,
    pub losses: u64,
    pub ties: u64,
}

fn branch_quality(branch: &BranchEvaluation) -> BranchQuality {
    BranchQuality {
        completable: branch.completable,
        outputs: branch.outputs,
        net_tests: branch.trace.tests_passed as i128 - branch.trace.tests_failed as i128,
        net_execution: branch.trace.successes as i128 - branch.trace.failures as i128,
        negative_cost_micros: -(branch.trace.cost_micros as i128),
    }
}

/// Compare each actum-bearing branch with sibling branches that omit it.
/// Quality is ordered by completion, outputs, net Test result, execution result,
/// then lower cost. The report makes per-actum branch contribution queryable.
pub fn evaluate_actum_branch_performance<V: TraceView>(
    view: &V,
    root: &Projection,
    tips: &BTreeMap<String, ActId>,
) -> Result<BTreeMap<ActId, ActumBranchPerformance>, FoldError> {
    let branches = evaluate_branches(view, root, tips)?;
    let paths = tips
        .iter()
        .map(|(name, tip)| {
            Ok((
                name.clone(),
                parent_path(view, tip)?
                    .into_iter()
                    .map(|actum| actum.id.clone())
                    .collect::<BTreeSet<_>>(),
            ))
        })
        .collect::<Result<BTreeMap<_, _>, FoldError>>()?;
    let all = paths.values().flatten().cloned().collect::<BTreeSet<_>>();
    // Quality is a pure function of a branch, so derive it once per branch
    // instead of once per (actum, containing branch, sibling branch) triple.
    let quality = branches
        .iter()
        .map(|(name, branch)| (name.as_str(), branch_quality(branch)))
        .collect::<BTreeMap<_, _>>();
    Ok(all
        .into_iter()
        .map(|id| {
            let (containing, siblings): (Vec<_>, Vec<_>) = paths
                .iter()
                .partition(|(_, path)| path.contains(&id));
            let mut performance = ActumBranchPerformance {
                containing_branches: containing.len() as u64,
                sibling_branches: siblings.len() as u64,
                ..ActumBranchPerformance::default()
            };
            for (left, _) in &containing {
                for (right, _) in &siblings {
                    match quality[left.as_str()].cmp(&quality[right.as_str()]) {
                        std::cmp::Ordering::Greater => performance.wins += 1,
                        std::cmp::Ordering::Less => performance.losses += 1,
                        std::cmp::Ordering::Equal => performance.ties += 1,
                    }
                }
            }
            (id, performance)
        })
        .collect())
}

/// Compare branch outcomes using only each tips causal parent path.
pub fn evaluate_branches<V: TraceView>(
    view: &V,
    root: &Projection,
    tips: &BTreeMap<String, ActId>,
) -> Result<BTreeMap<String, BranchEvaluation>, FoldError> {
    tips.iter()
        .map(|(name, tip)| {
            let ids = parent_path(view, tip)?
                .into_iter()
                .map(|actum| actum.id.clone())
                .collect::<Vec<_>>();
            let projection = view.project_to(root, tip)?;
            Ok((
                name.clone(),
                BranchEvaluation {
                    tip: tip.clone(),
                    trace: evaluate_trace(view, &ids),
                    outputs: projection.outputs.len(),
                    completable: projection.is_completable(),
                },
            ))
        })
        .collect()
}
