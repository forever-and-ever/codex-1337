//! App-owned transitions and draft recovery for ordered submission lanes.

use super::AbortOnDropHandle;
use super::App;
use super::AppCommand;
use super::AppEvent;
use super::AppRunControl;
use super::AppServerSession;
use super::Arc;
use super::ChatWidget;
use super::ConnectionMutation;
use super::ControlCompletion;
use super::ControlOperation;
use super::DraftDisposition;
use super::HashSet;
use super::LaneState;
use super::LocalThreadCompletion;
use super::Mutex;
use super::OperationLane;
use super::OperationOrigin;
use super::OperationReceipt;
use super::OperationScope;
use super::PendingSteerCancelAction;
use super::PendingSubmission;
use super::ReadyTurn;
use super::ReplacementContinuation;
use super::Result;
use super::ServerCompletion;
use super::ServerNotification;
use super::ServerOperation;
use super::SubagentTextSource;
use super::SubmissionDraft;
use super::SubmissionEvent;
use super::SubmissionFailure;
use super::SubmissionLane;
use super::SubmissionOutcome;
use super::SubmissionReceipt;
use super::SubmissionRequest;
use super::ThreadEventStore;
use super::ThreadId;
use super::ThreadInputState;
use super::ThreadMutation;
#[cfg(test)]
use super::ThreadStartSource;
use super::Turn;
use super::TurnObservation;
use super::TurnOrigin;
use super::TurnStartParams;
use super::TypedRequestError;
use super::UserTurnReplay;
use super::Uuid;
use super::VecDeque;
use super::WorkerRequest;
use super::dispatch::Destination;
use super::dispatch::Effect;
use super::dispatch::Failure;
use super::dispatch::Fence;
use super::dispatch::Retirement;
use super::dispatch::destination;
use super::recoverable_drafts;
use super::requests;
use super::tui;
use super::ui_requests;
use super::voice_preferences;
use super::worker;
use crate::chatwidget::UserMessage;
#[cfg(test)]
use std::time::Duration;

enum RecoveredInput {
    Submissions(Vec<SubmissionDraft>, DraftDisposition),
    Edits(Vec<UserMessage>),
}

impl RecoveredInput {
    fn park(self, input: &mut ThreadInputState) {
        match self {
            Self::Submissions(drafts, action) => input.recover_submission_drafts(drafts, action),
            Self::Edits(messages) => input.restore_submission_messages(messages),
        }
    }
}

enum RecoveryNotice {
    Rejected(String),
    Warning(String),
}
impl App {
    pub(in crate::app) fn note_submission_notification(
        &mut self,
        notification: &ServerNotification,
    ) {
        let ServerNotification::ModelSafetyBufferingUpdated(notification) =
            notification.native_notification()
        else {
            return;
        };
        let Ok(thread_id) = ThreadId::from_string(&notification.thread_id) else {
            return;
        };
        if let Some(lane) = self
            .server_operations
            .lanes
            .get_mut(&OperationLane::Thread(thread_id))
        {
            lane.active.buffering = Some(notification.clone());
        }
    }
    pub(in crate::app) fn refresh_submission_preview(&mut self) {
        let removal = self.server_operations.overview_removal();
        self.agents_overview
            .view_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .removal = removal;
        let preview = self.server_operations.preview(self.chat_widget.thread_id());
        self.chat_widget.update_submission_preview(preview);
    }

    pub(in crate::app) async fn user_turn_draft(
        &self,
        thread_id: ThreadId,
        op: &AppCommand,
    ) -> SubmissionDraft {
        if self.chat_widget.thread_id() == Some(thread_id) {
            self.chat_widget.submission_draft(op)
        } else if let Some(input) = self.agents_overview.input_states.get(&thread_id) {
            input.submission_draft(op)
        } else if let Some(channel) = self.thread_event_channels.get(&thread_id) {
            channel.store.lock().await.input_state.as_ref().map_or_else(
                || ChatWidget::submission_draft_from_op(op),
                |input| input.submission_draft(op),
            )
        } else {
            ChatWidget::submission_draft_from_op(op)
        }
    }

    pub(in crate::app) async fn enqueue_user_turn(
        &mut self,
        server: &AppServerSession,
        thread_id: ThreadId,
        op: AppCommand,
        params: TurnStartParams,
    ) -> Result<()> {
        let replay = UserTurnReplay::new(op)?;
        let op = replay.command();
        let draft = self.user_turn_draft(thread_id, op).await;
        let mut turn = ReadyTurn {
            origin: TurnOrigin::User(Box::new(replay)),
            params,
            draft,
        };
        if let TurnOrigin::User(replay) = &turn.origin
            && let Some(previous) = replay.replacement()
            && let Some(lane) = self
                .server_operations
                .lanes
                .get_mut(&OperationLane::Thread(thread_id))
            && let Some(waiting) =
                lane.waiting
                    .iter_mut()
                    .find_map(|entry| match &mut entry.request {
                        SubmissionRequest::Turn(turn)
                            if turn.draft.client_id == previous.client_user_message_id =>
                        {
                            Some(turn)
                        }
                        _ => None,
                    })
        {
            // The previous steer has not left this frontend. Replace it at its original FIFO slot.
            turn.params.input.clone_from(&previous.input);
            turn.draft = waiting.draft.clone().merge_waiting(turn.draft);
            turn.params.client_user_message_id = Some(turn.draft.client_id.clone());
            if let TurnOrigin::User(replay) = &mut turn.origin {
                replay.replace_waiting(&turn.draft, &turn.params.input);
            }
            **waiting = turn;
            if self.chat_widget.thread_id() == Some(thread_id) {
                self.chat_widget
                    .finish_pending_steer_replacement(/*replaced*/ true);
            }
            self.refresh_submission_preview();
            return Ok(());
        }
        self.enqueue_submission(server, thread_id, SubmissionRequest::Turn(Box::new(turn)));
        Ok(())
    }

