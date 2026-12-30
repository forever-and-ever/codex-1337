use super::App;
use super::AppRunControl;
use super::AppServerSession;
use super::CODEX_CLI_VERSION;
use super::CleanupContinuation;
use super::NavigationIntent;
use super::PendingNavigation;
use super::Result;
use super::ResumeEffect;
use super::ResumePresentation;
use super::ResumePurpose;
use super::ResumeReady;
use super::ResumeSource;
use super::ResumeStage;
use super::SelectionAfter;
use super::SessionTarget;
use super::ThreadAttachPresentation;
use super::ThreadId;
use super::ThreadInputStateRestoreMode;
use super::api;
use super::tui;
use crate::app_server_session::session_preparation::ThreadMetadata;

impl App {
    pub(in crate::app) async fn select_agents_overview_thread_after(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        thread_id: ThreadId,
        after: SelectionAfter,
    ) -> Result<AppRunControl> {
        if self.current_displayed_thread_id() == Some(thread_id)
            && self.thread_unavailable(thread_id)
            && !self.chat_widget.is_external_writer_view()
            && matches!(after, SelectionAfter::SelectOnly)
        {
            return Box::pin(
                self.resume_target_session(
                    tui,
                    server,
                    SessionTarget {
                        backend_id: server.backend_id(),
                        path: self
                            .primary_session_configured
                            .as_ref()
                            .and_then(|session| session.rollout_path.clone()),
                        thread_id,
                        cwd: None,
                        history_mode: None,
                    },
                ),
            )
            .await;
        }
        if self.windows_sandbox_blocks_thread_switch() {
            return Ok(AppRunControl::Continue);
        }
        if self.current_displayed_thread_id() == Some(thread_id)
            && (!self.thread_unavailable(thread_id) || self.chat_widget.is_external_writer_view())
        {
            self.supersede_pending_navigation();
            if let Ok(mut state) = self.agents_overview.view_state.lock() {
                state.completion = Some(crate::bottom_pane::ViewCompletion::Accepted);
            }
            self.finish_selection_after(tui, server, after).await?;
            self.drive_server_operations(server);
            self.refresh_submission_preview();
            self.chat_widget.pre_draw_tick();
            return Ok(AppRunControl::Continue);
        }
        if self.reject_pending_permission_root_switch() {
            return Ok(AppRunControl::Continue);
        }
        self.enqueue_overview_attachment(server, thread_id, after, None);
        Ok(AppRunControl::Continue)
    }

    pub(in crate::app) fn enqueue_overview_attachment(
        &mut self,
        server: &AppServerSession,
        thread_id: ThreadId,
        after: SelectionAfter,
        seed: Option<Box<ThreadMetadata>>,
    ) {
        self.enqueue_navigation(
            server,
            NavigationIntent::Resume(ResumeStage::OverviewAdmitted {
                thread_id,
                after,
                seed,
            }),
        );
    }

    #[cfg(test)]
    pub(in crate::app) async fn select_agents_overview_thread_and_settle(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        thread_id: ThreadId,
    ) -> Result<AppRunControl> {
        let control = self
            .select_agents_overview_thread(tui, server, thread_id)
            .await?;
        if matches!(control, AppRunControl::Continue) {
            return Box::pin(self.settle_navigation(tui, server)).await;
        }
        Ok(control)
    }

    pub(super) fn saved_side_parent(
        &self,
        thread: &api::Thread,
        child: ThreadId,
    ) -> Option<ThreadId> {
        let parent = thread.attached_to_thread_id.as_deref()?;
        if !crate::app_server_session::is_side_thread(thread)
            || thread
                .forked_from_id
                .as_deref()
                .is_some_and(|id| id != parent)
            || self.startup_history_has_prompt()
            || self
                .startup_history_input
                .as_ref()
                .is_some_and(|input| input.resume_preset.is_some())
        {
            return None;
        }
        ThreadId::from_string(parent).ok().filter(|id| *id != child)
    }

