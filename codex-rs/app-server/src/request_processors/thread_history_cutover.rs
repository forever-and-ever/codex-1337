use super::ThreadRequestProcessor;
use super::ThreadRevertRuntimeSnapshot;
use super::ensure_direct_input_allowed;
use super::thread_read_view_error;
use super::thread_store_mutation_error;
use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use crate::outgoing_message::ConnectionRequestId;
use crate::request_processors::ThreadQueueRequestProcessor;
use crate::request_processors::thread_lifecycle::EnsureConversationListenerResult;
use crate::request_processors::thread_lifecycle::ThreadShutdownResult;
use crate::request_processors::thread_lifecycle::thread_closing_for_resume;
use crate::request_processors::thread_lifecycle::wait_for_thread_shutdown;
use codex_app_server_protocol::ClientResponsePayload;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadBranchAction;
use codex_app_server_protocol::ThreadBranchAlternative;
use codex_app_server_protocol::ThreadBranchHead;
use codex_app_server_protocol::ThreadBranchSplit;
use codex_app_server_protocol::ThreadBranchesCheckoutParams;
use codex_app_server_protocol::ThreadBranchesReadParams;
use codex_app_server_protocol::ThreadBranchesReadResponse;
use codex_app_server_protocol::ThreadRevertResponse;
use codex_app_server_protocol::ThreadRevertedNotification;
use codex_core::CodexThread;
use codex_protocol::ThreadId;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_thread_store::RewindAlternative;
use codex_thread_store::RewindBranchId;
use codex_thread_store::RewindEditParams;
use codex_thread_store::RewindHead;
use codex_thread_store::RewindSelection;
use codex_thread_store::RewindSplit;
use codex_thread_store::RewindThreadStore;
use codex_thread_store::RewindTree;
use codex_thread_store::ThreadStore;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

enum BranchMutation {
    Checkout {
        thread_id: ThreadId,
        selection: RewindSelection,
    },
    Edit(RewindEditParams),
}

impl BranchMutation {
    async fn validate(&self, store: &dyn ThreadStore) -> Result<(), JSONRPCErrorError> {
        match self {
            Self::Checkout {
                thread_id,
                selection,
            } => {
                store
                    .validate_rewind_checkout(*thread_id, selection.clone())
                    .await
            }
            Self::Edit(params) => store.validate_rewind_edit(params.clone()).await,
        }
        .map_err(|error| thread_store_mutation_error("change branch for", error))
    }

    async fn apply(self, store: &dyn ThreadStore) -> Result<(), JSONRPCErrorError> {
        match self {
            Self::Checkout {
                thread_id,
                selection,
            } => store.checkout_rewind_branch(thread_id, selection).await,
            Self::Edit(params) => store.begin_rewind_edit(params).await,
        }
        .map_err(|error| thread_store_mutation_error("change branch for", error))
    }

    fn is_noop(&self) -> bool {
        matches!(self, Self::Checkout { selection, .. } if selection.leaf == selection.head.leaf)
    }
}

impl ThreadRequestProcessor {
    pub(crate) async fn thread_branches_read(
        &self,
        params: ThreadBranchesReadParams,
    ) -> Result<ThreadBranchesReadResponse, JSONRPCErrorError> {
        let ThreadBranchesReadParams { thread_id, leaf_id } = params;
        let thread_id = ThreadId::from_string(&thread_id)
            .map_err(|error| invalid_request(format!("invalid thread ID: {error}")))?;
        let leaf = leaf_id.as_deref().map(parse_branch_id).transpose()?;
        let RewindTree {
            selection,
            latest,
            splits,
        } = self
            .thread_store
            .read_rewind_tree(thread_id, leaf)
            .await
            .map_err(|error| thread_store_mutation_error("read branches for", error))?;
        let RewindSelection { leaf, head } = selection;
        let RewindHead {
            leaf: live,
            revision,
        } = head;
        Ok(ThreadBranchesReadResponse {
            live: ThreadBranchHead {
                leaf_id: live.0.to_string(),
                revision,
            },
            leaf_id: leaf.0.to_string(),
            latest_leaf_id: latest.0.to_string(),
            splits: splits
                .into_iter()
                .map(
                    |RewindSplit {
                         turn_id,
                         item_id,
                         alternatives,
                     }| {
                        ThreadBranchSplit {
                            turn_id,
                            item_id,
                            alternatives: alternatives
                                .into_iter()
                                .map(
                                    |RewindAlternative {
                                         leaf,
                                         turn_id,
                                         item_id,
                                     }| {
                                        ThreadBranchAlternative {
                                            leaf_id: leaf.0.to_string(),
                                            turn_id,
                                            item_id,
                                        }
                                    },
                                )
                                .collect(),
                        }
                    },
                )
                .collect(),
        })
    }

