//! Client-side annotation of an immutable, completed plan item.
mod store;
mod view;

pub(crate) use store::ReviewKey;
pub(crate) use store::ReviewNote;
pub(crate) use store::feedback;
pub(crate) use store::load;
pub(crate) use store::save;
pub(crate) use view::ReviewView;

use crate::app::plan_review_selection::Selection;
use crate::backend_id::BackendId;
use crate::pager_overlay::StaticOverlay;
use crate::tui::Tui;
use crate::tui::TuiEvent;
use codex_protocol::ThreadId;
use std::fmt;
use uuid::Uuid;

pub(crate) enum Event {
    Select {
        backend_id: BackendId,
        thread_id: ThreadId,
    },
    Selection(Selection),
    Open {
        backend_id: BackendId,
        thread_id: ThreadId,
        item_id: String,
        markdown: String,
    },
    Loaded {
        instance: Uuid,
        key: ReviewKey,
        markdown: String,
        result: Result<Vec<ReviewNote>, String>,
    },
    Compared {
        instance: Uuid,
        result: Result<Option<crate::plan_diff::PlanDiff>, String>,
    },
    Save {
        key: ReviewKey,
        before: Vec<ReviewNote>,
        after: Vec<ReviewNote>,
    },
    Saved {
        instance: Uuid,
        result: Result<(), String>,
    },
    Send {
        key: ReviewKey,
        markdown: String,
        notes: Vec<ReviewNote>,
    },
}

// Review text is private input until the owner sends it.
impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Select { .. } => "Select",
            Self::Selection(_) => "Selection",
            Self::Open { .. } => "Open",
            Self::Loaded { .. } => "Loaded",
            Self::Compared { .. } => "Compared",
            Self::Save { .. } => "Save",
            Self::Saved { .. } => "Saved",
            Self::Send { .. } => "Send",
        })
    }
}

pub(crate) struct ReviewOverlay {
    pub(crate) instance: Uuid,
    pub(crate) backend: BackendId,
    pub(crate) phase: Phase,
    pub(crate) _history_lookup: tokio_util::sync::DropGuard,
}

pub(crate) enum Phase {
    Loading(Box<StaticOverlay>),
    Ready(Box<ReviewView>),
}

impl ReviewOverlay {
    pub(crate) fn handle_event(&mut self, tui: &mut Tui, event: TuiEvent) -> std::io::Result<()> {
        match &mut self.phase {
            Phase::Loading(view) => view.handle_event(tui, event),
            Phase::Ready(view) => view.handle_event(tui, event),
        }
    }

    pub(crate) fn is_done(&self) -> bool {
        match &self.phase {
            Phase::Loading(view) => view.is_done(),
            Phase::Ready(view) => view.is_done(),
        }
    }
}
