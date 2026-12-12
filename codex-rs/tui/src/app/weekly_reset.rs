use super::App;
use super::turn_submissions::ui_requests::UiRequestKind;
use super::turn_submissions::ui_requests::UiRequestScope;
use crate::app_event::RateLimitRefreshOrigin;
use crate::app_server_session::AppServerSession;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::SetWeeklyResetParams;
use codex_app_server_protocol::WeeklyReset;
use codex_app_server_protocol::WeeklyResetState;
use codex_app_server_protocol::WeeklyResetUpdate;

impl App {
    pub(super) fn set_weekly_reset(
        &mut self,
        server: &mut AppServerSession,
        params: SetWeeklyResetParams,
    ) {
        let Some(pending) = self.chat_widget.begin_weekly_reset(&params) else {
            return;
        };
        let request_id = server.next_request_id();
        self.request_server(
            server,
            UiRequestScope::Connection,
            UiRequestKind::Mutation,
            "Weekly auto-redeem",
            move |handle| async move {
                handle
                    .request_typed::<WeeklyResetUpdate>(ClientRequest::SetWeeklyReset {
                        request_id,
                        params,
                    })
                    .await
            },
            move |app, server, result| {
                if let Ok(update) = &result {
                    app.weekly_reset_updated(server, update.reset.clone());
                }
                app.chat_widget
                    .finish_weekly_reset(pending, result.map(|_| ()).map_err(ToString::to_string));
                Ok(())
            },
        );
    }

    pub(super) fn weekly_reset_updated(&mut self, server: &AppServerSession, update: WeeklyReset) {
        let state = update.state;
        let still_armed = state == WeeklyResetState::Armed && self.chat_widget.weekly_reset_armed();
        if !self.chat_widget.observe_weekly_reset(update) {
            return;
        }
        if state == WeeklyResetState::Redeemed {
            self.rate_limit_refresh_state.invalidate_recovery();
            self.chat_widget.clear_backend_banner();
            self.refresh_rate_limits(server, RateLimitRefreshOrigin::Recovery);
        } else if still_armed {
            // An expiring credit may have been used without consuming the named arm.
            self.refresh_rate_limits(server, RateLimitRefreshOrigin::Recovery);
        }
    }
}