    pub(crate) async fn thread_branches_checkout(
        &self,
        request_id: ConnectionRequestId,
        params: ThreadBranchesCheckoutParams,
        queue: &ThreadQueueRequestProcessor,
        app_server_client_name: Option<String>,
        app_server_client_version: Option<String>,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let list_permit = self.acquire_thread_list_state_permit().await?;
        let ThreadBranchesCheckoutParams {
            thread_id,
            expected,
            leaf_id,
            action,
        } = params;
        let (thread_id, thread) = self.load_thread(&thread_id).await?;
        ensure_direct_input_allowed(thread.as_ref()).await?;
        let snapshot = thread.config_snapshot().await;
        if snapshot.ephemeral || snapshot.history_mode != ThreadHistoryMode::Paginated {
            return Err(invalid_request(
                "branches require a durable paginated thread",
            ));
        }
        if snapshot.parent_thread_id.is_some() || snapshot.session_source.is_non_root_agent() {
            return Err(invalid_request("only root threads can change branches"));
        }

        let ThreadBranchHead {
            leaf_id: expected_leaf,
            revision,
        } = expected;
        let selection = RewindSelection {
            leaf: parse_branch_id(&leaf_id)?,
            head: RewindHead {
                leaf: parse_branch_id(&expected_leaf)?,
                revision,
            },
        };
        let mutation = match action {
            ThreadBranchAction::Checkout => BranchMutation::Checkout {
                thread_id,
                selection,
            },
            ThreadBranchAction::Edit {
                before_turn_id,
                before_item_id,
            } => BranchMutation::Edit(RewindEditParams {
                thread_id,
                selection,
                before_turn_id,
                before_item_id,
                multi_agent_version: thread.multi_agent_version(),
            }),
        };
        mutation.validate(self.thread_store.as_ref()).await?;
        if mutation.is_noop() {
            let thread = self
                .load_live_thread_view(thread_id, /*include_turns*/ false, &thread)
                .await
                .map_err(thread_read_view_error)?;
            let (turns_backwards_cursor, items_backwards_cursor) =
                Self::paginated_resume_backwards_cursors(self.thread_store.as_ref(), thread_id)
                    .await?;
            return Ok(Some(ClientResponsePayload::ThreadBranchesCheckout(
                ThreadRevertResponse {
                    thread,
                    turns_backwards_cursor,
                    items_backwards_cursor,
                },
            )));
        }

        let _runtime_change = self.thread_state_manager.lock_goal_resume(thread_id).await;
        let (runtime, shutdown_drain) =
            Box::pin(self.prepare_history_runtime(&request_id, thread_id, &thread)).await?;
        let Some(reservations) = self
            .thread_manager
            .reserve_idle_family_for_rewind(&thread)
            .await
            .map_err(|error| internal_error(error.to_string()))?
        else {
            return Err(rewind_runtime_busy_error(&thread).await);
        };
        let request_fence = self
            .outgoing
            .fence_requests_for_rewind(thread_id)
            .await
            .ok_or_else(rewind_busy_error)?;
        queue.ensure_no_pending_rewind_work(thread_id).await?;
        self.thread_goal_processor
            .ensure_no_active_rewind_goal(thread_id, &thread)
            .await?;
        let marker = {
            let mut pending = self.pending_thread_unloads.lock().await;
            if pending.contains_key(&thread_id) {
                return Err(thread_closing_for_resume(thread_id));
            }
            let marker = watch::channel(()).0;
            pending.insert(thread_id, marker.clone());
            marker
        };
        // The dispatcher retains this thread's serial queue until the accepted
        // handler returns. Closing the connection drops queued requests, not this handler.
        drop(list_permit);
        let result = Box::pin(self.reconcile_branch_cutover(
            request_id,
            thread_id,
            &thread,
            runtime,
            shutdown_drain,
            mutation,
            app_server_client_name,
            app_server_client_version,
        ))
        .await;
        let mut pending = self.pending_thread_unloads.lock().await;
        if pending
            .get(&thread_id)
            .is_some_and(|current| current.same_channel(&marker))
        {
            pending.remove(&thread_id);
        }
        drop(request_fence);
        drop(reservations);
        result
    }

