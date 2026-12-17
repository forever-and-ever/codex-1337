use super::App;
use super::turn_submissions::ui_requests::UiRequestKind;
use super::turn_submissions::ui_requests::UiRequestScope;
use crate::app_server_session::AppServerSession;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::WeeklyReserveParams;
use codex_app_server_protocol::WeeklyReserveResponse;

impl App {
    pub(super) fn weekly_reserve(&mut self, server: &mut AppServerSession, percent: Option<u8>) {
        let thread = self.current_displayed_thread_id();
        if self.account_ui.changing_login(thread) {
            self.chat_widget
                .add_error_message("Wait for the account switch before using /reserve.".into());
            return;
        }
        let expected = self.account_ui.displayed_login(thread).map(str::to_owned);
        let params = WeeklyReserveParams {
            expected_account_id: expected.clone(),
            thread_id: thread.map(|id| id.to_string()),
            new_thread: thread.is_none().then(|| {
                server.draft_account_params(
                    self.chat_widget.config_ref(),
                    &self.chat_widget.draft_context,
                )
            }),
            percent,
        };
        let request_id = server.next_request_id();
        self.request_server(
            server,
            thread.map_or(UiRequestScope::Connection, UiRequestScope::DisplayedThread),
            if percent.is_some() { UiRequestKind::Mutation } else { UiRequestKind::ReadOnly },
            "Weekly ChatGPT reserve",
            move |handle| async move {
                handle.request_typed::<WeeklyReserveResponse>(ClientRequest::WeeklyReserve { request_id, params }).await
            },
            move |app, _, result| {
                // A successful write can invalidate the account read before this reply arrives.
                if app.current_displayed_thread_id() != thread
                    || app.account_ui.changing_login(thread)
                    || expected.as_deref().is_some_and(|id| app.account_ui.displayed_login(thread) != Some(id))
                    || !app.chat_widget.config_ref().model_provider.requires_openai_auth
                {
                    return Ok(());
                }
                match result {
                    Ok(reply) => {
                        let message = match reply.percent {
                            0 => "Weekly ChatGPT reserve is off for this account.".to_owned(),
                            100 => "Weekly ChatGPT reserve: 100%. Codex blocks all new requests on this account.".to_owned(),
                            n => format!("Weekly ChatGPT reserve: {n}% for this account. Codex winds down at {}% left and blocks new requests at {n}%.", n + 1),
                        };
                        app.chat_widget.add_info_message(message, Some("/reserve 10  ·  /reserve off".into()));
                    }
                    Err(error) => app.chat_widget.add_error_message(error.to_string()),
                }
                Ok(())
            },
        );
    }
}
