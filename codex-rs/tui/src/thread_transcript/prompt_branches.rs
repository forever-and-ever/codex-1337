use std::path::Path;
use std::sync::Arc;

use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::Turn;
use codex_protocol::ThreadId;

use super::RawReasoningVisibility;
use super::TranscriptCells;
use super::append_thread_items;
use crate::code_mode_transcript::Reducers;
use crate::history_cell::ImagePathOrigin;
use crate::history_cell::new_error_event;
use crate::legacy_core::config::Config;
use crate::multi_agents::AgentMetadata;

pub(crate) fn branch_turns_to_transcript_cells(
    thread_id: ThreadId,
    cwd: &Path,
    mut turns: Vec<Turn>,
    raw_reasoning_visibility: RawReasoningVisibility,
    config: Option<&Config>,
    metadata: &dyn Fn(ThreadId) -> AgentMetadata,
    image_origin: ImagePathOrigin,
) -> TranscriptCells {
    // Derive nested-review boundaries before removing any of their items.
    let hidden_nested = std::iter::once(false)
        .chain(
            turns
                .windows(2)
                .map(|pair| crate::app_backtrack::is_hidden_nested_review_turn(&pair[0], &pair[1])),
        )
        .collect::<Vec<_>>();
    let mut review = false;
    for (turn, hidden_nested) in turns.iter_mut().zip(hidden_nested) {
        turn.items.retain(|item| {
            match item.payload {
                ThreadItemPayload::EnteredReviewMode { .. } => review = true,
                ThreadItemPayload::ExitedReviewMode { .. } => review = false,
                ThreadItemPayload::UserMessage { .. } if review || hidden_nested => return false,
                _ => {}
            }
            true
        });
    }
    project_turns(
        Some(thread_id),
        cwd,
        turns,
        raw_reasoning_visibility,
        config,
        metadata,
        image_origin,
    )
}

pub(super) fn project_turns(
    thread_id: Option<ThreadId>,
    cwd: &Path,
    turns: Vec<Turn>,
    visibility: RawReasoningVisibility,
    config: Option<&Config>,
    metadata: &dyn Fn(ThreadId) -> AgentMetadata,
    image_origin: ImagePathOrigin,
) -> TranscriptCells {
    let mut cells = Vec::new();
    let mut owned = Reducers::default();
    for Turn {
        id, items, error, ..
    } in turns
    {
        append_thread_items(
            &mut cells,
            &mut owned,
            thread_id,
            cwd,
            items.into_iter().map(|item| (Some(id.as_str()), item)),
            visibility,
            config,
            metadata,
            image_origin,
        );
        if let Some(error) = error {
            cells.push(Arc::new(new_error_event(error.message)));
        }
    }
    cells
}

pub(crate) fn project_items<'a>(
    thread_id: Option<ThreadId>,
    cwd: &Path,
    items: impl IntoIterator<Item = (Option<&'a str>, ThreadItem)>,
    visibility: RawReasoningVisibility,
    config: Option<&Config>,
    metadata: &dyn Fn(ThreadId) -> AgentMetadata,
    image_origin: ImagePathOrigin,
) -> TranscriptCells {
    let mut cells = Vec::new();
    append_thread_items(
        &mut cells,
        &mut Reducers::default(),
        thread_id,
        cwd,
        items,
        visibility,
        config,
        metadata,
        image_origin,
    );
    cells
}