    async fn reconcile_branch_cutover(
        &self,
        request_id: ConnectionRequestId,
        thread_id: ThreadId,
        thread: &Arc<CodexThread>,
        runtime: ThreadRevertRuntimeSnapshot,
        mut shutdown_drain: watch::Receiver<bool>,
        mutation: BranchMutation,
        app_server_client_name: Option<String>,
        app_server_client_version: Option<String>,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        // Keep this thread's ownership if the request times out. A new writer
        // cannot start before this one settles, and the global list stays open.
        let settle = async {
            thread
                .shutdown_and_wait()
                .await
                .map_err(|error| internal_error(error.to_string()))?;
            Ok(shutdown_drain
                .wait_for(|drained| *drained)
                .await
                .map(|_| ())
                .map_err(|_| {
                    internal_error(format!(
                        "thread {thread_id} listener stopped before draining shutdown events"
                    ))
                }))
        };
        tokio::pin!(settle);
        let (settled, timed_out) = tokio::select! {
            biased;
            result = &mut settle => (result, false),
            () = tokio::time::sleep(Duration::from_secs(10)) => {
                tracing::warn!(%thread_id, "branch change timed out; this thread stays fenced until the old runtime and listener settle");
                self.outgoing.send_error(request_id.clone(), history_rewind_error(
                    false, "branch was not changed; the old runtime is still settling",
                )).await;
                (settle.await, true)
            }
        };
        let drained = match settled {
            Ok(drained) => drained,
            Err(error) if !timed_out => return Err(error),
            Err(error) => {
                tracing::warn!(%thread_id, ?error, "could not submit shutdown after branch timeout");
                return Ok(None);
            }
        };
        let removed = self
            .thread_manager
            .remove_thread_if_matches(&thread_id, thread)
            .await;
        if removed.is_none() && self.thread_manager.get_thread(thread_id).await.is_ok() {
            // Another owner has already reconciled this registration; never
            // overwrite the replacement or point its writer at different history.
            return if timed_out {
                Ok(None)
            } else {
                Err(invalid_request(
                    "thread runtime changed; refresh branches and retry",
                ))
            };
        }
        let change = match (timed_out, removed, drained) {
            (true, _, _) => Ok(()),
            (false, Some(_), Ok(())) => mutation.apply(self.thread_store.as_ref()).await,
            (false, _, Err(error)) => Err(error),
            (false, None, Ok(())) => Err(internal_error(format!(
                "thread {thread_id} disappeared before branch cutover"
            ))),
        };

        // A failed CAS must still restore service on the actual durable head.
        let reload = Box::pin(self.reload_paginated_thread(
            &request_id,
            thread_id,
            runtime,
            Some(thread),
            app_server_client_name,
            app_server_client_version,
        ))
        .await;
        if timed_out {
            if let Err(error) = reload {
                tracing::error!(%thread_id, ?error, "could not restore original runtime after branch timeout");
                self.notify_history_cutover(thread_id).await;
            }
            return Ok(None);
        }
        match (change, reload) {
            (Ok(()), Ok(response)) => {
                self.outgoing
                    .send_response_as(
                        request_id,
                        ClientResponsePayload::ThreadBranchesCheckout(response),
                    )
                    .await;
                self.notify_history_cutover(thread_id).await;
                Ok(None)
            }
            (Ok(()), Err(error)) => {
                self.notify_history_cutover(thread_id).await;
                Err(history_rewind_error(
                    true,
                    format!(
                        "branch changed, but its runtime could not reload; resume the thread: {}",
                        error.message
                    ),
                ))
            }
            (Err(error), Ok(_)) => Err(error),
            (Err(change), Err(reload)) => {
                tracing::error!(?change, ?reload, %thread_id, "branch cutover and recovery both failed");
                self.notify_history_cutover(thread_id).await;
                Err(reload)
            }
        }
    }

    async fn notify_history_cutover(&self, thread_id: ThreadId) {
        let attached = self
            .thread_state_manager
            .subscribed_connection_ids(thread_id)
            .await;
        if !attached.is_empty() {
            self.outgoing
                .send_server_notification_to_connections(
                    &attached,
                    ServerNotification::ThreadReverted(ThreadRevertedNotification {
                        thread_id: thread_id.to_string(),
                    }),
                )
                .await;
        }
    }

