//! The selected backend owns the App's native-ID state. Parked backends keep their
//! connection, drafts and approval custody out of the selected backend's namespace.

use super::App;
use super::RuntimeApprovalPolicyOverride;
use super::RuntimePermissionProfileOverride;
use super::SideThreadState;
use super::THREAD_EVENT_CHANNEL_CAPACITY;
use super::accounts::AccountUi;
use super::agent_navigation::AgentNavigationState;
use super::agents_overview::AGENTS_OVERVIEW_VIEW_ID;
use super::app_server_event_targets::ServerNotificationThreadTarget;
use super::app_server_event_targets::server_notification_thread_target;
use super::app_server_event_targets::server_request_thread_id;
use super::app_server_requests::BufferedServerRequest;
use super::app_server_requests::PendingAppServerRequests;
use super::backend_sessions::BackendSession;
use super::farm;
use super::reconnect;
use super::session_draft::ParkedSessionDraft;
use super::thread_delivery::ThreadDelivery;
use super::thread_events::ThreadEventChannel;
use super::turn_submissions::SelectionAfter;
use super::turn_submissions::SubmissionEvent;
use crate::AppServerTarget;
use crate::app::visit_history::VisitId;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::app_server_session::AppServerBootstrap;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::AppServerSessionEvent;
use crate::app_server_session::AppServerStartedThread;
use crate::app_server_session::BootstrapAccount;
use crate::backend_id::BackendId;
use crate::chatwidget::ChatWidget;
use crate::chatwidget::ThreadInputState;
use crate::key_hint::KeyBinding;
use crate::legacy_core::config::Config;
use crate::legacy_core::config::ConfigOverrides;
use crate::model_catalog::ModelCatalog;
use crate::tui;
use crate::version::CODEX_CLI_VERSION;
use codex_app_server_client::AppServerEvent;
use codex_app_server_protocol::ServerNotification;
use codex_config::types::ApprovalsReviewer;
use codex_protocol::ThreadId;
use color_eyre::Result;
use crossterm::event::KeyCode;
use futures::stream::FuturesUnordered;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::sync::mpsc::unbounded_channel;
use tokio_stream::StreamExt;
use toml::Value as TomlValue;

#[derive(Clone, Copy)]
pub(super) struct OpenThread {
    pub(super) backend: BackendId,
    pub(super) thread_id: ThreadId,
    pub(super) from: OpenFrom,
}

#[derive(Clone, Copy)]
pub(super) enum OpenFrom {
    Agents,
    Trail { id: VisitId, generation: u64 },
}

impl OpenThread {
    pub(super) fn after(self) -> SelectionAfter {
        match self.from {
            OpenFrom::Agents => SelectionAfter::SelectOnly,
            OpenFrom::Trail { id, .. } => SelectionAfter::Visit(id),
        }
    }
}

pub(super) struct Prepared {
    connection: BackendSession,
    config: Config,
    bootstrap: AppServerBootstrap,
}

impl Prepared {
    pub(in crate::app) fn new(
        session: AppServerSession,
        config: Config,
        bootstrap: AppServerBootstrap,
    ) -> Self {
        Self {
            connection: BackendSession::new(session),
            config,
            bootstrap,
        }
    }
}

pub(super) fn ssh_action_required(error: &color_eyre::Report) -> bool {
    error.chain().any(|source| {
        source
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| {
                matches!(
                    codex_app_server_client::ssh_connection_failure(error),
                    Some(codex_app_server_client::SshConnectionFailure::ActionRequired)
                ) || matches!(
                    error.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::InvalidData
                )
            })
    })
}

pub(super) async fn prepare(
    selection: OpenThread,
    target: AppServerTarget,
    mut config: Config,
) -> Result<Box<Prepared>> {
    let mut session = AppServerSession::new(
        selection.backend,
        crate::app_server_connection::connect(&target).await?,
        target.thread_params_mode(),
    );
    let thread = session
        .thread_read(selection.thread_id, /*include_turns*/ false)
        .await?;
    if target.uses_remote_workspace() {
        // The seed here supplies local presentation and compatibility configuration.
        // Thread settings come from the selected server, not the outgoing workspace.
        config.model_provider_id.clone_from(&thread.model_provider);
        config.model = None;
        config.model_reasoning_effort = None;
        config.service_tier = None;
    }
    let bootstrap = session
        .bootstrap_saved_thread(&config, selection.thread_id, thread)
        .await?;
    Ok(Box::new(Prepared::new(session, config, bootstrap)))
}

