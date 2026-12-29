use keel::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Refusal {
    pub(super) key: &'static str,
    pub(super) detail: String,
}

impl Refusal {
    pub(super) fn new(key: &'static str, detail: impl Into<String>) -> Self {
        Self {
            key,
            detail: detail.into(),
        }
    }
}

impl From<Refusal> for AgentOpError {
    fn from(refusal: Refusal) -> Self {
        Self::new(refusal.key, refusal.detail)
    }
}