    pub(super) async fn begin_overview_attachment(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        operation: PendingNavigation,
        thread_id: ThreadId,
        metadata: ThreadMetadata,
        after: SelectionAfter,
    ) -> Result<AppRunControl> {
        let thread = &metadata.thread;
        if thread.id != thread_id.to_string() {
            self.add_agents_overview_error(
                "The task read returned a different conversation; no attachment was attempted."
                    .into(),
            );
            return Ok(AppRunControl::Continue);
        }
        if thread.attached_to_thread_id.is_some() {
            let Some(parent) = self
                .saved_side_parent(thread, thread_id)
                .filter(|_| matches!(after, SelectionAfter::SelectOnly))
            else {
                self.add_agents_overview_error(
                    "Cannot open this attachment as a side chat.".into(),
                );
                return Ok(AppRunControl::Continue);
            };
            // Selecting a saved side is one navigation: restore the parent
            // first so a return always has a live destination on this backend.
            return Box::pin(self.select_agents_overview_thread_after(
                tui,
                server,
                parent,
                SelectionAfter::OpenSide {
                    parent,
                    child: thread_id,
                },
            ))
            .await;
        }
        let target = SessionTarget {
            backend_id: server.backend_id(),
            path: thread.path.clone(),
            thread_id,
            cwd: Some(thread.cwd.to_path_buf()),
            history_mode: Some(thread.history_mode),
        };
        if matches!(thread.status, api::ThreadStatus::NotLoaded) {
            let basis = match self.capture_resume_cwd_basis(server) {
                Ok(basis) => basis,
                Err(control) => return Ok(control),
            };
            let history_cwd = Some(thread.cwd.to_path_buf());
            return self
                .finish_resume_cwd(
                    tui,
                    server,
                    operation,
                    target,
                    basis,
                    history_cwd,
                    ResumeSource::Overview {
                        metadata: Box::new(metadata),
                        after,
                    },
                )
                .await;
        }
        let current_cwd = self.config.cwd.to_path_buf();
        let config_cwd = if self.app_server_target.uses_remote_workspace() {
            current_cwd.clone()
        } else {
            thread.cwd.to_path_buf()
        };
        let plan = self.capture_config_rebuild(config_cwd, Some(&current_cwd));
        self.start_resume_config_rebuild(
            server,
            operation,
            target,
            ResumeSource::Overview {
                metadata: Box::new(metadata),
                after,
            },
            plan,
        );
        Ok(AppRunControl::Continue)
    }

    pub(in crate::app) async fn retain_overview_origin(&mut self) {
        if let Some(thread_id) = self.current_displayed_thread_id()
            && !self.side_threads.contains_key(&thread_id)
        {
            if let Some(blank) = self.agents_overview.blank_sessions.get_mut(&thread_id)
                && let Some(channel) = self.thread_event_channels.get(&thread_id)
                && let Some(session) = channel.store.lock().await.session.as_ref()
            {
                blank.session = session.clone();
            }
            if let Some(input) = self.chat_widget.capture_thread_input_state() {
                self.agents_overview.input_states.insert(thread_id, input);
            }
        }
        let mut ids = self
            .thread_event_channels
            .keys()
            .copied()
            .collect::<Vec<_>>();
        ids.extend(
            self.agent_navigation
                .tracked_thread_ids()
                .into_iter()
                .filter(|id| !self.thread_event_channels.contains_key(id)),
        );
        let mut running = false;
        for thread_id in &ids {
            if self.side_threads.contains_key(thread_id) {
                continue;
            }
            if let Some(channel) = self.thread_event_channels.get(thread_id) {
                let store = channel.store.lock().await;
                running |= store.active_turn_id().is_some();
                if Some(*thread_id) != self.current_displayed_thread_id()
                    && let Some(input) = store.input_state.clone()
                {
                    self.agents_overview.input_states.insert(*thread_id, input);
                }
                let requests: Vec<_> = store
                    .pending_replay_requests()
                    .into_iter()
                    .filter_map(|request| {
                        self.pending_app_server_requests.buffered_request(request)
                    })
                    .collect();
                if !requests.is_empty() || self.removal_owns_subscription(*thread_id) {
                    self.agents_overview
                        .dispatched_requests
                        .entry(*thread_id)
                        .or_default()
                        .extend(requests);
                }
            } else {
                running |= self
                    .agent_navigation
                    .get(thread_id)
                    .is_some_and(|entry| entry.is_running);
            }
        }
        if running {
            for thread_id in ids {
                if !self.side_threads.contains_key(&thread_id) {
                    self.agents_overview
                        .dispatched_requests
                        .entry(thread_id)
                        .or_default();
                }
            }
        }
    }

