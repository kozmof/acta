use crate::{ActId, Aggregate, Strategy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
