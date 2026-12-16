//! Reduce immutable page data away from the dispatcher. Only owner-dependent
//! reconciliation (live revisions, completion receipts and selection) needs the UI.

use super::App;
use super::ReplayKind;
use super::completion;
use crate::app_server_session::HistoryContent;
use crate::app_server_session::HistoryPage;
use crate::app_server_session::history_job::PageAdvance;
use crate::bottom_pane::Prompt;
use crate::chatwidget::ChatWidget;
use crate::history_cell;
use crate::history_cell::HistoryCell;
use crate::history_cell::ImagePathOrigin;
use crate::legacy_core::config::Config;
use crate::multi_agents::AgentMetadata;
use crate::thread_transcript::RawReasoningVisibility;
use crate::tui;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::ThreadItemPayload;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnStatus;
use codex_protocol::ThreadId;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

pub(super) struct Projector {
    pub(super) config: Box<Config>,
    agents: Arc<HashMap<ThreadId, AgentMetadata>>,
    origin: ImagePathOrigin,
}

pub(super) struct Projection {
    pub(super) hidden: Vec<(String, String)>,
    pub(super) responses: Vec<String>,
    pub(super) content: Content,
}

pub(super) enum Content {
    Failures(Vec<Arc<dyn HistoryCell>>),
    Items {
        prompts: Vec<Prompt>,
        annotations: Vec<ThreadItem>,
        groups: Vec<Group>,
    },
}

pub(super) struct Group {
    pub(super) cells: Vec<Arc<dyn HistoryCell>>,
    pub(super) boundary: Option<usize>,
}

impl Projector {
    pub(super) fn capture(app: &App) -> Self {
        Self {
            config: Box::new(app.config.clone()),
            agents: Arc::clone(&app.chat_widget.collab_agent_metadata),
            origin: if app.app_server_target.uses_remote_workspace() {
                ImagePathOrigin::Remote
            } else {
                ImagePathOrigin::Local
            },
        }
    }

    pub(super) fn project(
        &self,
        thread_id: ThreadId,
        cwd: &Path,
        window: super::window::Window<'_>,
        page: HistoryContent,
    ) -> Projection {
        let turns = window.heads;
        let hidden = hidden_review_item_ids(window);
        // The retained suffix already owns its answer receipts; only a turn
        // touched by this page can have acquired a terminal item.
        let affected: HashSet<&str> = match &page {
            HistoryPage::Items(items) => items.iter().map(|entry| entry.turn_id.as_str()).collect(),
            HistoryPage::Turns(turns) => turns.iter().map(|turn| turn.id.as_str()).collect(),
        };
        let responses = turns
            .iter()
            .enumerate()
            .filter(|(_, turn)| affected.contains(turn.id.as_str()))
            .filter_map(|(index, turn)| {
                crate::transcript_view::dialogue::final_in(turn, window.items(index))
            })
            .map(str::to_owned)
            .collect();
        let content = match page {
            HistoryPage::Turns(turns) => Content::Failures(
                turns
                    .iter()
                    .filter_map(history_cell::FailedTurnCell::from_turn)
                    .map(|failure| Arc::new(failure) as Arc<dyn HistoryCell>)
                    .collect(),
            ),
            HistoryPage::Items(items) => {
                let prompts = ChatWidget::earlier_prompts(&items, &hidden);
                let visibility = if self.config.show_raw_agent_reasoning {
                    RawReasoningVisibility::Visible
                } else {
                    RawReasoningVisibility::Hidden
                };
                let mut groups = Vec::new();
                for (range, boundary) in completion::group_window(&items, window) {
                    let mut cells = Vec::new();
                    // A hidden review prompt still divides adjacent tool groups.
                    for visible in items[range].split(|item| hidden.contains(&item.key())) {
                        cells.extend(crate::thread_transcript::project_items(
                            Some(thread_id),
                            cwd,
                            visible
                                .iter()
                                .map(|entry| (Some(entry.turn_id.as_str()), entry.item.clone())),
                            visibility,
                            Some(&self.config),
                            &|id| self.agents.get(&id).cloned().unwrap_or_default(),
                            self.origin,
                        ));
                    }
                    groups.push(Group { cells, boundary });
                }
                let annotations = items
                    .into_iter()
                    .map(|entry| entry.item)
                    .filter(|item| {
                        matches!(
                            item.payload.native_item(),
                            ThreadItemPayload::ToolOutputTokens { .. }
                                | ThreadItemPayload::ToolInput(_)
                                | ThreadItemPayload::StepAdmission(_)
                        )
                    })
                    .collect();
                Content::Items {
                    prompts,
                    annotations,
                    groups,
                }
            }
        };
        Projection {
            hidden: hidden
                .into_iter()
                .map(|(turn, item)| (turn.to_owned(), item.to_owned()))
                .collect(),
            responses,
            content,
        }
    }
}

impl Projection {
    pub(super) fn stamp(&mut self, advance: &PageAdvance) {
        if let Content::Items { groups, .. } = &mut self.content {
            for group in groups {
                advance.stamp(&mut group.cells);
            }
        }
    }
}

