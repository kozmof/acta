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
mod validate;
mod version;

pub use actum::*;
pub use apply::*;
pub use artifact::*;
pub use block::*;
pub use context::*;
pub use contract::*;
pub use decode::*;
pub use diff::*;
pub use evaluation::*;
pub use fold::*;
pub use integrity::*;
pub use projection::*;
pub use validate::*;
pub use version::*;

pub const RENDER_POLICY_VERSION: &str = "ancestor-material-v3-budgeted";
pub const SERIALIZE_TEMPLATE_VERSION: &str = "artifact-wire-json-v2";
pub const PARSE_VERSION: &str = "serde-json-v2";
pub const VALIDATE_VERSION: &str = "spec-v3.0-v3";