#[derive(Default)]
pub(super) struct Handoffs {
    pub(super) requested: Option<OpenThread>,
    parked: HashMap<BackendId, ParkedBackend>,
}

struct ParkedBackend {
    connection: BackendSession,
    state: RetainedBackend,
}

struct RetainedBackend {
    config: Config,
    settings: crate::local_settings::LocalSettings,
    harness_overrides: ConfigOverrides,
    cli_kv_overrides: Vec<(String, TomlValue)>,
    catalog: Arc<ModelCatalog>,
    account: BootstrapAccount,
    reconnect: reconnect::ReconnectState,
    working_directory_override: Option<PathBuf>,
    approval_policy: Option<RuntimeApprovalPolicyOverride>,
    reviewer: Option<ApprovalsReviewer>,
    permissions: Option<RuntimePermissionProfileOverride>,
    threads: HashMap<ThreadId, ThreadEventChannel>,
    navigation: AgentNavigationState,
    approvals: PendingAppServerRequests,
    dispatched_requests: HashMap<ThreadId, Vec<BufferedServerRequest>>,
    pending_requests: Vec<BufferedServerRequest>,
    inputs: HashMap<ThreadId, ThreadInputState>,
    blank_sessions: HashMap<ThreadId, AppServerStartedThread>,
    draft: Option<Box<ParkedSessionDraft>>,
    selected_profiles: HashMap<ThreadId, String>,
    side_threads: HashMap<ThreadId, SideThreadState>,
    abandoned_side_threads: HashSet<ThreadId>,
}

impl Handoffs {
    pub(super) fn can_reuse(&self, backend: BackendId) -> bool {
        self.parked.get(&backend).is_some_and(|parked| {
            !parked.state.reconnect.offline && parked.connection.is_listening(backend)
        })
    }

    pub(super) fn config_for(&self, backend: BackendId) -> Option<&Config> {
        self.parked.get(&backend).map(|parked| &parked.state.config)
    }

    pub(super) async fn next_event(&mut self) -> (BackendId, Option<AppServerSessionEvent>) {
        let mut pending = self
            .parked
            .values_mut()
            .filter(|parked| {
                !parked.state.reconnect.offline
                    && parked.connection.is_listening(parked.connection.owner())
            })
            .map(|parked| parked.connection.next_event(/*paused*/ false))
            .collect::<FuturesUnordered<_>>();
        match pending.next().await {
            Some(event) => event,
            None => std::future::pending().await,
        }
    }
}

impl App {
    pub(super) async fn retain_parked_event(
        &mut self,
        owner: BackendId,
        event: Option<AppServerSessionEvent>,
    ) {
        let Some(parked) = self.backend_handoffs.parked.get_mut(&owner) else {
            return;
        };
        let Some(event) = event else {
            parked.state.mark_disconnected();
            return;
        };
        if event.backend_id != owner {
            return;
        }
        match event.event {
            AppServerEvent::Disconnected { .. } => parked.state.mark_disconnected(),
            AppServerEvent::ServerRequest(request) => {
                // Do not answer (or present) another backend's permissions from the selected chat.
                parked
                    .state
                    .pending_requests
                    .push(BufferedServerRequest::new(
                        *request,
                        &parked.connection.session().request_handle(),
                    ));
            }
            AppServerEvent::ServerNotification(notification) => {
                if let ServerNotification::ServerRequestResolved(resolved) = notification.as_ref() {
                    parked
                        .state
                        .pending_requests
                        .retain(|pending| pending.request.id() != &resolved.request_id);
                    if let Some(requests) = ThreadId::from_string(&resolved.thread_id)
                        .ok()
                        .and_then(|id| parked.state.dispatched_requests.get_mut(&id))
                    {
                        requests.retain(|pending| pending.request.id() != &resolved.request_id);
                    }
                    parked
                        .state
                        .approvals
                        .resolve_notification(&resolved.thread_id, &resolved.request_id);
                }
                if let ServerNotificationThreadTarget::Thread(thread_id) =
                    server_notification_thread_target(&notification)
                {
                    let removed = matches!(
                        notification.as_ref(),
                        ServerNotification::ThreadArchived(_)
                            | ServerNotification::ThreadDeleted(_)
                    );
                    if let Some(channel) = parked.state.threads.get_mut(&thread_id) {
                        if matches!(notification.as_ref(), ServerNotification::ThreadClosed(_)) {
                            channel.mark_replay_only();
                        }
                        channel.store.lock().await.push_notification(*notification);
                    }
                    if removed {
                        self.forget_visits(owner, thread_id);
                    }
                }
            }
            AppServerEvent::Lagged { .. } => {
                // Inventory and history are refreshed when this backend is selected.
            }
        }
    }
}

