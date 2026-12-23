//! Thread replay rendering for `ChatWidget`.
//!
//! This module rehydrates turns and items into transcript state while avoiding
//! live-only side effects. An in-progress snapshot does not carry reasoning completion
//! state: keep its trailing reasoning provisional until live events identify the next item.

use super::*;

impl ChatWidget {
    /// Restores the active typed reasoning item after a thread switch or session refresh.
    /// Its completion carries the full summary if the bounded event buffer lost earlier deltas.
    pub(crate) fn restore_active_reasoning_item(
        &mut self,
        started: codex_app_server_protocol::ItemStartedNotification,
        parts: Option<(Vec<String>, Vec<String>)>,
    ) {
        let turn_id = started.turn_id;
        let ThreadItemPayload::Reasoning {
            id,
            summary,
            content,
        } = started.item.payload
        else {
            return;
        };
        self.remember_typed_reasoning_item(turn_id, &id);
        self.on_reasoning_item_started(id);
        self.replace_reasoning_parts(summary, content);
        if let Some((summary, content)) = parts {
            self.replace_reasoning_parts(summary, content);
        }
    }

    /// The first reasoning update after resume can arrive without an item/started event.
    /// Returns false for unrelated reasoning while waiting for the resumed turn's first update.
    pub(super) fn recover_resumed_reasoning(&mut self, notification: &ServerNotification) -> bool {
        let Some(resumed_turn_id) = self.status_state.reasoning_resume_turn_id.clone() else {
            return true;
        };
        let (turn_id, item_id) = match notification {
            ServerNotification::ReasoningSummaryTextDelta(delta) => {
                (&delta.turn_id, &delta.item_id)
            }
            ServerNotification::ReasoningTextDelta(delta) => (&delta.turn_id, &delta.item_id),
            ServerNotification::ReasoningSummaryPartAdded(part) => (&part.turn_id, &part.item_id),
            ServerNotification::ItemCompleted(
                codex_app_server_protocol::ItemCompletedNotification {
                    turn_id,
                    item:
                        codex_app_server_protocol::ThreadItem {
                            payload: ThreadItemPayload::Reasoning { id, .. },
                            ..
                        },
                    ..
                },
            ) => (turn_id, id),
            ServerNotification::ItemStarted(item)
                if resumed_turn_id == item.turn_id
                    && !matches!(item.item.payload, ThreadItemPayload::UserMessage { .. })
                    && self.status_state.reasoning_item_id.as_deref() != Some(item.item.id()) =>
            {
                // A new item closes a trailing snapshot that was already complete at resume.
                self.on_agent_reasoning_final();
                return true;
            }
            _ => return true,
        };
        if resumed_turn_id != *turn_id
            || self.is_realtime_delegated_reasoning_item(turn_id, item_id)
        {
            return false;
        }
        self.restore_active_reasoning_item(
            codex_app_server_protocol::ItemStartedNotification::new(
                self.thread_id.map(|id| id.to_string()).unwrap_or_default(),
                turn_id.clone(),
                ThreadItemPayload::Reasoning {
                    id: item_id.clone(),
                    summary: Vec::new(),
                    content: Vec::new(),
                },
                /*started_at_ms*/ 0,
            ),
            /*parts*/ None,
        );
        true
    }

    /// Flush prior activity before live or replayed assistant text.
    pub(super) fn prepare_assistant_message(&mut self) {
        self.flush_unified_exec_wait_streak();
        self.flush_active_cell();
    }

    pub(crate) fn replay_backend_thread_turns(
        &mut self,
        turns: Vec<Turn>,
        replay_kind: ReplayKind,
        _target: &crate::AppServerTarget,
    ) {
        self.replay_thread_turns(turns, replay_kind);
    }

