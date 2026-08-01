//! The single source of truth for what each block consumes and produces.
//!
//! Before this module the same knowledge was written out four times — in the
//! engine's symbolic pipeline type-checker, in the render policy's target
//! selection, in `validate`'s reference allow-lists, and in the store's merge
//! conflict analysis. They agreed only by hand. Everything here is `const` and
//! total over `BlockType`, so adding a block type is a compile error until the
//! contract is stated once.

use crate::{ActId, Artifact, BlockType, Projection, Route};

/// The kinds of material a precondition can require. This is the abstract
/// supply over which the symbolic pipeline checker (which has only booleans)
/// and a concrete `Projection` answer the same question.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Material {
    Thought,
    Hypothesis,
    Claim,
    Assumption,
    Critique,
    Evidence,
    Decision,
    PendingTest,
}

/// The rejection vocabulary for a target that is no longer live. Carried by
/// the contract so the wording of a rejection stays with the rule it enforces.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Liveness {
    pub rule: &'static str,
    pub state: &'static str,
}

/// What a block's structural references are allowed to point at.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TargetContract {
    /// Block types the referenced actum must have.
    pub types: &'static [BlockType],
    /// `Some` when the referenced actum must still be live in the projection.
    /// `Output.grounds` are `None`: they only require existence, so a Decision
    /// keeps grounding a deliverable after it has resolved its own targets.
    pub live: Option<Liveness>,
}

const ACTIVE: Liveness = Liveness {
    rule: "ref.active",
    state: "active",
};
const PENDING: Liveness = Liveness {
    rule: "ref.pending",
    state: "pending",
};

impl TargetContract {
    const NONE: Self = Self {
        types: &[],
        live: None,
    };

    pub const fn must_be_live(self) -> bool {
        self.live.is_some()
    }
}

impl BlockType {
    /// Whether this block may appear as a pipeline step. `Aggregate` may not:
    /// it is produced by a fan-out join, never proposed at a position.
    pub const fn is_pipeline_step(self) -> bool {
        !matches!(self, Self::Aggregate)
    }

    /// Disjunctive precondition: the block is legal once any of these is
    /// available. An empty slice means unconditionally legal.
    pub const fn requires(self) -> &'static [Material] {
        match self {
            Self::Thought | Self::Assumption | Self::Aggregate => &[],
            Self::Hypothesis => &[Material::Thought],
            Self::Claim => &[Material::Thought, Material::Evidence],
            Self::Critique => &[Material::Claim, Material::Hypothesis, Material::Assumption],
            Self::CounterExample | Self::Test => &[Material::Claim, Material::Hypothesis],
            Self::Evidence => &[Material::PendingTest],
            Self::Decision => &[
                Material::Thought,
                Material::Claim,
                Material::Hypothesis,
                Material::Evidence,
                Material::Critique,
            ],
            Self::Output => &[Material::Decision],
        }
    }

    /// Material a successful instance of this block makes available.
    pub const fn produces(self) -> &'static [Material] {
        match self {
            Self::Thought => &[Material::Thought],
            Self::Hypothesis => &[Material::Hypothesis],
            Self::Claim => &[Material::Claim],
            Self::Assumption => &[Material::Assumption],
            Self::Critique => &[Material::Critique],
            Self::Test => &[Material::PendingTest],
            Self::Evidence => &[Material::Evidence],
            Self::Decision => &[Material::Decision],
            Self::CounterExample | Self::Aggregate | Self::Output => &[],
        }
    }

    /// The single material an instance of this block carries once committed —
    /// the same fact as [`Self::produces`], in the shape a renderer needs when
    /// it is holding one artifact and asking "does this block want to see it?"
    ///
    /// The render policy consumes this so that what a prompt exhibits is
    /// derived from the same table the pipeline type-checker consults, rather
    /// than restated beside it. A block that supplies nothing is never
    /// exhibited as material for a block with a precondition.
    pub const fn supplies(self) -> Option<Material> {
        match self.produces() {
            [material] => Some(*material),
            _ => None,
        }
    }

    /// Material a successful instance of this block may destroy. A `Critique`
    /// can be Fatal and an `Evidence` verdict consumes its test, so no later
    /// block may assume these survived.
    pub const fn invalidates(self) -> &'static [Material] {
        match self {
            Self::Critique => &[Material::Claim, Material::Hypothesis, Material::Assumption],
            Self::CounterExample => &[Material::Claim, Material::Hypothesis],
            Self::Evidence => &[Material::PendingTest],
            Self::Decision => &[Material::Claim, Material::Hypothesis],
            Self::Thought
            | Self::Hypothesis
            | Self::Claim
            | Self::Assumption
            | Self::Test
            | Self::Aggregate
            | Self::Output => &[],
        }
    }

    /// What this block's structural references must be.
    pub const fn target_contract(self) -> TargetContract {
        match self {
            Self::Critique => TargetContract {
                types: &[Self::Claim, Self::Assumption, Self::Hypothesis],
                live: Some(ACTIVE),
            },
            Self::CounterExample | Self::Test => TargetContract {
                types: &[Self::Claim, Self::Hypothesis],
                live: Some(ACTIVE),
            },
            Self::Evidence => TargetContract {
                types: &[Self::Test],
                live: Some(PENDING),
            },
            Self::Decision => TargetContract {
                types: &[Self::Claim, Self::Hypothesis],
                live: Some(ACTIVE),
            },
            Self::Output => TargetContract {
                types: &[Self::Decision],
                live: None,
            },
            Self::Thought | Self::Hypothesis | Self::Claim | Self::Assumption | Self::Aggregate => {
                TargetContract::NONE
            }
        }
    }
}