impl RetainedBackend {
    fn mark_disconnected(&mut self) {
        self.reconnect.offline = true;
        self.pending_requests.clear();
    }

    async fn abandon_disconnected_epoch(&mut self) {
        self.pending_requests.clear();
        self.dispatched_requests.clear();
        self.approvals.clear();
        self.blank_sessions.clear();
        let mut connection_epoch = self.reconnect.connection_epoch;
        connection_epoch.advance();
        self.reconnect = reconnect::ReconnectState {
            connection_epoch,
            ..Default::default()
        };
        for input in self.inputs.values_mut() {
            input.reconnect_pending = true;
        }
        for channel in self.threads.values_mut() {
            let mut replacement = ThreadEventChannel::for_connection_epoch(
                THREAD_EVENT_CHANNEL_CAPACITY,
                self.reconnect.connection_epoch,
            );
            let input = channel.store.lock().await.input_state.take();
            if let Some(mut input) = input {
                input.reconnect_pending = true;
                replacement.store.lock().await.input_state = Some(input);
            }
            replacement.mark_replay_only();
            *channel = replacement;
        }
    }
}

impl App {
    pub(super) fn parked_backends_block_reload(&self) -> bool {
        self.backend_handoffs.parked.values().any(|parked| {
            let state = &parked.state;
            state.draft.is_some()
                || !state.pending_requests.is_empty()
                || state
                    .inputs
                    .values()
                    .any(ThreadInputState::has_unsent_input)
                || state.threads.values().any(|channel| {
                    channel.store.try_lock().map_or(true, |store| {
                        store.has_pending_thread_approvals()
                            || store
                                .input_state
                                .as_ref()
                                .is_some_and(ThreadInputState::has_unsent_input)
                    })
                })
        })
    }

    pub(super) fn request_backend_thread(&mut self, backend: BackendId, thread_id: ThreadId) {
        self.request_backend_open(backend, thread_id, None);
    }

    pub(super) fn request_backend_open(
        &mut self,
        backend: BackendId,
        thread_id: ThreadId,
        visit: Option<VisitId>,
    ) {
        if self.pending_startup_thread_start {
            self.add_agents_overview_error(
                "Wait for the new conversation to finish opening before switching hosts.".into(),
            );
            return;
        }
        if self.chat_widget.session_draft.is_some() && self.chat_widget.has_unsent_input() {
            self.show_agents_overview_error(
                Some("Unsent draft"),
                "Press Esc to return to the draft. Send or clear it before opening another host."
                    .into(),
            );
            return;
        }
        if self.can_select_thread() {
            self.supersede_pending_navigation();
            let from = visit.map_or(OpenFrom::Agents, |id| OpenFrom::Trail {
                id,
                generation: self.navigation_generation(),
            });
            self.backend_handoffs.requested = Some(OpenThread {
                backend,
                thread_id,
                from,
            });
            self.set_agents_overview_opening(Some((backend, thread_id)));
        }
    }

