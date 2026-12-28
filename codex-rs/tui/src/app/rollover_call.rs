//! A server-wide request, including from an empty composer.
use super::App;
use super::turn_submissions::ui_requests::UiRequestKind;
use super::turn_submissions::ui_requests::UiRequestScope;
use crate::app_server_session::AppServerSession;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ServerRolloverCallParams;
use codex_app_server_protocol::ServerRolloverCallResponse;

impl App {
    pub(super) fn request_rollover_call(&mut self, server: &mut AppServerSession) {
        let request_id = server.next_request_id();
        self.request_server(
            server,
            UiRequestScope::Connection,
            UiRequestKind::Mutation,
            "Calling for server rollover",
            move |handle| async move {
                handle
                    .request_typed::<ServerRolloverCallResponse>(
                        ClientRequest::ServerRolloverCall {
                            request_id,
                            params: ServerRolloverCallParams::default(),
                        },
                    )
                    .await
            },
            |app, _, result| {
                let message = match result {
                    Ok(ServerRolloverCallResponse::NotPending) => {
                        "No server rollover pending.".to_string()
                    }
                    Ok(ServerRolloverCallResponse::Pending { invited: 0 }) => {
                        "No new tasks to notify.".to_string()
                    }
                    Ok(ServerRolloverCallResponse::Pending { invited: 1 }) => {
                        "Rollover notice queued for 1 task.".to_string()
                    }
                    Ok(ServerRolloverCallResponse::Pending { invited }) => {
                        format!("Rollover notice queued for {invited} tasks.")
                    }
                    Err(super::turn_submissions::SubmissionFailure::Rejected(error))
                        if crate::app_server_session::is_method_not_found(error) =>
                    {
                        "The running server doesn't support /rollover_call yet.".to_string()
                    }
                    Err(error) => {
                        app.chat_widget
                            .add_error_message(format!("Rollover call not confirmed: {error}"));
                        return Ok(());
                    }
                };
                app.chat_widget.add_info_message(message, None);
                Ok(())
            },
        );
    }
}