    async fn prepare_history_runtime(
        &self,
        request_id: &ConnectionRequestId,
        thread_id: ThreadId,
        thread: &Arc<CodexThread>,
    ) -> Result<(ThreadRevertRuntimeSnapshot, watch::Receiver<bool>), JSONRPCErrorError> {
        let mut config = thread.config().await.as_ref().clone();
        // Give the replacement its own pending lifetime before removal revokes the old runtime.
        let ema_cancellation = config
            .config_layer_stack
            .mcp_ema_cancellation()
            .for_startup();
        config.config_layer_stack = config
            .config_layer_stack
            .with_mcp_ema_cancellation(ema_cancellation);
        let runtime_snapshot = ThreadRevertRuntimeSnapshot {
            config,
            settings: thread.restorable_thread_settings().await,
            client_mcp_extensions: thread.client_mcp_extensions(),
        };

        // Subscribe before shutdown so a pending idle unload either rejects this request or can
        // no longer race the replacement runtime. The same listener then drains Core's shutdown
        // events before we replace it.
        if matches!(
            self.ensure_conversation_listener(
                thread_id,
                request_id.connection_id,
                /*raw_events_enabled*/ false,
            )
            .await?,
            EnsureConversationListenerResult::ConnectionClosed
        ) {
            return Err(internal_error(format!(
                "connection closed before thread {thread_id} could change history"
            )));
        }
        let thread_state = self.thread_state_manager.thread_state(thread_id).await;
        let shutdown_drain = thread_state
            .lock()
            .await
            .shutdown_drain
            .clone()
            .ok_or_else(|| {
                internal_error(format!(
                    "thread {thread_id} has no listener to drain shutdown events"
                ))
            })?;

        Ok((runtime_snapshot, shutdown_drain))
    }

    pub(super) async fn drain_history_runtime(
        &self,
        request_id: &ConnectionRequestId,
        thread_id: ThreadId,
        thread: &Arc<CodexThread>,
    ) -> Result<ThreadRevertRuntimeSnapshot, JSONRPCErrorError> {
        let (mut runtime_snapshot, mut shutdown_drain) =
            Box::pin(self.prepare_history_runtime(request_id, thread_id, thread)).await?;
        match wait_for_thread_shutdown(thread).await {
            ThreadShutdownResult::Complete => {}
            ThreadShutdownResult::SubmitFailed => {
                return Err(internal_error(format!(
                    "failed to shut down thread {thread_id} before changing its history"
                )));
            }
            ThreadShutdownResult::TimedOut => {
                return Err(internal_error(format!(
                    "timed out shutting down thread {thread_id} before changing its history"
                )));
            }
        }
        tokio::time::timeout(
            Duration::from_secs(10),
            shutdown_drain.wait_for(|drained| *drained),
        )
        .await
        .map_err(|_| {
            internal_error(format!(
                "timed out waiting for thread {thread_id} listener to drain shutdown events"
            ))
        })?
        .map_err(|_| {
            internal_error(format!(
                "thread {thread_id} listener stopped before draining shutdown events"
            ))
        })?;
        // Shutdown drains accepted settings changes. Snapshot the final state while
        // preserving the replacement lifetime prepared before shutdown.
        let cancellation = runtime_snapshot
            .config
            .config_layer_stack
            .mcp_ema_cancellation()
            .clone();
        let mut config = thread.config().await.as_ref().clone();
        config.config_layer_stack = config
            .config_layer_stack
            .with_mcp_ema_cancellation(cancellation);
        runtime_snapshot.config = config;
        runtime_snapshot.settings = thread.restorable_thread_settings().await;
        Ok(runtime_snapshot)
    }

    pub(super) async fn remove_drained_history_runtime(
        &self,
        thread_id: ThreadId,
        thread: &Arc<CodexThread>,
    ) -> Result<(), JSONRPCErrorError> {
        // Retain subscriptions and thread state across the replacement.
        self.thread_manager
            .remove_thread_if_matches(&thread_id, thread)
            .await
            .ok_or_else(|| {
                internal_error(format!(
                    "thread {thread_id} disappeared before history cutover"
                ))
            })?;
        Ok(())
    }
}

fn parse_branch_id(value: &str) -> Result<RewindBranchId, JSONRPCErrorError> {
    ThreadId::from_string(value)
        .map(RewindBranchId)
        .map_err(|error| invalid_request(format!("invalid branch leaf ID: {error}")))
}

async fn rewind_runtime_busy_error(thread: &CodexThread) -> JSONRPCErrorError {
    let terminals = thread.list_background_terminals().await;
    let blocker = match terminals.as_slice() {
        [] => return rewind_busy_error(),
        [one] => format!("background terminal {} is still running", one.process_id),
        [first, ..] => format!(
            "{} background terminals are still running (including {})",
            terminals.len(),
            first.process_id
        ),
    };
    invalid_request(format!(
        "{blocker}. Open /ps to inspect or stop running processes, or retry rewind after they finish."
    ))
}

fn rewind_busy_error() -> JSONRPCErrorError {
    invalid_request("cannot change branches while the thread has active or pending work")
}

fn history_rewind_error(history_changed: bool, message: impl Into<String>) -> JSONRPCErrorError {
    let mut error = internal_error(message);
    error.data = Some(json!({ "historyChanged": history_changed }));
    error
}
