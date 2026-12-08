//! Retained plan source; interrupted streams can reflow but cannot seed a comparison.

use super::ProposedPlanCell;

#[derive(Debug)]
pub(crate) enum PlanSource {
    Completed(String),
    Interrupted(String),
}

impl PlanSource {
    pub(crate) fn markdown(&self) -> &str {
        match self {
            Self::Completed(source) | Self::Interrupted(source) => source,
        }
    }

    pub(crate) fn completed(&self) -> Option<&str> {
        match self {
            Self::Completed(source) => Some(source),
            Self::Interrupted(_) => None,
        }
    }
}

impl ProposedPlanCell {
    pub(crate) fn completed_source(&self) -> Option<&str> {
        self.source.completed()
    }
}
