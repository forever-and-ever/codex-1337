//! Navigation admission waits for outstanding configuration requests.

use super::AbsolutePathBuf;
use super::App;
use super::AppEvent;
use super::AppServerSession;
use super::turn_submissions;
use crate::app::agents_task_directory::TaskCreationOrigin;

impl App {
    pub(super) fn admit_overview_session(
        &mut self,
        app_server: &AppServerSession,
        cwd: Option<AbsolutePathBuf>,
    ) -> std::ops::ControlFlow<(), Option<AbsolutePathBuf>> {
        if !self.server_operations.is_empty() {
            let origin = TaskCreationOrigin::capture(self, app_server);
            self.request_server_prepared(
                app_server,
                turn_submissions::ui_requests::UiRequestScope::Connection,
                turn_submissions::ui_requests::UiRequestKind::ReadOnly,
                "Waiting to start a session",
                move |app, server| {
                    let current = origin.matches(app, server);
                    move |_| async move { Ok(current) }
                },
                move |app, server, ready| {
                    if matches!(ready, Ok(true)) && origin.matches(app, server) {
                        app.app_event_tx
                            .send(AppEvent::NewAgentsOverviewSession { origin, cwd });
                    }
                    Ok(())
                },
            );
            return std::ops::ControlFlow::Break(());
        }
        std::ops::ControlFlow::Continue(cwd)
    }
}
