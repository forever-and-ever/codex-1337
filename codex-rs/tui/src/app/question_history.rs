//! Join blocking question captures across live delivery and reverse history pagination.

use super::App;
use super::transcript_splice::TranscriptSplice;
use crate::history_cell::HistoryCell;
use crate::history_cell::RequestUserInputResultCell;
use crate::tui::Tui;
use codex_protocol::ThreadId;
use codex_protocol::tool_input::ToolInput;
use std::sync::Arc;

impl App {
    pub(super) fn question_history_cell(&self, cell: Arc<dyn HistoryCell>) -> Arc<dyn HistoryCell> {
        let Some(id) = RequestUserInputResultCell::output_id(cell.as_ref()) else {
            return cell;
        };
        let Some(input) = self.transcript_view.tool_input(id) else {
            return cell;
        };
        // The answering TUI already emitted the human receipt: normal tool-output
        // reconciliation joins it. Never substitute reconstructed labels for its secret flags.
        if self.transcript_cells.iter().rev().any(|old| {
            RequestUserInputResultCell::in_cell(old.as_ref())
                .is_some_and(|r| r.call_id.as_deref() == Some(id))
        }) {
            return cell;
        }
        RequestUserInputResultCell::from_capture(input, &cell).unwrap_or(cell)
    }

    pub(super) fn repair_question_history(
        &mut self,
        tui: &mut Tui,
        thread: ThreadId,
        input: &ToolInput,
    ) {
        if !input.name.is_default_namespace() || input.name.name != "request_user_input" {
            return;
        }
        let parked = self.chat_widget.thread_id() != Some(thread);
        let cells = if parked {
            let Some(pane) = self.side_companions.get(&thread) else {
                return;
            };
            &pane.cells
        } else {
            &self.transcript_cells
        };
        let Some((index, replacement)) = cells.iter().enumerate().rev().find_map(|(i, old)| {
            RequestUserInputResultCell::from_capture(input, old).map(|cell| (i, cell))
        }) else {
            return;
        };
        let range = index..index + 1;
        let change = if parked {
            TranscriptSplice::Companion {
                thread_id: thread,
                range,
                cells: vec![replacement],
            }
        } else {
            TranscriptSplice::Revision {
                range,
                cell: replacement,
            }
        };
        self.commit_transcript_splice(tui, change);
    }
}
