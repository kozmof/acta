//! Acta's pure trusted kernel. This crate deliberately performs no I/O.
mod actum;
mod apply;
mod artifact;
mod block;
mod context;
mod fold;
mod projection;
mod validate;
mod version;

pub use actum::*;
pub use apply::*;
pub use artifact::*;
pub use block::*;
pub use context::*;
pub use fold::*;
pub use projection::*;
pub use validate::*;
pub use version::*;

