use crate::app_server_session::AppServerSession;
use codex_features::Feature;

use super::App;

impl App {
    pub(super) async fn start_mention_search(
        &mut self,
        server: &mut AppServerSession,
        query: String,
    ) {
        server.task_search.cancel();
        let remote = server.uses_remote_workspace();
        if remote {
            self.file_search.cancel_remote_query();
            if self.reconnect.offline || query.is_empty() {
                return;
            }
        } else {
            self.file_search.on_user_query(query.clone());
        }
        let Some(thread_id) = self.active_thread_id else {
            return;
        };
        let search_tasks = server.task_tools_available(thread_id)
            && self.config.features.enabled(Feature::MentionsV2);
        if !remote && !search_tasks {
            return;
        }
        let Some(cwd) = self
            .thread_cwd(thread_id)
            .await
            .map(|cwd| cwd.to_path_buf())
            .or_else(|| (!remote).then(|| self.config.cwd.to_path_buf()))
        else {
            return;
        };
        if remote {
            self.file_search
                .start_remote_query(server, thread_id, cwd.clone(), query.clone());
        }
        if search_tasks {
            server.task_search.spawn(
                server.request_handle(),
                query,
                thread_id,
                cwd,
                self.app_event_tx.clone(),
            );
        }
    }
}
