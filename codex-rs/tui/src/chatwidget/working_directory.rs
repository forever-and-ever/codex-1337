//! Task directory presentation and local directory changes.

use super::*;
use crate::history_cell::McpInventoryLoadingCell;

pub(super) enum DirectoryDisplay {
    Compact,
    Full,
}

impl ChatWidget {
    pub(super) fn task_paths_are_local(&self) -> bool {
        !self.snapshot_local_images
            && self
                .remote_connection
                .as_ref()
                .is_none_or(|connection| connection.is_local_daemon)
    }

    pub(super) fn directory_display(&self, style: DirectoryDisplay) -> String {
        let task = self
            .draft_context
            .remote_cwd
            .as_deref()
            .filter(|cwd| cwd.is_absolute())
            .map_or_else(
                || self.session_cwd().inferred_native_path_string(),
                |cwd| cwd.display().to_string(),
            );
        // Equal path text only identifies the same directory on the same filesystem.
        let execution = self
            .primary_environment_cwd
            .as_ref()
            .filter(|cwd| !cwd.is_server_local() || cwd.path != task)
            .map(|cwd| format!("{}:{}", cwd.environment_id, cwd.path));
        match style {
            DirectoryDisplay::Compact => {
                let task = if self.task_paths_are_local() {
                    format_directory_display(Path::new(&task), /*max_width*/ None)
                } else {
                    task
                };
                match execution {
                    Some(execution) => format!("{task} · exec: {execution}"),
                    None => task,
                }
            }
            DirectoryDisplay::Full => match execution {
                Some(execution) => {
                    format!("Task directory: {task} · Execution directory: {execution}")
                }
                None => format!("Current working directory: {task}"),
            },
        }
    }

    pub(crate) fn can_change_working_directory(&self, thread_id: ThreadId) -> bool {
        let active = &self.transcript.active_cell;
        self.thread_id == Some(thread_id)
            && !self.active_side_conversation
            && !self.blocks_direct_input
            && !self.config.ephemeral
            && self.unified_exec_processes.is_empty()
            && !self.is_user_turn_pending_or_running()
            && !self.input_queue.has_queued_follow_up_messages()
            && self.input_queue.pending_steer.is_none()
            && active
                .as_ref()
                .is_none_or(|cell| !cell.as_any().is::<McpInventoryLoadingCell>())
    }

    pub(super) fn request_working_directory_change(&mut self, path: &str) {
        if !self.is_session_configured() {
            self.add_error_message(
                "The session must start before you can change its working directory.".to_string(),
            );
            return;
        }

        let Some(thread_id) = self.thread_id else {
            return;
        };
        if !self.can_change_working_directory(thread_id) {
            let message =
                "Changing directories requires an idle primary session without queued input.";
            self.app_event_tx.send(AppEvent::InsertHistoryCell(Box::new(
                history_cell::new_error_event(message.to_string()),
            )));
            return;
        }

        self.app_event_tx.send(AppEvent::ChangeWorkingDirectory {
            thread_id,
            requested_cwd: PathBuf::from(path),
        });
    }
}
