//! Acta's pure trusted kernel. This crate deliberately performs no I/O.
mod actum;
mod apply;
mod artifact;
mod block;
mod context;
mod contract;
mod decode;
mod diff;
mod evaluation;
mod fold;
mod integrity;
mod projection;
mod render;
mod validate;
mod version;

pub use actum::{
    identified, input_hash, ActId, Actum, ComposedStep, Execution, InputIdentity, InputKind,
    Metadata, ProducerKind, StageVersions, ToolCall,
};
pub use apply::{
    apply, apply_actum, apply_effective_actum, mark_superseded, IncrementalApplyError,
};
pub use artifact::{
    Aggregate, Artifact, Assumption, Claim, ConcreteCase, CounterExample, Critique, Decision,
    Evidence, EvidenceSource, Hypothesis, Outcome, Output, Route, Severity, Strategy, Test,
    Thought,
};
pub use block::{BlockType, Role};
pub use context::{Context, Exhibit, ExhibitRole, Move};
pub use contract::{legal_target, Liveness, Material, TargetContract};
pub use decode::{decode_and_validate, decode_value};
pub use diff::{diff_projection, ProjectionDiff};
pub use evaluation::{
    analyze_vote, evaluate_actum_branch_performance, evaluate_branches, evaluate_trace,
    vote_winner, ActumBranchPerformance, BranchEvaluation, BranchQuality, StageEvaluation,
    StageKey, TraceEvaluation, VoteAnalysis,
};
pub use fold::{
    parent_path, project, project_ablated, project_at, reachable, reachable_borrowed,
    structural_cone, vote_pivotality, FoldError, TraceView,
};
pub use integrity::{verify_actum, IntegrityError};
pub use projection::{Active, Closed, Control, Projection, ReadOnly};
pub use render::{
    extend_with_siblings, render_trace_budgeted, render_trace_versioned, RenderTraceError,
    UnsupportedRenderPolicy,
};
pub use validate::{is_ancestor, precondition_satisfied, validate, Reject, ValidationView};
pub use version::{
    apply_version, block_schema, canonical_hash, canonical_json, APPLY_SEMANTIC_VERSION,
};

pub const RENDER_POLICY_VERSION: &str = "ancestor-material-v3-budgeted";
pub const SERIALIZE_TEMPLATE_VERSION: &str = "artifact-wire-json-v2";
pub const PARSE_VERSION: &str = "serde-json-v2";
pub const VALIDATE_VERSION: &str = "spec-v3.0-v4";