/// Classify internal review prompts across page boundaries before rendering any older items.
pub(super) fn hidden_review_item_ids(window: super::window::Window<'_>) -> HashSet<(&str, &str)> {
    let turns = window.heads;
    let mut hidden = HashSet::new();
    let mut review_mode = false;
    for (index, turn) in turns.iter().enumerate() {
        let hidden_nested_review_turn = index
            .checked_sub(/*rhs*/ 1)
            .and_then(|previous| turns.get(previous))
            .is_some_and(|previous| {
                crate::app_backtrack::hidden_review_pair(
                    previous,
                    turn,
                    window.items(index - 1).map(|item| &item.payload),
                    window.items(index).map(|item| &item.payload),
                )
            });
        for item in window.items(index) {
            match &item.payload {
                ThreadItemPayload::EnteredReviewMode { .. } => review_mode = true,
                ThreadItemPayload::ExitedReviewMode { .. } => review_mode = false,
                ThreadItemPayload::UserMessage { .. }
                    if review_mode || hidden_nested_review_turn =>
                {
                    hidden.insert((turn.id.as_str(), item.id()));
                }
                _ => {}
            }
        }
    }
    hidden
}

impl App {
    /// Resolve only the decisions that depend on the current view. A side pane
    /// may have taken focus while its page was being prepared.
    pub(super) fn seat_history_cells(
        &mut self,
        tui: &mut tui::Tui,
        has_older_items: bool,
        thread_id: ThreadId,
        turns: Option<&[Turn]>,
        projection: Projection,
    ) -> Vec<Arc<dyn HistoryCell>> {
        let parked = (self.chat_widget.thread_id() != Some(thread_id)
            && self.side_companions.contains_key(&thread_id))
        .then_some(thread_id);
        let hidden = projection
            .hidden
            .iter()
            .map(|(turn, item)| (turn.as_str(), item.as_str()))
            .collect();
        self.remove_hidden_review_cells(tui, &hidden, thread_id);
        for id in projection.responses {
            self.history_projection_view(parked)
                .record_final_response(id);
        }
        let (prompts, annotations, groups) = match projection.content {
            Content::Failures(mut cells) => {
                if parked.is_none() {
                    self.reseat_history_failures(tui, &mut cells);
                }
                return cells;
            }
            Content::Items {
                prompts,
                annotations,
                groups,
            } => (prompts, annotations, groups),
        };
        if parked.is_none() {
            self.advance_prompt_recall(has_older_items, prompts, &hidden);
        }
        for item in annotations {
            match item.payload.native_item() {
                ThreadItemPayload::ToolOutputTokens {
                    id,
                    call_id,
                    tokens,
                } => {
                    self.history_projection_view(parked)
                        .record_tool_output_tokens(id.clone(), call_id.clone(), *tokens);
                }
                ThreadItemPayload::ToolInput(input) => {
                    self.repair_question_history(tui, thread_id, input);
                    self.history_projection_view(parked)
                        .record_tool_input(input.clone());
                }
                ThreadItemPayload::StepAdmission(_) => {
                    self.history_projection_view(parked)
                        .record_step_admission(item);
                }
                _ => {}
            }
        }
        let mut cells = Vec::new();
        for group in groups {
            for cell in group.cells {
                if parked.is_none()
                    && (cell.as_any().is::<history_cell::CodeModeWaitCell>()
                        || cell
                            .as_any()
                            .downcast_ref::<history_cell::CodeModeCell>()
                            .is_some_and(|block| block.owner().is_some()))
                {
                    self.admit_code_mode_page_cell(tui, cell, &mut cells);
                } else {
                    cells.push(cell);
                }
            }
            if let Some(turn) = group.boundary.and_then(|index| turns?.get(index)) {
                if turn.status == TurnStatus::Interrupted
                    && !self.side_threads.contains_key(&thread_id)
                {
                    cells.push(Arc::new(history_cell::InterruptionNotice));
                }

                if let Some(failure) = history_cell::FailedTurnCell::from_turn(turn) {
                    cells.push(Arc::new(failure));
                } else if turn.status == TurnStatus::Completed {
                    let completion = if let Some(pane) =
                        parked.and_then(|id| self.side_companions.get_mut(&id))
                    {
                        history_cell::FinalMessageSeparator::from_turn_once(
                            turn,
                            &mut pane.display.rendered_completion_turn_ids,
                            None,
                            None,
                        )
                    } else {
                        self.chat_widget
                            .completion_cell(turn, Some(ReplayKind::ResumeInitialMessages))
                    };
                    if let Some(completion) = completion {
                        cells.push(Arc::new(completion));
                    }
                }
            }
        }
        let retained = parked
            .and_then(|id| {
                self.side_companions
                    .get(&id)
                    .map(|pane| pane.cells.as_slice())
            })
            .unwrap_or(&self.transcript_cells);
        if cells
            .iter()
            .any(|cell| cell.as_any().is::<history_cell::ThoughtCell>())
        {
            let existing = retained
                .iter()
                .filter_map(|cell| cell.as_any().downcast_ref::<history_cell::ThoughtCell>())
                .map(|thought| thought.id.as_str())
                .collect::<HashSet<_>>();
            cells.retain(|cell| {
                cell.as_any()
                    .downcast_ref::<history_cell::ThoughtCell>()
                    .is_none_or(|thought| !existing.contains(thought.id.as_str()))
            });
        }
        if parked.is_none() {
            self.reseat_history_failures(tui, &mut cells);
        }
        self.history_projection_view(parked)
            .seat_thoughts(&mut cells);
        cells
    }
}
