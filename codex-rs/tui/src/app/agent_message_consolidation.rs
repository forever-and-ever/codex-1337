//! Transcript consolidation for finalized streaming agent messages.
//!
//! During streaming, the chat widget emits transient `AgentMessageCell`s so it
//! can animate stable lines into scrollback while keeping the active mutable
//! tail in the bottom pane. Once the answer finishes, the app replaces that
//! stream with a single source-backed `AgentMarkdownCell`, keeping interleaved
//! notices after the answer in their original order. This makes the
//! transcript the canonical owner of the raw markdown source used for future
//! resize re-renders. The retained view preserves its displayed revision before that
//! replacement, then repaints without replaying terminal scrollback.

mod continuations;

use std::sync::Arc;

use color_eyre::eyre::Result;

use super::App;
use super::transcript_splice::TranscriptSplice;
use crate::app_event::ConsolidationScrollbackReflow;
use crate::history_cell;
use crate::history_cell::HistoryCell;
use crate::pager_overlay::Overlay;
use crate::tui;

impl App {
    pub(super) fn handle_consolidate_agent_message(
        &mut self,
        tui: &mut tui::Tui,
        source: history_cell::AgentMarkdownCell,
        emitted_cells: usize,
        scrollback_reflow: ConsolidationScrollbackReflow,
        deferred_history_cell: Option<Box<dyn HistoryCell>>,
    ) -> Result<()> {
        // Some finalize paths must preserve a last provisional stream cell long
        // enough for queue ordering, then fold it into the canonical
        // source-backed cell during consolidation.
        if let Some(cell) = deferred_history_cell {
            let cell: Arc<dyn HistoryCell> = cell.into();
            if let Some(Overlay::Transcript(t)) = &mut self.overlay {
                t.insert_cell(cell.clone());
            }
            if !tui.is_owned_screen() {
                self.native_history.defer(&cell);
            }
            self.transcript_cells.push(cell);
        }

        // A notice may follow the last fragment or separate two fragments. Bound
        // the walk by what this controller emitted so an empty stream never
        // claims a previous interrupted answer.
        let is_fragment =
            |cell: &Arc<dyn HistoryCell>| cell.as_any().is::<history_cell::AgentMessageCell>();
        let mut start = self.transcript_cells.len();
        let mut end = start;
        let mut fragments = 0;
        for (index, cell) in self.transcript_cells.iter().enumerate().rev() {
            if fragments == emitted_cells
                || cell.as_any().is::<history_cell::AgentMarkdownCell>()
                || cell.as_any().is::<history_cell::UserHistoryCell>()
                || cell.as_any().is::<history_cell::FinalMessageSeparator>()
            {
                break;
            }
            if is_fragment(cell) {
                if fragments == 0 {
                    end = index + 1;
                }
                start = index;
                fragments += 1;
                if !cell.is_stream_continuation() {
                    break;
                }
            }
        }

        if fragments == 0 {
            return self.maybe_finish_stream_reflow(tui);
        }

        let mut consolidated = source;
        consolidated.timestamp = self.transcript_cells[start]
            .as_any()
            .downcast_ref::<history_cell::AgentMessageCell>()
            .and_then(|cell| cell.timestamp);
        let consolidated: Arc<dyn HistoryCell> = Arc::new(consolidated);
        let retained: Vec<_> = self.transcript_cells[start..end]
            .iter()
            .filter(|cell| !is_fragment(cell))
            .cloned()
            .collect();
        let cells = std::iter::once(consolidated.clone())
            .chain(retained.iter().cloned())
            .collect();
        let printed_notice = !tui.is_owned_screen()
            && retained.iter().any(|cell| {
                !cell
                    .display_hyperlink_lines_for_mode(
                        self.chat_widget
                            .history_wrap_width(tui.terminal.last_known_screen_size.width),
                        self.chat_widget.history_render_mode(),
                    )
                    .is_empty()
            });
        self.commit_transcript_splice(
            tui,
            TranscriptSplice::Members {
                range: start..end,
                cells,
                retained,
            },
        );

        let reflow = if printed_notice && !self.native_history.contains(&consolidated) {
            ConsolidationScrollbackReflow::Required
        } else {
            scrollback_reflow
        };
        self.finish_agent_message_consolidation(tui, reflow)
    }

    pub(super) fn correct_flushed_agent_message(
        &mut self,
        tui: &mut tui::Tui,
        item: &(String, String),
        mut replacement: history_cell::AgentMarkdownCell,
        preserve_scrollback: bool,
    ) -> Result<()> {
        let belongs = |cell: &Arc<dyn HistoryCell>| {
            cell.as_any()
                .downcast_ref::<history_cell::AgentMarkdownCell>()
                .is_some_and(|cell| cell.interrupted_item.as_ref() == Some(item))
        };
        let hidden = replacement.copy_source() == Some("");
        let Some(start) = self.transcript_cells.iter().position(belongs) else {
            if !hidden {
                self.insert_history_cell(tui, Box::new(replacement));
            }
            return Ok(());
        };
        let end = self
            .transcript_cells
            .iter()
            .rposition(belongs)
            .unwrap_or(start)
            + 1;
        let retained: Vec<_> = self.transcript_cells[start..end]
            .iter()
            .filter(|cell| !belongs(cell))
            .cloned()
            .collect();
        replacement.timestamp = self.transcript_cells[start]
            .as_any()
            .downcast_ref::<history_cell::AgentMarkdownCell>()
            .and_then(|cell| cell.timestamp)
            .or(replacement.timestamp);
        let cells = (!hidden)
            .then(|| Arc::new(replacement) as Arc<dyn HistoryCell>)
            .into_iter()
            .chain(retained.iter().cloned())
            .collect();
        self.commit_transcript_splice(
            tui,
            TranscriptSplice::Members {
                range: start..end,
                cells,
                retained,
            },
        );
        if !preserve_scrollback || tui.is_owned_screen() {
            self.finish_agent_message_consolidation(tui, ConsolidationScrollbackReflow::Required)?;
        }
        Ok(())
    }

    fn finish_agent_message_consolidation(
        &mut self,
        tui: &mut tui::Tui,
        scrollback_reflow: ConsolidationScrollbackReflow,
    ) -> Result<()> {
        if tui.is_owned_screen() {
            self.transcript_reflow.clear_pending_reflow();
            self.transcript_reflow.clear_stream_flags();
            tui.frame_requester().schedule_frame();
            return Ok(());
        }
        match scrollback_reflow {
            ConsolidationScrollbackReflow::IfResizeReflowRan => {
                self.maybe_finish_stream_reflow(tui)?;
            }
            ConsolidationScrollbackReflow::Required => {
                self.finish_required_stream_reflow(tui);
            }
        }

        Ok(())
    }
}