    /// Replay a subset of initial events into the UI to seed the transcript when
    /// resuming an existing session. This approximates the live event flow and
    /// is intentionally conservative: only safe-to-replay items are rendered to
    /// avoid triggering side effects. Event ids are passed as `None` to
    /// distinguish replayed events from live ones.
    pub(crate) fn replay_thread_turns(&mut self, turns: Vec<Turn>, replay_kind: ReplayKind) {
        self.turn_lifecycle.has_turn_history |= !turns.is_empty();
        if !turns.is_empty() || matches!(replay_kind, ReplayKind::ThreadSnapshot) {
            self.bottom_pane.dismiss_composer_sparkle();
        }
        if matches!(replay_kind, ReplayKind::ThreadSnapshot) && !turns.is_empty() {
            self.warning_display_state.startup_complete = true;
        }
        let latest_turn_id = turns.last().map(|turn| turn.id.clone());
        let hidden_nested_review_turns = std::iter::once(/*value*/ false)
            .chain(turns.windows(/*size*/ 2).map(|turns| {
                crate::app_backtrack::is_hidden_nested_review_turn(&turns[0], &turns[1])
            }))
            .collect::<Vec<_>>();
        for (turn, hidden_nested_review_turn) in turns.into_iter().zip(hidden_nested_review_turns) {
            self.restore_realtime_transcripts_before_turn(&turn.id);
            // Defer terminal transcript rows until their page loads. Active
            // turns must restore their lifecycle even before any items are available.
            if matches!(turn.status, TurnStatus::Completed | TurnStatus::Interrupted)
                && turn.items_view == codex_app_server_protocol::TurnItemsView::NotLoaded
                && turn.items.is_empty()
            {
                continue;
            }
            let Turn {
                id: turn_id,
                client_turn_id,
                root_turn_id,
                items,
                status,
                mut error,
                started_at,
                completed_at,
                duration_ms,
                ..
            } = turn;
            let delegated = items.iter().any(|item| {
                matches!(&item.payload, ThreadItemPayload::UserMessage { content, .. }
                    if realtime::realtime_delegation_input(content).is_some())
            });
            if matches!(status, TurnStatus::InProgress) {
                if delegated {
                    self.remember_realtime_delegated_reasoning_turn(&turn_id);
                }
                self.warning_display_state.startup_complete = true;
                self.turn_lifecycle.last_turn_id = Some(turn_id.clone());
                self.last_non_retry_error = None;
                self.on_replayed_task_started(started_at);
                self.turn_lifecycle.running_from_history = true;
            }
            let trailing_reasoning_id = (status == TurnStatus::InProgress)
                .then(|| items.last())
                .flatten()
                .and_then(|item| match &item.payload {
                    ThreadItemPayload::Reasoning { id, .. } => Some(id.clone()),
                    _ => None,
                });
            let mut replaying_delegation = false;
            for entry in items {
                let started_at_ms = entry.started_at_ms;
                let completed_at_ms = entry.completed_at_ms;
                let item = entry.payload;
                if matches!(&item, ThreadItemPayload::UserMessage { content, .. }
                    if realtime::realtime_delegation_input(content).is_some())
                {
                    replaying_delegation = true;
                }
                // Voice can steer a typed turn already in progress. Its earlier
                // commentary and reasoning still belong to the typed request.
                if replaying_delegation && realtime::is_private_realtime_agent_item(&item) {
                    continue;
                }
                if hidden_nested_review_turn
                    && matches!(item, ThreadItemPayload::UserMessage { .. })
                {
                    continue;
                }
                if trailing_reasoning_id.as_deref() == Some(item.id())
                    && let ThreadItemPayload::Reasoning {
                        id,
                        summary,
                        content,
                    } = item
                {
                    self.restore_active_reasoning_item(
                        codex_app_server_protocol::ItemStartedNotification::new(
                            self.thread_id.map(|id| id.to_string()).unwrap_or_default(),
                            turn_id.clone(),
                            ThreadItemPayload::Reasoning {
                                id,
                                summary: Vec::new(),
                                content: Vec::new(),
                            },
                            started_at_ms.unwrap_or_default(),
                        ),
                        Some((summary, content)),
                    );
                } else {
                    self.handle_thread_item(
                        ThreadItem {
                            payload: item,
                            started_at_ms,
                            completed_at_ms,
                        },
                        turn_id.clone(),
                        ThreadItemRenderSource::Replay(replay_kind),
                    );
                }
            }
            let status = if hidden_nested_review_turn {
                TurnStatus::Completed
            } else {
                status
            };
            // A crash can leave a review start in history without the corresponding exit.
            if status == TurnStatus::Interrupted {
                self.reset_review_mode();
            }
            if status == TurnStatus::InProgress {
                self.status_state.reasoning_resume_turn_id = Some(turn_id.clone());
            }
            // A resolved historical precaution must not clear the restored draft or input queue.
            if Some(&turn_id) != latest_turn_id.as_ref()
                && error.as_ref().is_some_and(|error| {
                    error.codex_error_info
                        == Some(AppServerCodexErrorInfo::MisalignmentPolicyViolation)
                })
            {
                error = None;
            }
            if hidden_nested_review_turn {
                self.turn_lifecycle
                    .rendered_completion_turn_ids
                    .insert(turn_id.clone(), /*v*/ true);
            }
            if matches!(
                status,
                TurnStatus::Completed | TurnStatus::Interrupted | TurnStatus::Failed
            ) {
                self.handle_turn_completed_notification(
                    TurnCompletedNotification {
                        thread_id: self.thread_id.map(|id| id.to_string()).unwrap_or_default(),
                        turn: Turn {
                            id: turn_id,
                            client_turn_id,
                            root_turn_id,
                            items_view: codex_app_server_protocol::TurnItemsView::NotLoaded,
                            items: Vec::new(),
                            status,
                            error,
                            started_at,
                            completed_at,
                            duration_ms,
                        },
                    },
                    Some(replay_kind),
                );
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn replay_thread_item(
        &mut self,
        item: ThreadItemPayload,
        turn_id: String,
        replay_kind: ReplayKind,
    ) {
        match item {
            ThreadItemPayload::CodeModeOwned(owned) => {
                self.admit_code_mode_snapshot(owned, turn_id);
            }
            item => self.handle_thread_item(
                codex_app_server_protocol::ThreadItem::untimed(item),
                turn_id,
                ThreadItemRenderSource::Replay(replay_kind),
            ),
        }
    }

    pub(super) fn handle_thread_item(
        &mut self,
        item: ThreadItem,
        turn_id: String,
        render_source: ThreadItemRenderSource,
    ) {
        let ThreadItem {
            payload: item,
            started_at_ms,
            completed_at_ms,
        } = item;
        let timestamp = if matches!(item, ThreadItemPayload::AgentMessage { .. }) {
            history_cell::HistoryTimestamp::response(started_at_ms, completed_at_ms)
        } else {
            completed_at_ms.and_then(history_cell::HistoryTimestamp::from_millis)
        };
        if let ThreadItemPayload::CodeModeOwned(owned) = item {
            self.admit_code_mode_snapshot(owned, turn_id);
            return;
        }
        let from_replay = render_source.is_replay();
        let replay_kind = render_source.replay_kind();
        match item {
            ThreadItemPayload::CodeModeOwned(_) => {
                unreachable!("owned items enter the scoped reducer")
            }
            ThreadItemPayload::CodeMode(item) => {
                self.flush_active_cell();
                self.add_to_history(history_cell::CodeModeFactCell(
                    item,
                    self.local_settings.tui.animations && self.local_settings.tui.effects.progress,
                ));
            }
            ThreadItemPayload::UserMessage {
                id,
                content,
                client_id,
                source_response_item_id,
            } => {
                if let Some(replies) = crate::async_question_reply::parse_input(&content) {
                    let ids = replies
                        .into_iter()
                        .map(|reply| reply.question_item_id)
                        .collect::<Vec<_>>();
                    let displayed_answer_changed =
                        self.bottom_pane.question_editor().resolve_answers(&ids);
                    if displayed_answer_changed && !self.bottom_pane.has_active_view() {
                        self.bottom_pane.key_chord_reset_requested = true;
                    }
                    self.refresh_pending_input_preview();
                    self.request_redraw();
                }
                self.on_committed_user_message(
                    &content,
                    crate::prompt_order::UserPromptIdentity::from_item(
                        Some(&turn_id),
                        &id,
                        client_id,
                        source_response_item_id,
                    ),
                    from_replay,
                    &turn_id,
                    timestamp,
                );
            }
            ThreadItemPayload::AgentMessage {
                file_environment,
                id,
                text,
                phase,
                memory_citation,
                delivery,
                questions,
                ..
            } => {
                if self.complete_realtime_delegated_agent_item(
                    &turn_id,
                    &ThreadItemPayload::AgentMessage {
                        file_environment: file_environment.clone(),
                        moderation: None,
                        id: id.clone(),
                        text: text.clone(),
                        phase: phase.clone(),
                        memory_citation: memory_citation.clone(),
                        delivery,
                        questions: questions.clone(),
                    },
                    from_replay,
                ) {
                    return;
                }
                if self.transcript.streaming_agent_item.as_ref() != Some(&id)
                    || self.transcript.agent_timestamp.is_none()
                {
                    self.transcript.agent_timestamp = timestamp;
                }
                self.on_agent_message_item_completed(
                    AgentMessageItem {
                        file_environment,
                        moderation: None,
                        id,
                        content: vec![AgentMessageContent::Text { text }],
                        phase,
                        memory_citation: memory_citation.map(|citation| {
                            codex_protocol::memory_citation::MemoryCitation {
                                entries: citation
                                    .entries
                                    .into_iter()
                                    .map(|entry| {
                                        codex_protocol::memory_citation::MemoryCitationEntry {
                                            path: entry.path,
                                            line_start: entry.line_start,
                                            line_end: entry.line_end,
                                            note: entry.note,
                                        }
                                    })
                                    .collect(),
                                rollout_ids: citation.thread_ids,
                            }
                        }),
                        delivery,
                        questions,
                    },
                    &turn_id,
                    from_replay,
                );
            }
            ThreadItemPayload::Plan { id, text } => self.on_plan_item_completed(id, text),
            item @ ThreadItemPayload::Thought { .. } => {
                // Reasoning has no live row; its disclosure owns formatting, not insertion probes.
                self.app_event_tx.send(AppEvent::InsertHistoryCell(Box::new(
                    history_cell::ThoughtCell::from_item(
                        ThreadItem {
                            payload: item,
                            started_at_ms,
                            completed_at_ms,
                        },
                        &self.config.cwd,
                    ),
                )));
            }
            item @ ThreadItemPayload::Preamble { .. } => {
                self.add_to_history(history_cell::PreambleCell::from_item(ThreadItem {
                    payload: item,
                    started_at_ms,
                    completed_at_ms,
                }));
            }
            ThreadItemPayload::Arrival(item) => {
                self.add_to_history(history_cell::ArrivalCell::new(item))
            }
            ThreadItemPayload::Reasoning {
                id,
                summary,
                content,
            } => {
                if from_replay {
                    self.on_reasoning_item_started(id);
                }
                self.replace_reasoning_parts(summary, content);
                self.on_agent_reasoning_final();
            }
            item @ ThreadItemPayload::CommandExecution {
                status: codex_app_server_protocol::CommandExecutionStatus::InProgress,
                ..
            } => self.on_command_execution_started(item, render_source),
            item @ ThreadItemPayload::CommandExecution {
                source: ExecCommandSource::Agent | ExecCommandSource::UnifiedExecStartup,
                status:
                    codex_app_server_protocol::CommandExecutionStatus::Completed
                    | codex_app_server_protocol::CommandExecutionStatus::Failed,
                ..
            } if from_replay => {
                self.finish_unified_exec_command(&item);
                self.handle_command_execution_completed_now(ThreadItem {
                    payload: item,
                    started_at_ms,
                    completed_at_ms,
                });
            }
            item @ ThreadItemPayload::CommandExecution { .. } => self
                .on_command_execution_completed(ThreadItem {
                    payload: item,
                    started_at_ms,
                    completed_at_ms,
                }),
            ThreadItemPayload::FileChange {
                id,
                changes,
                status: codex_app_server_protocol::PatchApplyStatus::InProgress,
            } => self.on_patch_apply_begin(id, file_update_changes_to_display(changes)),
            item @ ThreadItemPayload::FileChange { .. } => {
                self.on_file_change_completed(ThreadItem {
                    payload: item,
                    started_at_ms,
                    completed_at_ms,
                })
            }
            item @ ThreadItemPayload::McpToolCall {
                status: codex_app_server_protocol::McpToolCallStatus::InProgress,
                ..
            } => self.on_mcp_tool_call_started(item),
            item @ ThreadItemPayload::McpToolCall { .. } => {
                self.on_mcp_tool_call_completed(ThreadItem {
                    payload: item,
                    started_at_ms,
                    completed_at_ms,
                })
            }
            ThreadItemPayload::WebSearch(item) => {
                self.on_web_search_begin(item.id.clone());
                self.on_web_search_end(
                    item.id,
                    item.query,
                    item.action
                        .unwrap_or(codex_app_server_protocol::WebSearchAction::Other),
                    timestamp,
                );
            }
            ThreadItemPayload::ImageView { id, path } => {
                self.on_view_image_tool_call(id, path, timestamp);
            }
            ThreadItemPayload::ImageGeneration(item) => {
                self.on_image_generation_end(
                    item.id,
                    item.status,
                    item.revised_prompt,
                    item.saved_path,
                    timestamp,
                );
            }
            ThreadItemPayload::EnteredReviewMode { review, .. } => {
                if from_replay {
                    self.enter_review_mode_with_hint(review, /*from_replay*/ true);
                }
            }
            ThreadItemPayload::ExitedReviewMode { .. } => {
                self.exit_review_mode_after_item();
            }
            ThreadItemPayload::ContextCompaction { id } => {
                self.on_context_compaction_completed(&id, from_replay);
            }
            ThreadItemPayload::FunctionCallOutput {
                id,
                call_id,
                kind,
                name,
                namespace,
                output,
                ..
            } => {
                if let Some(cell) = crate::dynamic_tools::unsolicited_tool_output(
                    call_id.as_deref(),
                    kind,
                    &name,
                    namespace.as_deref(),
                    &output,
                ) {
                    self.add_boxed_history(cell);
                } else if let Some(cell) = history_cell::ToolOutputCell::from_output(
                    &id,
                    call_id.as_deref(),
                    &name,
                    namespace.as_deref(),
                    &output,
                ) {
                    self.add_to_history(cell);
                }
            }
            ThreadItemPayload::HookPrompt { .. } => {
                // A Stop hook continued the turn after the final answer hid the status row.
                if self.turn_lifecycle.agent_turn_running
                    && self.last_turn_id() == Some(turn_id.as_str())
                {
                    self.bottom_pane.ensure_status_indicator();
                }
            }
            ThreadItemPayload::ToolInput(input) => {
                if let Some(thread_id) = self.thread_id() {
                    self.app_event_tx
                        .send(AppEvent::RecordToolInput { thread_id, input });
                }
            }
            item @ ThreadItemPayload::StepAdmission(_) => {
                if let Some(thread_id) = self.thread_id() {
                    self.app_event_tx.send(AppEvent::RecordStepAdmission {
                        thread_id,
                        item: ThreadItem {
                            payload: item,
                            started_at_ms,
                            completed_at_ms,
                        },
                    });
                }
            }
            ThreadItemPayload::ToolOutputTokens {
                id,
                call_id,
                tokens,
            } => {
                if let Some(thread_id) = self.thread_id() {
                    self.app_event_tx.send(AppEvent::RecordToolOutputTokens {
                        thread_id,
                        id,
                        call_id,
                        tokens,
                    });
                }
            }
            ThreadItemPayload::CollabAgentToolCall {
                id,
                tool,
                status,
                sender_thread_id,
                receiver_thread_ids,
                prompt,
                model,
                reasoning_effort,
                agents_states,
                wait_completion,
            } => self.on_collab_agent_tool_call(
                ThreadItemPayload::CollabAgentToolCall {
                    id,
                    tool,
                    status,
                    sender_thread_id,
                    receiver_thread_ids,
                    prompt,
                    model,
                    reasoning_effort,
                    agents_states,
                    wait_completion,
                },
                timestamp,
            ),
            item @ ThreadItemPayload::SubAgentActivity { .. } => self.on_sub_agent_activity(item),
            item @ ThreadItemPayload::DynamicToolCall { .. } => self.on_dynamic_tool_item(item),
            ThreadItemPayload::Sleep(_) => {}
        }

        if matches!(replay_kind, Some(ReplayKind::ThreadSnapshot)) && turn_id.is_empty() {
            self.request_redraw();
        }
    }
}