    pub(in crate::app) fn enqueue_subagent_turn(
        &mut self,
        server: &AppServerSession,
        thread_id: ThreadId,
        expected_turn_id: Option<String>,
        input: Vec<codex_app_server_protocol::UserInput>,
        source: SubagentTextSource,
    ) {
        let client_id = Uuid::new_v4().to_string();
        let draft = ChatWidget::submission_draft_from_inputs(
            client_id.clone(),
            &input,
            source.message_source(),
        );
        let turn = ReadyTurn {
            origin: TurnOrigin::Subagent {
                expected_turn_id,
                source,
            },
            params: TurnStartParams {
                thread_id: thread_id.to_string(),
                client_user_message_id: Some(client_id),
                input,
                ..Default::default()
            },
            draft,
        };
        self.enqueue_submission(server, thread_id, SubmissionRequest::Turn(Box::new(turn)));
    }

    pub(in crate::app) async fn enqueue_steer_cancellation(
        &mut self,
        server: &AppServerSession,
        thread_id: ThreadId,
        client_id: String,
        action: PendingSteerCancelAction,
    ) {
        if self.server_operations.lanes.get(&OperationLane::Thread(thread_id)).is_some_and(|lane|
            std::iter::once(&lane.active).chain(&lane.waiting).any(|entry|
                matches!(&entry.request, SubmissionRequest::Cancel { client_id: pending, .. } if pending == &client_id)))
        {
            self.chat_widget.add_info_message("Pending steer cancellation is already in progress.".into(), /*hint*/ None);
            return;
        }
        let waiting = self
            .server_operations
            .lanes
            .get(&OperationLane::Thread(thread_id))
            .and_then(|lane| {
                lane.waiting
                    .iter()
                    .find(|entry| {
                        matches!(entry.request, SubmissionRequest::Turn(_))
                            && entry.client_id() == Some(client_id.as_str())
                    })
                    .map(|entry| entry.id)
            });
        if let Some(id) = waiting {
            self.handle_submission_event(
                server,
                SubmissionEvent::Edit {
                    thread_id,
                    id,
                    action,
                },
            )
            .await;
        } else {
            let draft = if self.chat_widget.thread_id() == Some(thread_id) {
                self.chat_widget.cancellation_draft(&client_id)
            } else if let Some(input) = self.agents_overview.input_states.get(&thread_id) {
                input.cancellation_draft(&client_id)
            } else if let Some(channel) = self.thread_event_channels.get(&thread_id) {
                channel
                    .store
                    .lock()
                    .await
                    .input_state
                    .as_ref()
                    .and_then(|input| input.cancellation_draft(&client_id))
            } else {
                None
            };
            self.enqueue_submission(
                server,
                thread_id,
                SubmissionRequest::Cancel {
                    client_id,
                    action,
                    draft: draft.map(Box::new),
                },
            );
        }
    }

    pub(in crate::app) fn enqueue_misalignment_continuation(
        &mut self,
        server: &AppServerSession,
        review: Arc<crate::chatwidget::MisalignmentReview>,
        params: TurnStartParams,
    ) {
        let thread_id = review.thread_id;
        self.enqueue_submission(
            server,
            thread_id,
            SubmissionRequest::Continuation {
                review,
                params: Box::new(params),
            },
        );
    }

    async fn finish_misalignment_continuation(
        &mut self,
        thread_id: ThreadId,
        submission: &PendingSubmission,
        turn: Turn,
    ) {
        let SubmissionRequest::Continuation { review, .. } = &submission.request else {
            unreachable!("continuation receipt without reviewed intent");
        };
        let mut store = submission.origin.thread().1.lock().await;
        if store
            .latest_turn_id
            .as_deref()
            .is_some_and(|latest| latest != review.turn_id && latest != turn.id)
        {
            return;
        }
        let observed = store.latest_turn_id.as_deref() == Some(turn.id.as_str());
        if !observed {
            store.set_active_turn_id(turn.id.clone());
        }
        drop(store);
        if self.chat_widget.thread_id() == Some(thread_id)
            && self.chat_widget.is_current_misalignment_review(review)
        {
            self.chat_widget.clear_misalignment_for_new_turn(
                &turn.id,
                crate::chatwidget::MisalignmentTurnSource::AcknowledgedContinuation,
            );
            if !observed {
                self.chat_widget.handle_server_notification(
                    ServerNotification::TurnStarted(
                        codex_app_server_protocol::TurnStartedNotification {
                            thread_id: thread_id.to_string(),
                            turn,
                        },
                    ),
                    None,
                );
            }
        }
    }

    pub(super) fn enqueue_submission(
        &mut self,
        server: &AppServerSession,
        thread_id: ThreadId,
        request: SubmissionRequest,
    ) {
        let origin = if matches!(&request, SubmissionRequest::Operation(operation) if matches!(&**operation, ServerOperation::Connection(_)))
        {
            OperationOrigin::Connection
        } else {
            OperationOrigin::Thread {
                thread_id,
                store: Arc::clone(&self.ensure_thread_channel(thread_id).store),
            }
        };
        self.enqueue_origin_submission(server, origin, request);
    }

