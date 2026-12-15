//! UI admission for a user turn whose destination was captured before it entered the mailbox.

use super::App;
use super::AppCommand;
use super::AppRunControl;
use super::AppServerSession;
use super::QueueEvent;
use super::Result;
use super::ThreadId;
use super::TypedRequestError;
use super::turn_submissions::SubmissionEvent;
use crate::app_event::AppEvent;
use crate::app_server_session::UnsupportedLegacyPermissionProfile;
use crate::tui;
use tokio::sync::mpsc;

impl App {
    pub(super) async fn recover_captured_user_turn(
        &mut self,
        thread_id: ThreadId,
        op: &AppCommand,
    ) {
        let draft = self.user_turn_draft(thread_id, op).await;
        self.restore_submission_drafts(
            thread_id,
            None,
            vec![draft],
            super::turn_submissions::DraftDisposition::Recover { uncertain_id: None },
        )
        .await;
    }

    /// Finish receipts already delivered to this mailbox before classifying
    /// outstanding requests as uncertain. Never dispatch more work on the old connection.
    pub(super) async fn retire_connection_input(
        &mut self,
        server: &AppServerSession,
        events: &mut mpsc::UnboundedReceiver<AppEvent>,
    ) {
        let owner = server.backend_id();
        let mut unsent = Vec::new();
        for _ in 0..events.len() {
            let Ok(event) = events.try_recv() else {
                break;
            };
            let event = match event {
                AppEvent::ThreadViewEvent { view_id, event }
                    if view_id.backend_id == Some(owner)
                        || &view_id == self.chat_widget.view_id() =>
                {
                    *event
                }
                event => event,
            };
            match event {
                AppEvent::Queue(receipt @ QueueEvent::Removed { .. }) => {
                    self.handle_queue_event(server, receipt).await;
                }
                AppEvent::SubmitThreadOp {
                    thread_id,
                    op: op @ AppCommand::UserTurn { .. },
                } if self.current_displayed_thread_id() == Some(thread_id)
                    || self.retained_thread_on_backend(thread_id, owner)
                    || self.agents_overview.input_states.contains_key(&thread_id) =>
                {
                    unsent.push((thread_id, op));
                }
                _ => {}
            }
        }
        // Each recovery prepends. Admitted work preceded the unadmitted mailbox tail.
        for (thread, op) in unsent.into_iter().rev() {
            self.recover_captured_user_turn(thread, &op).await;
        }
        self.handle_submission_event(server, SubmissionEvent::Retire)
            .await;
        self.sync_frontend_requests();
        self.chat_widget.project_server_queue_mutation(false);
        for (thread, text) in self.queued_messages.retire() {
            self.restore_message_edits(thread, vec![text.into()]).await;
        }
    }

    pub(super) async fn dispatch_captured_user_turn(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        thread_id: ThreadId,
        mut op: AppCommand,
    ) -> Result<AppRunControl> {
        if self.chat_widget.thread_id() != Some(thread_id) {
            // Thread-scoped input remains with the originating draft; the selected widget's
            // model, program and permissions cannot authorize it after a focus switch.
            self.recover_captured_user_turn(thread_id, &op).await;
            return Ok(AppRunControl::Continue);
        }
        if self.chat_widget.defer_pending_turn_for_model_settings() {
            return Ok(AppRunControl::Continue);
        }
        if let AppCommand::UserTurn { model, .. } = &op
            && let Err(message) = self.daybreak_program_for_turn(thread_id, model)
        {
            self.recover_captured_user_turn(thread_id, &op).await;
            self.chat_widget.add_error_message(message);
            return Ok(AppRunControl::Continue);
        }
        self.chat_widget
            .apply_automatic_model_switch_to_pending_turn(&mut op);
        let screen_size = tui.prepare_draw_size()?;
        self.handle_draw_pre_render(tui, screen_size)?;
        if self.transcript_reflow.has_pending_reflow() {
            self.transcript_reflow.schedule_immediate();
            self.maybe_run_resize_reflow(tui, screen_size)?;
        }
        self.chat_widget.pre_draw_tick();
        self.render_chat_widget_frame(tui, screen_size)?;
        self.chat_widget.prepare_local_op_submission(&op);
        let replaces_pending_steer = matches!(
            &op,
            AppCommand::UserTurn {
                pending_steer_replacement: Some(_),
                ..
            }
        );
        if let Err(error) = self.submit_thread_op(server, thread_id, op).await {
            if replaces_pending_steer {
                self.chat_widget.abort_pending_steer_replacement();
            }
            if self.recover_transport_error(&error) {
                return Ok(AppRunControl::Continue);
            }
            let unsupported_permissions = error
                .downcast_ref::<UnsupportedLegacyPermissionProfile>()
                .is_some();
            if unsupported_permissions {
                self.chat_widget.set_queue_autosend_suppressed(true);
            }
            let handled = (matches!(
                error.downcast_ref::<TypedRequestError>(),
                Some(TypedRequestError::Server { method, .. }) if method == "turn/start"
            ) || unsupported_permissions)
                && self
                    .chat_widget
                    .handle_turn_start_rejection(format!("Failed to start turn: {error:#}"));
            if !handled {
                return Err(error);
            }
            tracing::error!(error = ?error, "failed to start turn through app server");
        }
        Ok(AppRunControl::Continue)
    }
}