    pub(super) async fn commit_overview_attachment(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        mut operation: PendingNavigation,
        ready: ResumeReady,
    ) -> Result<()> {
        let ResumeReady {
            context,
            started,
            presentation,
        } = ready;
        let ResumePurpose::Overview { baseline, after } = context.purpose else {
            unreachable!("overview commit requires its captured settings policy");
        };
        let thread_id = started.session.thread_id;
        let has_authoritative_mode = started.session.collaboration_mode.is_some();
        let restored_blank = matches!(presentation, ResumePresentation::CachedBlank);
        let read_only = matches!(presentation, ResumePresentation::ReadOnly { .. });
        self.local_settings = context.settings;
        self.config = context.config;
        self.refresh_server_version_overview_notice(CODEX_CLI_VERSION);
        tui.set_notification_settings(&self.local_settings.tui.notification_settings);
        self.file_search
            .update_search_dir(self.config.cwd.to_path_buf());
        if let Err(error) = Box::pin(self.replace_chat_widget_with_app_server_thread(
            tui,
            started,
            ThreadAttachPresentation::SessionLineage,
            None,
        ))
        .await
        {
            self.add_agents_overview_error(format!("Failed to attach to task: {error}"));
            if !read_only && !restored_blank && self.chat_widget.thread_id() != Some(thread_id) {
                self.start_navigation_cleanup(
                    operation,
                    server.request_handle(),
                    thread_id,
                    Vec::new(),
                    CleanupContinuation::Done,
                    false,
                );
            }
            return Ok(());
        }
        if let ResumePresentation::ReadOnly { notice, cause } = &presentation {
            self.apply_resumed_read_only(thread_id, *notice, cause);
        }
        let mut destination = self.chat_widget.config_ref().clone();
        if self.app_server_target.uses_remote_workspace() {
            destination.cwd.clone_from(&self.config.cwd);
            destination
                .workspace_roots
                .clone_from(&self.config.workspace_roots);
        }
        self.config = destination;
        self.restore_resume_permissions(&baseline, read_only);
        // Family discovery completes under this owner before the explicit fork continuation.
        // Keep restored source input parked until that continuation owns the fork.
        self.chat_widget.fork_in_progress = matches!(after, SelectionAfter::Fork);
        if let Some(mut input) = self.agents_overview.input_states.remove(&thread_id) {
            presentation.refresh_provider_error(&mut input);
            let pending_settings = restored_blank
                .then(|| input.pending_thread_settings.take())
                .flatten();
            let preserve_in_flight_turn =
                !read_only && self.active_turn_id_for_thread(thread_id).await.is_some();
            let accepted_mode =
                has_authoritative_mode.then(|| self.chat_widget.effective_collaboration_mode());
            let authority = if restored_blank {
                crate::chatwidget::ThreadInputSettingsAuthority::Retained
            } else {
                crate::chatwidget::ThreadInputSettingsAuthority::Session { accepted_mode }
            };
            self.chat_widget.restore_bound_thread_input_state(
                Some(input),
                ThreadInputStateRestoreMode {
                    preserve_in_flight_turn,
                },
                authority,
            );
            if let Some(settings) = pending_settings {
                self.chat_widget.on_thread_settings_updated(settings);
            }
            if !preserve_in_flight_turn && !matches!(after, SelectionAfter::Fork) {
                self.chat_widget.maybe_send_next_queued_input();
            }
        }
        self.deliver_startup_observer_input(server, thread_id, read_only);
        self.queue_farm_receipt_replay();
        operation.intent = NavigationIntent::Resume(ResumeStage::Following {
            thread_id,
            presentation,
            after,
        });
        self.spawn_resume_effect(
            &mut operation,
            server.request_handle(),
            ResumeEffect::Loaded(thread_id),
        );
        self.server_operations.navigation.current = Some(operation);
        Ok(())
    }
}
