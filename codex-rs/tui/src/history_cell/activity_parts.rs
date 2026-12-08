//! Independent disclosures within one tool entry. Targets survive wrapping and completion.

use super::ActivityDisclosure;
use crate::terminal_hyperlinks::HyperlinkLine;

mod fold_state;
pub(crate) use fold_state::FoldGroup;
pub(crate) use fold_state::FoldScope;
pub(crate) use fold_state::FoldState;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum FoldTarget {
    #[default]
    Activity,
    Part(String),
    GroupedPart {
        id: String,
        group: FoldGroup,
    },
    Thought(Vec<String>),
    OutputMode(super::output_provenance::OutputMode),
    PlanView(crate::transcript_view::PlanView),
    Invocation {
        call_id: String,
        action: super::invocation::Action,
    },
}

impl FoldTarget {
    pub(crate) fn ids(&self, activity: &[String]) -> Vec<String> {
        match self {
            Self::Activity | Self::OutputMode(_) | Self::PlanView(_) => activity.to_vec(),
            Self::Part(id) | Self::GroupedPart { id, .. } => vec![id.clone()],
            Self::Thought(ids) => ids.clone(),
            Self::Invocation { call_id, .. } => vec![call_id.clone()],
        }
    }

    pub(crate) fn same_control(&self, other: &Self) -> bool {
        use super::invocation::Action;
        match (self, other) {
            (
                Self::Invocation {
                    call_id: left,
                    action: Action::Toggle(a, _),
                },
                Self::Invocation {
                    call_id: right,
                    action: Action::Toggle(b, _),
                },
            ) => left == right && a == b,
            _ => self == other,
        }
    }
}

#[derive(Clone)]
pub(crate) struct PartControl {
    pub(crate) id: String,
    pub(crate) line: usize,
    pub(crate) expanded: bool,
    pub(crate) group: FoldGroup,
}

#[derive(Clone, Default)]
pub(crate) struct ActivityParts {
    pub(crate) lines: Vec<HyperlinkLine>,
    pub(crate) header: Option<ActivityHeader>,
    pub(crate) output: Option<ActivityDisclosure>,
    pub(crate) controls: Vec<PartControl>,
}

/// Inline output-control anchor supplied by the header's owner.
#[derive(Clone, Copy)]
pub(crate) struct ActivityHeader {
    /// Byte offset in selectable header source, excluding synthetic marker/timestamp prefixes.
    pub(crate) source_offset: usize,
    /// Clipping an invocation can reveal more arguments; a fixed label cannot.
    pub(crate) expand_on_truncation: bool,
}

impl ActivityHeader {
    pub(crate) fn at_end(line: &ratatui::text::Line<'_>) -> Self {
        Self {
            source_offset: line.spans.iter().map(|span| span.content.len()).sum(),
            expand_on_truncation: true,
        }
    }
}
