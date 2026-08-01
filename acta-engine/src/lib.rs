mod ablation;
mod aggregation;
mod analysis;
mod human;
mod pipeline;
mod proposal;
mod run;
mod scheduler;

pub use analysis::*;
pub use human::*;
pub use pipeline::*;
pub use scheduler::*;

use acta_boundary::ProduceError;
use acta_core::{BlockType, Reject};
use acta_store::StoreError;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Budget {
    max_acta: u64,
    /// Zero disables the monetary gate; actum and wall-clock gates remain.
    cost_ceiling_micros: u64,
    wall_clock: Duration,
    goto_iterations: u64,
}

impl Budget {
    pub fn bounded(
        max_acta: u64,
        cost_ceiling_micros: u64,
        wall_clock: Duration,
    ) -> Result<Self, EngineError> {
        if max_acta == 0 || wall_clock.is_zero() {
            return Err(EngineError::InvalidBudget);
        }
        Ok(Self {
            max_acta,
            cost_ceiling_micros,
            wall_clock,
            goto_iterations: max_acta,
        })
    }

    pub const fn max_acta(&self) -> u64 {
        self.max_acta
    }
    pub const fn cost_ceiling_micros(&self) -> u64 {
        self.cost_ceiling_micros
    }
    pub const fn wall_clock(&self) -> Duration {
        self.wall_clock
    }
    pub const fn goto_iterations(&self) -> u64 {
        self.goto_iterations
    }

    pub fn with_goto_iterations(mut self, limit: u64) -> Result<Self, EngineError> {
        if limit == 0 {
            return Err(EngineError::InvalidBudget);
        }
        self.goto_iterations = limit;
        Ok(self)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("pipeline is ill-typed at {0:?}")]
    IllTyped(BlockType),
    #[error("budget must be finite and non-zero")]
    InvalidBudget,
    #[error("budget exhausted")]
    BudgetExhausted,
    #[error(transparent)]
    Produce(#[from] ProduceError),
    #[error(transparent)]
    Reject(#[from] Reject),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("fan-out requires samples")]
    EmptyFanOut,
    #[error("invalid pipeline graph: {0}")]
    InvalidPipelineGraph(String),
    #[error("unknown branch: {0}")]
    UnknownBranch(String),
    #[error("recorded producer is unavailable for visibility re-execution: {0}")]
    ProducerUnavailable(String),
    #[error("system error: {0}")]
    System(String),
    #[error(transparent)]
    Fold(#[from] acta_core::FoldError),
}