    pub(in crate::app) fn enqueue_connection_operation(
        &mut self,
        server: &AppServerSession,
        operation: ServerOperation,
    ) {
        self.enqueue_origin_submission(
            server,
            OperationOrigin::Connection,
            SubmissionRequest::Operation(Box::new(operation)),
        );
    }
    #[expect(
        clippy::expect_used,
        reason = "The operation sequence cannot exhaust u64 within one frontend lifetime."
    )]
    fn enqueue_origin_submission(
        &mut self,
        server: &AppServerSession,
        origin: OperationOrigin,
        request: SubmissionRequest,
    ) {
        let key = match &request {
            SubmissionRequest::Operation(operation) => operation.lane(origin.scope()),
            _ => OperationLane::Thread(origin.thread().0),
        };
        if key == OperationLane::Exit && self.server_operations.lanes.contains_key(&key) {
            return;
        }
        let order = if let Some(SubmissionLane {
            active,
            state: LaneState::Applying { .. },
            ..
        }) = self.server_operations.lanes.get(&key)
        {
            // A dependent request retains its parent's barrier position.
            active.order
        } else {
            let order = self.server_operations.next_order;
            self.server_operations.next_order =
                order.checked_add(1).expect("operation sequence exhausted");
            order
        };
        let entry = PendingSubmission {
            id: Uuid::new_v4(),
            order,
            epoch: self.server_operations.epoch,
            origin,
            request,
            buffering: None,
        };
        if let Some(lane) = self.server_operations.lanes.get_mut(&key) {
            if let LaneState::Applying { followups } = &mut lane.state {
                lane.waiting.insert(*followups, entry);
                *followups += 1;
            } else {
                lane.waiting.push_back(entry);
            }
        } else {
            self.server_operations.lanes.insert(
                key,
                SubmissionLane {
                    active: entry,
                    state: LaneState::Queued,
                    waiting: VecDeque::new(),
                },
            );
        }
        self.drive_server_operations(server);
        self.refresh_submission_preview();
    }

    #[expect(
        clippy::expect_used,
        reason = "The selected queued lane remains owned until it is removed for dispatch."
    )]
    pub(in crate::app) fn drive_server_operations(&mut self, server: &AppServerSession) {
        let ledger = &self.server_operations;
        let ready: Vec<_> = ledger.lanes.iter()
            .filter(|(_,lane)| matches!(lane.state, LaneState::Queued))
            .filter_map(|(key,lane)| {
                let order = lane.active.order;
                let fence = match *key {
                    OperationLane::Exit
                    | OperationLane::Response(_)
                    | OperationLane::ThreadMetadata(_)
                    | OperationLane::BackgroundRemoval => Fence::Independent,
                    OperationLane::Control(id) => {
                        let stop = matches!(&lane.active.request, SubmissionRequest::Operation(op)
                            if matches!(&**op, ServerOperation::Control(ControlOperation::RealtimeStop { .. })));
                        Fence::Control {
                            earlier_start: stop && ledger.realtime_start_precedes(id, order),
                        }
                    }
                    OperationLane::Thread(id) | OperationLane::Realtime(id) => Fence::Thread {
                        barrier: self.connection_barrier_for(Some(id)),
                        predecessor: ledger.navigation.precedes_thread(id, order, ledger.epoch)
                            || (matches!(key, OperationLane::Realtime(_))
                                && ledger.realtime_stop_precedes(id, order)),
                    },
                    OperationLane::Connection => Fence::Connection {
                        navigation: ledger.navigation.precedes_barrier(order, ledger.epoch),
                        work: ledger.lanes.iter().any(|(other, prior)| {
                            matches!(other, OperationLane::Thread(_) | OperationLane::Realtime(_))
                                && prior.state.blocks_barrier(prior.active.order, order)
                        }),
                    },
                };
                lane.state.eligible(order, fence).then_some(*key)
            })
            .collect();
        for key in ready {
            let lane = self
                .server_operations
                .lanes
                .remove(&key)
                .expect("queued operation lane disappeared");
            self.start_submission(server, lane.active, lane.waiting);
        }
        self.drive_navigation_operation(server);
    }

    pub(super) fn start_submission(
        &mut self,
        server: &AppServerSession,
        active: PendingSubmission,
        waiting: VecDeque<PendingSubmission>,
    ) {
        let scope = active.origin.scope();
        let permitted = match &active.request {
            SubmissionRequest::Operation(operation) => match &**operation {
                ServerOperation::Control(ControlOperation::RealtimeStop { attempt_id }) => {
                    let thread_id = active.origin.thread().0;
                    self.voice_widget_for_thread(thread_id)
                        .is_none_or(|widget| widget.owns_realtime_attempt(thread_id, *attempt_id))
                }
                ServerOperation::Realtime(operation) => {
                    self.realtime_operation_is_current(active.origin.thread().0, operation)
                }
                _ => true,
            },
            _ => true,
        };
        if !permitted
            && let SubmissionRequest::Operation(operation) = &active.request
            && let ServerOperation::Realtime(operation) = &**operation
        {
            self.cancel_unsent_realtime_operation(active.origin.thread().0, operation);
        }
        let id = active.id;
        let epoch = active.epoch;
        if let SubmissionRequest::Operation(operation) = &active.request
            && let Some(request) = operation.ui_request()
        {
            request.prepare(self, server);
        }
        let request = active.worker_request();
        let handle = server.request_handle();
        let origin = active.origin.clone();
        let completions = self.thread_delivery.completion_tx.clone();
        let control_completions = self.server_operations.control_tx.clone();
        let urgent = matches!(&active.request, SubmissionRequest::Operation(operation) if matches!(&**operation, ServerOperation::Control(_) | ServerOperation::Realtime(_) | ServerOperation::Response(_)));
        let settings_supported = server.operation_settings_supported();
        let task = AbortOnDropHandle::new(tokio::spawn(async move {
            let outcome = if !permitted {
                SubmissionOutcome::Operation(Ok(OperationReceipt::RealtimeDiscarded))
            } else if !settings_supported
                && matches!(&request, WorkerRequest::Operation { operation, .. } if matches!(&**operation, ServerOperation::Mutation(ThreadMutation::Settings(_))))
            {
                SubmissionOutcome::Operation(Ok(OperationReceipt::SettingsUnsupported))
            } else {
                worker::send(handle, request, origin).await
            };
            if let OperationScope::Thread(thread_id) = scope
                && !urgent
            {
                let _ = completions
                    .send(LocalThreadCompletion::Submission {
                        thread_id,
                        id,
                        epoch,
                        outcome: Box::new(outcome),
                    })
                    .await;
            } else {
                let _ = control_completions.send(ServerCompletion::Request(Box::new(
                    ControlCompletion {
                        scope,
                        id,
                        epoch,
                        outcome,
                    },
                )));
            }
        }));
        let key = match &active.request {
            SubmissionRequest::Operation(operation) => operation.lane(scope),
            _ => OperationLane::Thread(active.origin.thread().0),
        };
        self.server_operations.lanes.insert(
            key,
            SubmissionLane {
                active,
                state: LaneState::Running(task),
                waiting,
            },
        );
    }

    pub(super) async fn take_unsent_thread_operations(
        &mut self,
        thread_id: ThreadId,
        store: &Arc<Mutex<ThreadEventStore>>,
    ) -> Vec<SubmissionDraft> {
        let matches_origin = |entry: &PendingSubmission| matches!(&entry.origin, OperationOrigin::Thread { thread_id: id, store: origin } if *id == thread_id && Arc::ptr_eq(origin, store));
        let keys = self.server_operations.lanes.keys().copied().filter(|lane| matches!(lane, OperationLane::Thread(id) | OperationLane::Realtime(id) if *id == thread_id)).collect::<Vec<_>>();
        let mut removed = Vec::new();
        let mut protected_starts = HashSet::new();
        for key in keys {
            let Some(mut lane) = self.server_operations.lanes.remove(&key) else {
                continue;
            };
            if !matches!(lane.state, LaneState::Queued) && requests::holds_start_lease(&lane.active)
            {
                protected_starts.insert(thread_id);
            }
            let mut retained = VecDeque::new();
            for entry in lane.waiting.drain(..) {
                if matches_origin(&entry) {
                    removed.push(entry);
                } else {
                    retained.push_back(entry);
                }
            }
            lane.waiting = retained;
            if matches!(lane.state, LaneState::Queued) && matches_origin(&lane.active) {
                removed.push(lane.active);
                if let Some(active) = lane.waiting.pop_front() {
                    self.server_operations.lanes.insert(
                        key,
                        SubmissionLane {
                            active,
                            state: LaneState::Queued,
                            waiting: lane.waiting,
                        },
                    );
                }
            } else {
                self.server_operations.lanes.insert(key, lane);
            }
        }
        removed.sort_by_key(|entry| entry.order);
        self.cleanup_unsent_operations(removed.iter(), &protected_starts)
            .await;
        recoverable_drafts(
            &OperationOrigin::Thread {
                thread_id,
                store: Arc::clone(store),
            },
            removed.into_iter(),
        )
        .await
    }

    #[expect(
        clippy::expect_used,
        reason = "The connection epoch cannot exhaust u64 within one frontend lifetime."
    )]
    pub(in crate::app) async fn handle_submission_event(
        &mut self,
        server: &AppServerSession,
        event: SubmissionEvent,
    ) {
        match event {
            SubmissionEvent::Edit {
                thread_id,
                id,
                action,
            } => {
                let entry = self.server_operations.take_unsent(thread_id, id, action);
                if let Some(entry) = entry {
                    let origin = entry.origin.clone();
                    self.cleanup_unsent_operations(std::iter::once(&entry), &HashSet::new())
                        .await;
                    if let SubmissionRequest::Operation(operation) = &entry.request {
                        self.chat_widget.add_info_message(
                            format!("{} cancelled before sending.", operation.label()),
                            None,
                        );
                    }
                    let drafts = recoverable_drafts(&origin, std::iter::once(entry)).await;
                    if let Some(thread_id) = origin.thread_id() {
                        self.restore_submission_drafts(
                            thread_id,
                            Some(origin.thread().1),
                            drafts,
                            action.into(),
                        )
                        .await;
                    }
                } else {
                    self.chat_widget.add_info_message(
                        "Message is already sending or sent; it cannot be edited here.".into(),
                        /*hint*/ None,
                    );
                }
            }
            SubmissionEvent::CancelNavigation { id } => {
                self.cancel_pending_navigation(id);
                self.drain_local_navigation_recovery().await;
            }
            SubmissionEvent::Retire => {
                self.supersede_pending_navigation();
                self.drain_local_navigation_recovery().await;
                self.server_operations.pending_mcp_ownership.clear();
                self.server_operations.epoch = self
                    .server_operations
                    .epoch
                    .checked_add(1)
                    .expect("operation epoch exhausted");
                self.server_operations
                    .navigation
                    .retire_epoch(self.server_operations.epoch);
                let lanes = std::mem::take(&mut self.server_operations.lanes);
                let protected_starts = lanes
                    .values()
                    .filter(|lane| {
                        !matches!(lane.state, LaneState::Queued)
                            && requests::holds_start_lease(&lane.active)
                    })
                    .filter_map(|lane| lane.active.origin.thread_id())
                    .collect::<HashSet<_>>();
                if lanes
                    .keys()
                    .any(|key| !matches!(key, OperationLane::ThreadMetadata(_)))
                {
                    self.chat_widget.add_error_message("Connection changed while sending. The original may still be delivered; pending messages return as drafts and have not been resent.".into());
                }
                for (_, lane) in lanes {
                    let origin = lane.active.origin.clone();
                    let thread_id = origin.thread_id();
                    if matches!(&lane.active.request, SubmissionRequest::Operation(operation) if matches!(&**operation, ServerOperation::Connection(ConnectionMutation::Removal(_))))
                    {
                        self.chat_widget.add_error_message("Task removal was interrupted by a connection change. Refresh the task list before trying again; no action was retried.".into());
                    }
                    if matches!(&lane.active.request, SubmissionRequest::Operation(operation) if matches!(&**operation, ServerOperation::Connection(ConnectionMutation::Voice(voice_preferences::VoicePreferenceOperation::Confirm { .. }))))
                    {
                        self.chat_widget.add_error_message("Voice preference was saved, but confirmation was interrupted by a connection change. No write was retried.".into());
                    }
                    if let SubmissionRequest::Operation(operation) = &lane.active.request
                        && let ServerOperation::Control(ControlOperation::DetachAndExit {
                            reason,
                            ..
                        }) = &**operation
                    {
                        self.pending_shutdown_exit_thread_id = None;
                        self.app_event_tx
                            .send(AppEvent::ServerOperationExitReady(reason.clone()));
                    }
                    self.cleanup_unsent_operations(lane.waiting.iter(), &protected_starts)
                        .await;
                    let uncertain_id = match lane.state.retire(lane.active.client_id()) {
                        Retirement::Unsent => {
                            self.cleanup_unsent_operations(
                                std::iter::once(&lane.active),
                                &protected_starts,
                            )
                            .await;
                            None
                        }
                        Retirement::InFlight(task, id) => {
                            task.abort();
                            id.map(str::to_owned)
                        }
                        Retirement::Sent(id) => id.map(str::to_owned),
                    };
                    if matches!(&lane.active.request, SubmissionRequest::Operation(operation)
                        if matches!(&**operation, ServerOperation::Control(ControlOperation::Interrupt { .. } | ControlOperation::InterruptActive { .. })))
                    {
                        lane.active
                            .origin
                            .thread()
                            .1
                            .lock()
                            .await
                            .pending_interrupt_turn_id = None;
                    }
                    let drafts = recoverable_drafts(
                        &origin,
                        std::iter::once(lane.active).chain(lane.waiting),
                    )
                    .await;
                    if let Some(thread_id) = thread_id {
                        self.restore_submission_drafts(
                            thread_id,
                            Some(origin.thread().1),
                            drafts,
                            DraftDisposition::Recover { uncertain_id },
                        )
                        .await;
                    }
                }
            }
        }
        self.drive_server_operations(server);
        self.refresh_submission_preview();
    }

    pub(in crate::app) async fn handle_server_completion(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        completion: ServerCompletion,
    ) -> Result<AppRunControl> {
        match completion {
            ServerCompletion::RecoverDraft(recovery) => {
                self.recover_local_navigation_draft(recovery).await;
                Ok(AppRunControl::Continue)
            }
            ServerCompletion::Request(completion) if self.owns_removal_completion(&completion) => {
                self.finish_removal_completion(tui, server, *completion)
                    .await
            }
            ServerCompletion::Request(completion) => {
                let control =
                    Box::pin(self.continue_confirmed_trust(tui, server, &completion)).await?;
                self.finish_submission(
                    server,
                    completion.scope,
                    completion.id,
                    completion.epoch,
                    completion.outcome,
                )
                .await?;
                Ok(control)
            }
            ServerCompletion::Navigation(completion) => {
                Box::pin(self.finish_navigation_operation(tui, server, *completion)).await
            }
        }
    }

    #[expect(
        clippy::expect_used,
        reason = "The completion owns its lane, and accepted user turns retain their client identity."
    )]
    pub(in crate::app) async fn finish_submission(
        &mut self,
        server: &mut AppServerSession,
        scope: impl Into<OperationScope>,
        id: Uuid,
        epoch: u64,
        mut outcome: SubmissionOutcome,
    ) -> Result<()> {
        let scope = scope.into();
        if epoch != self.server_operations.epoch {
            tracing::debug!(%id, epoch, "dropping server completion from a retired connection epoch");
            return Ok(());
        }
        if self.reconnect.offline {
            self.handle_submission_event(server, SubmissionEvent::Retire)
                .await;
            return Ok(());
        }
        let Some(key) = self.server_operations.lanes.iter().find_map(|(key, lane)| {
            (lane.active.id == id && lane.active.origin.scope() == scope).then_some(*key)
        }) else {
            return Ok(());
        };
        let ui_request =
            self.server_operations
                .lanes
                .get(&key)
                .and_then(|lane| match &lane.active.request {
                    SubmissionRequest::Operation(operation) => operation.ui_request().cloned(),
                    _ => None,
                });
        let mut apply_result = Ok(());
        if let Some(request) = ui_request {
            let lane = self
                .server_operations
                .lanes
                .get_mut(&key)
                .expect("UI continuation lane disappeared");
            let origin = lane.active.origin.clone();
            lane.state = LaneState::Applying { followups: 0 };
            if request.is_cancelled() {
                outcome = SubmissionOutcome::Operation(Err(SubmissionFailure::Cancelled));
                tracing::debug!(%id, "dropping cancelled UI request completion");
            }
            let applicable = !request.is_cancelled()
                && match &origin {
                    OperationOrigin::Connection => true,
                    OperationOrigin::Thread { thread_id, store } => self
                        .thread_event_channels
                        .get(thread_id)
                        .is_some_and(|channel| Arc::ptr_eq(&channel.store, store)),
                };
            if !applicable {
                tracing::debug!(%id, "dropping UI continuation for a replaced thread store");
            }
            match &mut outcome {
                SubmissionOutcome::Operation(Ok(receipt)) => {
                    let OperationReceipt::UiRequest(reply) =
                        std::mem::replace(receipt, OperationReceipt::UiRequestApplied)
                    else {
                        unreachable!("UI request received a non-continuation receipt")
                    };
                    if applicable {
                        apply_result = reply.apply(self, server);
                    }
                }
                SubmissionOutcome::Operation(Err(failure)) => {
                    if applicable {
                        apply_result = request.rejected(self, server, failure);
                    }
                }
                _ => unreachable!("UI request received a turn receipt"),
            }
        }
        let entry = match self.server_operations.lanes.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry,
            std::collections::hash_map::Entry::Vacant(_) => {
                unreachable!("operation lane disappeared")
            }
        };
        let SubmissionLane {
            mut active,
            state,
            mut waiting,
        } = entry.remove();
        drop(state);
        let origin = active.origin.clone();
        if matches!(&active.request, SubmissionRequest::Continuation { .. })
            && let SubmissionOutcome::Finished {
                result: Err(failure),
                ..
            } = &outcome
        {
            let thread_id = origin.thread().0;
            let uncertain = !matches!(failure, SubmissionFailure::Rejected(_));
            self.chat_widget.add_error_message(if uncertain {
                "Continuation outcome is unknown. The original may still be delivered; no retry was sent."
            } else {
                "Couldn’t continue this chat. Review its latest status before trying again."
            }.into());
            self.cleanup_unsent_operations(waiting.iter(), &HashSet::new())
                .await;
            let drafts = recoverable_drafts(&origin, waiting.drain(..)).await;
            self.restore_submission_drafts(
                thread_id,
                Some(origin.thread().1),
                drafts,
                DraftDisposition::Recover { uncertain_id: None },
            )
            .await;
            if uncertain {
                self.server_operations.lanes.insert(
                    key,
                    SubmissionLane {
                        active,
                        state: LaneState::Uncertain,
                        waiting,
                    },
                );
            }
            self.drive_server_operations(server);
            self.refresh_submission_preview();
            return Ok(());
        }
        if let SubmissionOutcome::Operation(Ok(OperationReceipt::VoicePreference(
            voice_preferences::VoicePreferenceReceipt::Saved,
        ))) = &outcome
            && Self::continue_voice_preference(&mut active)
        {
            self.server_operations.lanes.insert(
                key,
                SubmissionLane {
                    active,
                    state: LaneState::Queued,
                    waiting,
                },
            );
            self.drive_server_operations(server);
            self.refresh_submission_preview();
            return Ok(());
        }
        if let SubmissionOutcome::Operation(result) = outcome {
            let SubmissionRequest::Operation(operation) = &active.request else {
                unreachable!("RPC receipt for a turn operation");
            };
            if matches!(
                &**operation,
                ServerOperation::Control(
                    ControlOperation::Interrupt { .. } | ControlOperation::InterruptActive { .. }
                )
            ) {
                // This is the sole active control lease for this captured store. A successor
                // cannot dispatch before this receipt is reduced, including a wrong-turn retry.
                origin.thread().1.lock().await.pending_interrupt_turn_id = None;
            }
            let applicable = matches!(
                &**operation,
                ServerOperation::Control(ControlOperation::DetachAndExit { .. })
            ) || match &origin {
                OperationOrigin::Connection => true,
                OperationOrigin::Thread { thread_id, store } => self
                    .thread_event_channels
                    .get(thread_id)
                    .is_some_and(|channel| Arc::ptr_eq(&channel.store, store)),
            };
            if matches!(&result, Ok(OperationReceipt::SettingsUnsupported)) {
                server.note_operation_settings_unsupported();
            }
            match result {
                Ok(receipt) if applicable => {
                    self.finish_server_operation(&origin, operation, receipt)
                        .await?;
                }
                Ok(_) => {}
                Err(failure) => {
                    if matches!(&failure, SubmissionFailure::Rejected(_))
                        && !matches!(&**operation, ServerOperation::Realtime(_))
                    {
                        let protected = waiting
                            .iter()
                            .filter(|entry| requests::holds_start_lease(entry))
                            .filter_map(|entry| entry.origin.thread_id())
                            .collect::<HashSet<_>>();
                        self.cleanup_unsent_operations(std::iter::once(&active), &protected)
                            .await;
                    }
                    if applicable {
                        if matches!(
                            &**operation,
                            ServerOperation::Control(ControlOperation::Interrupt { .. })
                        ) {
                            let (thread_id, store) = origin.thread();
                            let warning = Arc::new(crate::app::ThreadInterruptFailure {
                                key: server.backend_id().thread(thread_id),
                                source: Arc::downgrade(store),
                                warning: codex_app_server_protocol::WarningNotification {
                                    thread_id: Some(thread_id.to_string()),
                                    message: format!("Failed to interrupt turn: {failure}"),
                                },
                                displayed: std::sync::atomic::AtomicBool::default(),
                            });
                            store.lock().await.push_buffered_event(
                                crate::app::ThreadBufferedEvent::InterruptFailure(Arc::clone(
                                    &warning,
                                )),
                            );
                            self.app_event_tx
                                .send(AppEvent::ThreadInterruptFailed(warning));
                        } else if operation.ui_request().is_none() {
                            self.reject_server_operation(&origin, operation, &failure);
                        }
                        if matches!(
                            &**operation,
                            ServerOperation::Control(ControlOperation::InterruptActive { .. })
                        ) {
                            self.refresh_agents_overview_threads(server);
                        }
                    } else if operation.ui_request().is_none() {
                        self.chat_widget.add_error_message(format!("Earlier {:?}: {} did not receive a usable acknowledgement; no retry was sent.", scope, operation.label()));
                    }
                    let disposition = operation
                        .effect()
                        .failed(matches!(failure, SubmissionFailure::Rejected(_)));
                    if disposition != Failure::Advance {
                        let protected = requests::holds_start_lease(&active)
                            .then(|| origin.thread_id())
                            .flatten()
                            .into_iter()
                            .collect::<HashSet<_>>();
                        if disposition == Failure::FenceAndRecover {
                            self.cleanup_unsent_operations(waiting.iter(), &protected)
                                .await;
                            let drafts = recoverable_drafts(&origin, waiting.drain(..)).await;
                            if let Some(thread_id) = origin.thread_id() {
                                self.restore_submission_drafts(
                                    thread_id,
                                    Some(origin.thread().1),
                                    drafts,
                                    DraftDisposition::Recover { uncertain_id: None },
                                )
                                .await;
                            }
                        }
                        self.server_operations.lanes.insert(
                            key,
                            SubmissionLane {
                                active,
                                state: LaneState::Uncertain,
                                waiting,
                            },
                        );
                        self.refresh_submission_preview();
                        apply_result?;
                        return Ok(());
                    }
                }
            }
            if let Some(next) = waiting.pop_front() {
                self.server_operations.lanes.insert(
                    key,
                    SubmissionLane {
                        active: next,
                        state: LaneState::Queued,
                        waiting,
                    },
                );
            }
            self.drive_server_operations(server);
            self.refresh_submission_preview();
            apply_result?;
            return Ok(());
        }
        let thread_id = origin.thread().0;
        let current = self.chat_widget.thread_id() == Some(thread_id);
        let mut transport_failed = false;
        let uncertain_id = match &outcome {
            SubmissionOutcome::Finished {
                result: Err(SubmissionFailure::Uncertain(_) | SubmissionFailure::TimedOut),
                ..
            } => active.client_id().map(str::to_owned),
            _ => None,
        };
        let failure = match outcome {
            SubmissionOutcome::Operation(_) => unreachable!("operation receipt handled above"),
            SubmissionOutcome::Replaced => {
                self.finish_submission_replacement(thread_id, &active, true)
                    .await;
                None
            }
            SubmissionOutcome::Finished {
                replacement,
                observations,
                result,
            } => {
                if matches!(replacement, ReplacementContinuation::Missed) {
                    self.finish_submission_replacement(thread_id, &active, false)
                        .await;
                }
                if let Some(channel) = self.thread_event_channels.get(&thread_id) {
                    let mut store = channel.store.lock().await;
                    let latest_before_observations = store.latest_turn_id.clone();
                    for observation in observations {
                        match observation {
                            TurnObservation::Missing { expected }
                                if store.active_turn_id() == Some(expected.as_str()) =>
                            {
                                store.clear_active_turn_id();
                            }
                            TurnObservation::Mismatch { expected, actual }
                                if store.active_turn_id() == Some(expected.as_str()) =>
                            {
                                store.set_active_turn_id(actual);
                            }
                            _ => {}
                        }
                    }
                    if let Ok(SubmissionReceipt::Started {
                        turn_id,
                        previous_latest,
                    }) = &result
                        && &latest_before_observations == previous_latest
                    {
                        store.set_active_turn_id(turn_id.clone());
                    }
                }
                match result {
                    Ok(SubmissionReceipt::Started { turn_id, .. }) => {
                        if current && let SubmissionRequest::Turn(turn) = &active.request
                            && let TurnOrigin::User(replay) = &turn.origin {
                            self.chat_widget.record_submission_receipt(turn_id, replay.command(), active.buffering.as_ref());
                        }
                        None
                    }
                    Ok(SubmissionReceipt::Continued(turn)) => {
                        self.finish_misalignment_continuation(thread_id, &active, *turn).await;
                        None
                    }
                    Ok(SubmissionReceipt::Steered) => None,
                    Ok(SubmissionReceipt::Cancelled(cancelled)) => {
                        if let SubmissionRequest::Cancel { client_id, action, .. } = &active.request {
                            self.finish_submission_cancel(thread_id, client_id, *action, cancelled).await;
                        }
                        None
                    }
                    Ok(SubmissionReceipt::Deferred(error)) => Some(RecoveryNotice::Warning(error)),
                    Err(SubmissionFailure::Rejected(error)) => {
                        let message = match &error {
                            TypedRequestError::Server { method, .. } if method == "turn/start" =>
                                format!("Failed to start turn: turn/start failed in TUI: {error}"),
                            _ => format!("Submission rejected: {error}"),
                        };
                        Some(RecoveryNotice::Rejected(message))
                    },
                    Err(SubmissionFailure::Uncertain(error)) => {
                        transport_failed = matches!(error, TypedRequestError::Transport { .. });
                        Some(RecoveryNotice::Warning(format!("{error}. The original may still be delivered; check before resending.")))
                    }
                    Err(SubmissionFailure::Cancelled) => unreachable!("only UI requests can be cancelled"),
                    Err(SubmissionFailure::TimedOut) => Some(RecoveryNotice::Warning("Submission acknowledgement timed out. The original may still be delivered; check before resending.".into())),
                }
            }
        };
        if let Some(error) = failure {
            self.cleanup_unsent_operations(waiting.iter(), &HashSet::new())
                .await;
            let drafts = recoverable_drafts(&origin, std::iter::once(active).chain(waiting)).await;
            self.restore_submission_drafts(
                thread_id,
                Some(origin.thread().1),
                drafts,
                DraftDisposition::Recover { uncertain_id },
            )
            .await;
            match error {
                RecoveryNotice::Rejected(message) => self.chat_widget.add_error_message(message),
                RecoveryNotice::Warning(message) => self.chat_widget.add_error_message(format!(
                    "{message} Pending messages were recovered as drafts and have not been resent."
                )),
            }
            if transport_failed {
                self.begin_reconnect();
            }
        } else {
            if current
                && let SubmissionRequest::Turn(turn) = &active.request
                && matches!(turn.origin, TurnOrigin::User(_))
            {
                crate::startup_recovery::acknowledged(
                    active.client_id().expect("user turn has a client identity"),
                );
            }
            if let Some(next) = waiting.pop_front() {
                self.server_operations.lanes.insert(
                    key,
                    SubmissionLane {
                        active: next,
                        state: LaneState::Queued,
                        waiting,
                    },
                );
            }
        }
        self.drive_server_operations(server);
        self.refresh_submission_preview();
        Ok(())
    }

    pub(in crate::app) async fn restore_submission_drafts(
        &mut self,
        thread_id: ThreadId,
        origin_store: Option<&Arc<Mutex<ThreadEventStore>>>,
        drafts: Vec<SubmissionDraft>,
        action: DraftDisposition,
    ) {
        if !drafts.is_empty() {
            self.restore_captured_input(
                thread_id,
                origin_store,
                RecoveredInput::Submissions(drafts, action),
            )
            .await;
        }
    }

    pub(in crate::app) async fn restore_message_edits(
        &mut self,
        thread_id: ThreadId,
        messages: Vec<UserMessage>,
    ) {
        self.restore_captured_input(thread_id, None, RecoveredInput::Edits(messages))
            .await;
    }

    async fn restore_captured_input(
        &mut self,
        owner: ThreadId,
        origin: Option<&Arc<Mutex<ThreadEventStore>>>,
        draft: RecoveredInput,
    ) {
        let visible = self.chat_widget.thread_id().map(ThreadId::as_u128);
        let (thread_id, draft) = match destination(owner.as_u128(), visible, draft) {
            Destination::Editor(draft) => {
                match draft {
                    RecoveredInput::Submissions(drafts, action) => {
                        self.chat_widget.recover_submission_drafts(drafts, action);
                    }
                    RecoveredInput::Edits(messages) => {
                        self.chat_widget.restore_submission_messages(messages);
                    }
                }
                return;
            }
            Destination::Park { thread, draft } => (ThreadId::from_u128(thread), draft),
        };
        // Selection consumes the channel snapshot first. Keep any overview fallback
        // synchronized so that closing the channel cannot undo this recovery.
        let channel = self
            .thread_event_channels
            .get(&thread_id)
            .map(|channel| &channel.store);
        if let Some(store) = channel
            && let Some(input) = store.lock().await.input_state.as_mut()
        {
            draft.park(input);
            if let Some(retained) = self.agents_overview.input_states.get_mut(&thread_id) {
                *retained = input.clone();
            }
            return;
        }
        if let Some(input) = self.agents_overview.input_states.get_mut(&thread_id) {
            draft.park(input);
            return;
        }
        // A closed child may still own the only copy of its unanswered questions.
        // With no snapshot, retain just the draft: never borrow another chat's settings.
        let mut input = match origin {
            Some(store) => store.lock().await.input_state.clone().unwrap_or_default(),
            None => ThreadInputState::default(),
        };
        draft.park(&mut input);
        self.agents_overview.input_states.insert(thread_id, input);
    }

    async fn finish_submission_replacement(
        &mut self,
        thread_id: ThreadId,
        submission: &PendingSubmission,
        replaced: bool,
    ) {
        let SubmissionRequest::Turn(turn) = &submission.request else {
            return;
        };
        let draft = &turn.draft;
        if self.chat_widget.thread_id() == Some(thread_id) {
            self.chat_widget
                .finish_submission_replacement(&draft.client_id, replaced);
        } else if let Some(input) = self.agents_overview.input_states.get_mut(&thread_id) {
            input.finish_submission_replacement(draft, replaced);
        } else if let Some(channel) = self.thread_event_channels.get(&thread_id)
            && let Some(input) = channel.store.lock().await.input_state.as_mut()
        {
            input.finish_submission_replacement(draft, replaced);
        }
    }
    async fn finish_submission_cancel(
        &mut self,
        thread_id: ThreadId,
        client_id: &str,
        action: PendingSteerCancelAction,
        cancelled: bool,
    ) {
        if self.chat_widget.thread_id() == Some(thread_id) {
            self.chat_widget
                .finish_submission_cancel(client_id, action, cancelled);
        } else if let Some(input) = self.agents_overview.input_states.get_mut(&thread_id) {
            input.finish_submission_cancel(client_id, action, cancelled);
        } else if let Some(channel) = self.thread_event_channels.get(&thread_id)
            && let Some(input) = channel.store.lock().await.input_state.as_mut()
        {
            input.finish_submission_cancel(client_id, action, cancelled);
        }
    }

    /// Test drivers, like the real App loop, must consume worker receipts as well as notifications.
    #[cfg(test)]
    pub(in crate::app) async fn settle_turn_submissions(
        &mut self,
        server: &mut AppServerSession,
    ) -> Result<()> {
        let mut tui = tui::test_support::make_test_tui()?;
        Box::pin(tokio::time::timeout(Duration::from_secs(5), async {
            while !self.server_operations.is_empty() {
                tokio::select! {
                    completion = self.thread_delivery.completion_rx.recv() => {
                        let completion = completion.ok_or_else(|| color_eyre::eyre::eyre!("submission receipt channel closed"))?;
                        self.handle_local_thread_completion(server, completion).await?;
                    }
                    completion = self.server_operations.control_rx.recv() => {
                        let completion = completion.ok_or_else(|| color_eyre::eyre::eyre!("control receipt channel closed"))?;
                        Box::pin(self.handle_server_completion(&mut tui, server, completion)).await?;
                    }
                }
            }
            Ok::<_, color_eyre::Report>(())
        }))
        .await??;
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::app) async fn settle_navigation(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
    ) -> Result<AppRunControl> {
        Box::pin(tokio::time::timeout(Duration::from_secs(5), async {
            // An uncertain effect is quiescent, not completed. Tests must inspect its
            // retained fence instead of waiting for a receipt that cannot arrive.
            while self
                .server_operations
                .lanes
                .get(&OperationLane::Connection)
                .is_some_and(|lane| matches!(lane.state, LaneState::Running(_)))
                || self.server_operations.lanes.values().any(|lane| {
                    matches!(lane.state, LaneState::Running(_))
                        && matches!(&lane.active.request, SubmissionRequest::Operation(operation)
                            if operation.ui_request().is_some())
                })
                || self.server_operations.navigation.has_running()
                || !self.server_operations.control_rx.is_empty()
            {
                tokio::select! {
                    completion = self.thread_delivery.completion_rx.recv() => {
                        let completion = completion.expect("local receipt channel open");
                        self.handle_local_thread_completion(server, completion).await?;
                    }
                    completion = self.server_operations.control_rx.recv() => {
                        let completion = completion.expect("server receipt channel open");
                        let control = Box::pin(self.handle_server_completion(tui, server, completion)).await?;
                        if matches!(control, AppRunControl::Exit(_)) {
                            return Ok(control);
                        }
                    }
                }
            }
            Ok::<_, color_eyre::Report>(AppRunControl::Continue)
        }))
        .await?
    }
    #[cfg(test)]
    pub(in crate::app) async fn handle_event_and_settle_navigation(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        event: AppEvent,
    ) -> Result<AppRunControl> {
        let control = Box::pin(self.handle_event(tui, server, event)).await?;
        if matches!(control, AppRunControl::Exit(_)) {
            return Ok(control);
        }
        Box::pin(self.settle_navigation(tui, server)).await
    }
    #[cfg(test)]
    pub(in crate::app) async fn start_fresh_session_and_settle(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        source: Option<ThreadStartSource>,
        message: Option<UserMessage>,
        name: Option<String>,
    ) {
        self.start_fresh_session(tui, server, source, message, name)
            .await;
        Box::pin(self.settle_navigation(tui, server))
            .await
            .expect("fresh navigation settled");
    }
    #[cfg(test)]
    pub(in crate::app) async fn select_agent_thread_and_settle(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        thread_id: ThreadId,
    ) -> Result<()> {
        self.select_agent_thread(tui, server, thread_id).await?;
        Box::pin(self.settle_navigation(tui, server))
            .await
            .map(|_| ())
    }
    #[cfg(test)]
    pub(in crate::app) async fn open_agent_picker_and_settle(
        &mut self,
        server: &mut AppServerSession,
    ) -> Result<()> {
        self.open_agent_picker(server).await;
        let mut tui = tui::test_support::make_test_tui()?;
        Box::pin(self.settle_navigation(&mut tui, server))
            .await
            .map(|_| ())
    }
}

impl ServerOperation {
    fn effect(&self) -> Effect {
        match self {
            Self::Response(_) => Effect::Reply,
            Self::Catalog(_) => Effect::Read,
            Self::Control(_) => Effect::Control,
            Self::Connection(ConnectionMutation::Voice(op)) if op.is_read_only() => Effect::Read,
            Self::Connection(ConnectionMutation::Removal(op)) if op.is_read_only() => Effect::Read,
            _ if self
                .ui_request()
                .is_some_and(ui_requests::UiRequest::is_read_only) =>
            {
                Effect::Read
            }
            _ => Effect::Mutation,
        }
    }
}
