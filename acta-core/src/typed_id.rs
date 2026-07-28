use crate::ActId;
use std::marker::PhantomData;

/// Compile-time reference refinement for internal APIs. Serialization erases
/// this marker to the authoritative runtime `ActId`.
#[derive(Debug)]
pub struct TypedActId<B> {
    erased: ActId,
    marker: PhantomData<fn() -> B>,
}

impl<B> Clone for TypedActId<B> {
    fn clone(&self) -> Self {
        Self::new(self.erased.clone())
    }
}
impl<B> PartialEq for TypedActId<B> {
    fn eq(&self, other: &Self) -> bool {
        self.erased == other.erased
    }
}
impl<B> Eq for TypedActId<B> {}

impl<B> TypedActId<B> {
    pub fn new(erased: ActId) -> Self {
        Self {
            erased,
            marker: PhantomData,
        }
    }
    pub fn erase(&self) -> ActId {
        self.erased.clone()
    }
}

pub enum ClaimOrHypothesis {}
pub enum ClaimAssumptionOrHypothesis {}
pub enum TestOnly {}
pub enum DecisionOnly {}