impl Projection {
    /// Is `id` live as an instance of `block`? A `Test` is live while pending;
    /// a commitment is live until refuted, resolved, or superseded.
    pub fn holds(&self, block: BlockType, id: &ActId) -> bool {
        match block {
            BlockType::Claim => self.active.claims.contains_key(id),
            BlockType::Assumption => self.active.assumptions.contains_key(id),
            BlockType::Hypothesis => self.active.hypotheses.contains_key(id),
            BlockType::Test => self.pending_tests.contains_key(id),
            BlockType::Decision => self.active.decisions.contains_key(id),
            _ => false,
        }
    }
}

/// May a proposed `block` name `id` as one of its targets in this projection?
/// Used by the render policy to mark exhibits, by `validate` to enforce target
/// lifecycle, and by merge conflict analysis to test applicability.
pub fn legal_target(projection: &Projection, block: BlockType, id: &ActId) -> bool {
    block
        .target_contract()
        .types
        .iter()
        .any(|kind| projection.holds(*kind, id))
}

impl Artifact {
    /// The references whose lifecycle this artifact's contract constrains,
    /// paired with the field that carries them. `Decision.route` is control
    /// flow rather than a target, so it is deliberately absent.
    pub fn targets(&self) -> Vec<(&'static str, &ActId)> {
        match self {
            Self::Critique(x) => vec![("target", &x.target)],
            Self::CounterExample(x) => vec![("target", &x.target)],
            Self::Test(x) => vec![("target", &x.target)],
            Self::Evidence(x) => vec![("test", &x.test)],
            Self::Decision(x) => x.resolves.iter().map(|id| ("resolves", id)).collect(),
            Self::Output(x) => x.grounds.iter().map(|id| ("grounds", id)).collect(),
            Self::Thought(_)
            | Self::Hypothesis(_)
            | Self::Claim(_)
            | Self::Assumption(_)
            | Self::Aggregate(_) => vec![],
        }
    }

    /// The control-flow route this artifact commits to, if any.
    pub fn route(&self) -> Option<&Route> {
        match self.delegated() {
            Self::Decision(x) => Some(&x.route),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_block_states_a_total_contract() {
        for block in BlockType::ALL {
            // A block that can be produced must be reachable: either it needs
            // nothing, or something else produces what it needs.
            for required in block.requires() {
                assert!(
                    BlockType::ALL
                        .iter()
                        .any(|candidate| candidate.produces().contains(required)),
                    "{block:?} requires {required:?}, which no block produces"
                );
            }
            // Anything invalidated must be something that exists.
            for lost in block.invalidates() {
                assert!(
                    BlockType::ALL
                        .iter()
                        .any(|candidate| candidate.produces().contains(lost)),
                    "{block:?} invalidates {lost:?}, which no block produces"
                );
            }
        }
    }

    /// `supplies` collapses `produces` to a single material for the renderer.
    /// That is only faithful while no block produces two things at once; if
    /// one ever does, the render policy would silently stop exhibiting it.
    #[test]
    fn no_block_produces_more_material_than_supplies_can_report() {
        for block in BlockType::ALL {
            assert!(
                block.produces().len() <= 1,
                "{block:?} produces {:?}; `supplies` can only report one",
                block.produces()
            );
            assert_eq!(
                block.supplies().is_some(),
                !block.produces().is_empty(),
                "{block:?}"
            );
        }
    }

    #[test]
    fn aggregate_is_the_only_non_step() {
        for block in BlockType::ALL {
            assert_eq!(
                block.is_pipeline_step(),
                block != BlockType::Aggregate,
                "{block:?}"
            );
        }
    }

    #[test]
    fn live_targets_are_the_types_a_projection_can_hold() {
        for block in BlockType::ALL {
            let contract = block.target_contract();
            if !contract.must_be_live() {
                continue;
            }
            for kind in contract.types {
                assert!(
                    matches!(
                        kind,
                        BlockType::Claim
                            | BlockType::Assumption
                            | BlockType::Hypothesis
                            | BlockType::Test
                            | BlockType::Decision
                    ),
                    "{block:?} requires a live {kind:?}, which no projection tracks"
                );
            }
        }
    }
}