    pub(super) fn backend_handoff_ready(&self) -> bool {
        !self.local_shell.blocks_reload()
            && matches!(self.farm.state, farm::FarmRequestState::Idle)
            && self.server_operations.is_empty()
            && !self.thread_delivery.has_pending_work()
            && self.queued_messages.mutations.is_empty()
            && self.pending_server_profiles.is_empty()
            && self.pending_plugin_enabled_writes.is_empty()
            && self.pending_hook_enabled_writes.is_empty()
            && self.account_ui.selection_request.is_none()
            && self.pending_shutdown_exit_thread_id.is_none()
            && !self.pending_startup_thread_start
    }

    pub(super) fn backend_open_is_visible(&mut self) -> bool {
        self.chat_widget
            .selected_index_for_present_view(AGENTS_OVERVIEW_VIEW_ID)
            .is_some()
    }

    pub(super) fn backend_open_is_current(&mut self, request: OpenThread) -> bool {
        match request.from {
            OpenFrom::Agents => self.backend_open_is_visible(),
            OpenFrom::Trail { generation, .. } => {
                self.navigation_generation() == generation
                    && self.overlay.is_none()
                    && self.chat_widget.no_modal_or_popup_active()
            }
        }
    }

    pub(super) fn prepare_backend_open(
        &self,
        selection: OpenThread,
        target: AppServerTarget,
    ) -> futures::future::BoxFuture<'static, Result<Option<Box<Prepared>>>> {
        if self.backend_handoffs.can_reuse(selection.backend)
            && let Some(parked) = self.backend_handoffs.parked.get(&selection.backend)
        {
            let handle = parked.connection.session().request_handle();
            return Box::pin(async move {
                if matches!(selection.from, OpenFrom::Trail { .. }) {
                    // Validate the parked host before taking down the currently visible chat.
                    crate::app_server_session::session_preparation::read_thread(
                        crate::app_server_session::session_preparation::RequestPolicy::Interactive,
                        &handle,
                        selection.thread_id,
                    )
                    .await?;
                }
                Ok(None)
            });
        }
        let config = self
            .backend_handoffs
            .config_for(selection.backend)
            .unwrap_or(&self.config)
            .clone();
        Box::pin(futures::TryFutureExt::map_ok(
            prepare(selection, target, config),
            Some,
        ))
    }

    pub(super) fn offline_agents_overview_key(&self) -> Option<KeyBinding> {
        matches!(
            self.app_server_target,
            AppServerTarget::Remote {
                endpoint: codex_app_server_client::RemoteAppServerEndpoint::Ssh { .. },
            }
        )
        .then(|| {
            self.keymap
                .app
                .open_agents
                .first()
                .copied()
                .unwrap_or_else(|| crate::key_hint::alt(KeyCode::Left))
        })
    }

    pub(super) fn hint_offline_agents_overview(&mut self) {
        if let Some(binding) = self.offline_agents_overview_key() {
            self.chat_widget.hint_offline_agents_overview(binding);
        }
    }

    async fn park_backend(&mut self, server: &AppServerSession) {
        self.handle_submission_event(server, SubmissionEvent::Retire)
            .await;
        self.sync_frontend_requests();
        for (thread_id, item) in self.queued_messages.retire() {
            self.restore_queued_edit(thread_id, item).await;
        }
        self.retain_overview_origin().await;
        self.store_active_thread_receiver().await;
        self.abort_all_thread_event_listeners();
        self.retire_background_voice();
        self.retire_work_connection();
        self.cancel_transcript_export();
        self.saved_openings.abandon();
        self.clear_recap_request(crate::app_event::RecapTrigger::Manual);
        self.cancel_pending_key_chord();
        self.overlay = None;
        self.pending_mouse_paste = None;
        self.commit_animation = None;
        self.pending_revert = None;
        self.rewind = None;
        self.pending_thread_switch_resets = 0;
        self.active_thread_id = None;
        self.active_thread_rx = None;
        self.primary_thread_id = None;
        self.primary_session_configured = None;
        self.pending_shutdown_exit_thread_id = None;
        self.pending_primary_events.clear();
        self.thread_delivery = ThreadDelivery::new();
        self.pending_server_profiles.clear();
        self.agents_overview.requested_permission_profiles.clear();
        self.pending_thread_links.clear();
        self.temporary_structured_requests.clear();
        self.pending_plugin_enabled_writes.clear();
        self.pending_hook_enabled_writes.clear();
        self.pending_mcp_login_start = None;
        self.active_mcp_login_ids.clear();
        self.pending_realtime_speech_replay.clear();
        self.pending_realtime_transcript_replay.clear();
        self.realtime_replay_order.clear();
        self.side_companions.clear();
        self.sidebars.clear();
        self.zoomed_thread = None;
        self.last_subagent_backfill_attempt = None;
        self.pending_server_version_notice = None;
        self.startup_pending_protected_request = false;
        self.rate_limit_refresh_state.invalidate_recovery();
        self.rate_limit_hard_stop_generation = self.rate_limit_hard_stop_generation.wrapping_add(1);
        self.account_ui = AccountUi::default();
        self.retained_analytics = None;
        self.skill_load_warnings.clear();
        for (_, cancellation) in self.pending_thread_name_suggestions.drain() {
            cancellation.cancel();
        }
    }

    pub(super) async fn commit_backend_handoff(
        &mut self,
        tui: &mut tui::Tui,
        backend: &mut BackendSession,
        event_rx: &mut mpsc::UnboundedReceiver<AppEvent>,
        selection: OpenThread,
        target: AppServerTarget,
        prepared: Option<Box<Prepared>>,
    ) -> Result<()> {
        if prepared.is_some()
            && let Some(parked) = self.backend_handoffs.parked.get_mut(&selection.backend)
        {
            parked.state.abandon_disconnected_epoch().await;
        }
        self.recover_mailbox_user_turns(backend.owner(), event_rx)
            .await;
        self.park_backend(backend.session()).await;
        let pending = self.mount_backend(
            tui,
            backend,
            event_rx,
            selection,
            target,
            prepared.map(|prepared| *prepared),
        )?;
        for request in pending {
            if let Some(thread_id) = server_request_thread_id(&request.request) {
                self.agents_overview
                    .dispatched_requests
                    .entry(thread_id)
                    .or_default()
                    .push(request);
            } else {
                self.handle_server_request_event(backend.session(), request)
                    .await;
            }
        }
        tui.frame_requester().schedule_frame();
        Ok(())
    }

    fn mount_backend(
        &mut self,
        tui: &mut tui::Tui,
        backend: &mut BackendSession,
        event_rx: &mut mpsc::UnboundedReceiver<AppEvent>,
        selection: OpenThread,
        target: AppServerTarget,
        prepared: Option<Prepared>,
    ) -> Result<Vec<BufferedServerRequest>> {
        let old_owner = backend.owner();
        let returning = self.backend_handoffs.parked.remove(&selection.backend);
        let (destination, config, account, catalog, model, returning) =
            if let Some(prepared) = prepared {
                let model = prepared.bootstrap.default_model;
                let catalog = Arc::new(
                    ModelCatalog::new(
                        prepared.bootstrap.available_models,
                        prepared.bootstrap.catalog_provider,
                    )
                    .for_backend(selection.backend, &mut self.provider_writes)
                    .with_collaboration_modes(prepared.bootstrap.collaboration_modes),
                );
                let returning = returning.map(|parked| parked.state);
                (
                    prepared.connection,
                    prepared.config,
                    prepared.bootstrap.account,
                    catalog,
                    model,
                    returning,
                )
            } else {
                let Some(ParkedBackend { connection, state }) = returning else {
                    color_eyre::eyre::bail!("selected backend disappeared before handoff");
                };
                (
                    connection,
                    state.config.clone(),
                    state.account.clone(),
                    Arc::clone(&state.catalog),
                    state.config.model.clone(),
                    Some(state),
                )
            };
        assert_eq!(destination.owner(), selection.backend);

        self.reset_for_thread_switch(tui)?;
        self.backend_handoffs.parked.insert(
            old_owner,
            ParkedBackend {
                connection: std::mem::replace(backend, destination),
                state: RetainedBackend {
                    config: std::mem::replace(&mut self.config, config),
                    settings: self.local_settings.clone(),
                    harness_overrides: std::mem::take(&mut self.harness_overrides),
                    cli_kv_overrides: std::mem::take(&mut self.cli_kv_overrides),
                    catalog: std::mem::replace(&mut self.model_catalog, catalog),
                    account: self.chat_widget.account_state(),
                    reconnect: std::mem::take(&mut self.reconnect),
                    working_directory_override: self.runtime_working_directory_override.take(),
                    approval_policy: self.runtime_approval_policy_override.take(),
                    reviewer: self.runtime_approvals_reviewer_override.take(),
                    permissions: self.runtime_permission_profile_override.take(),
                    threads: std::mem::take(&mut self.thread_event_channels),
                    navigation: std::mem::take(&mut self.agent_navigation),
                    approvals: std::mem::take(&mut self.pending_app_server_requests),
                    dispatched_requests: std::mem::take(
                        &mut self.agents_overview.dispatched_requests,
                    ),
                    pending_requests: Vec::new(),
                    inputs: std::mem::take(&mut self.agents_overview.input_states),
                    blank_sessions: std::mem::take(&mut self.agents_overview.blank_sessions),
                    draft: self.agents_overview.parked_draft.take(),
                    selected_profiles: std::mem::take(
                        &mut self.agents_overview.selected_permission_profiles,
                    ),
                    side_threads: std::mem::take(&mut self.side_threads),
                    abandoned_side_threads: std::mem::take(&mut self.abandoned_side_threads),
                },
            },
        );

        let (sender, receiver) = unbounded_channel();
        self.app_event_tx = AppEventSender::for_app(sender);
        *event_rx = receiver;
        self.app_server_target = target;
        self.agents_overview_backend_changed(old_owner, selection.backend);
        self.local_settings = self.local_settings.reloaded(&self.config);
        let mut pending = Vec::new();
        if let Some(parked) = returning {
            self.local_settings = parked.settings;
            self.harness_overrides = parked.harness_overrides;
            self.cli_kv_overrides = parked.cli_kv_overrides;
            self.reconnect = parked.reconnect;
            self.runtime_working_directory_override = parked.working_directory_override;
            self.runtime_approval_policy_override = parked.approval_policy;
            self.runtime_approvals_reviewer_override = parked.reviewer;
            self.runtime_permission_profile_override = parked.permissions;
            self.thread_event_channels = parked.threads;
            self.agent_navigation = parked.navigation;
            self.agent_navigation.picker_refresh = None;
            self.pending_app_server_requests = parked.approvals;
            self.agents_overview.dispatched_requests = parked.dispatched_requests;
            self.agents_overview.input_states = parked.inputs;
            self.agents_overview.blank_sessions = parked.blank_sessions;
            self.agents_overview.parked_draft = parked.draft;
            self.agents_overview.selected_permission_profiles = parked.selected_profiles;
            self.side_threads = parked.side_threads;
            self.abandoned_side_threads = parked.abandoned_side_threads;
            pending = parked.pending_requests;
        }
        self.bind_backend_workspace(backend.session(), self.config.cwd.to_path_buf());
        let mut init =
            self.chatwidget_init_for_forked_or_resumed_thread(tui, self.config.clone(), None);
        init.model = model;
        init.account = account;
        init.backend_authority = backend.session().backend_authority;
        let mut widget = ChatWidget::new_with_app_event(init);
        widget.last_terminal_title = self.chat_widget.last_terminal_title.take();
        widget.remote_connection = self.chat_widget.remote_connection.take();
        widget.app_server_path_convention = backend.session().path_convention();
        widget.snapshot_local_images = self.app_server_target.uses_remote_workspace();
        widget.windows_sandbox_local_server = self.chat_widget.windows_sandbox_local_server;
        self.chat_widget = widget;
        self.refresh_server_version_overview_notice(CODEX_CLI_VERSION);
        self.enqueue_overview_attachment(backend.session(), selection.thread_id, selection.after());
        Ok(pending)
    }
}
