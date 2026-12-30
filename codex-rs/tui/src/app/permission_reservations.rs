//! Permission admission belongs to the exact settings request, not its profile name.

use super::App;
use super::PermissionProfileSelection;
use super::ThreadId;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub(in crate::app) struct PendingPermissionProfile {
    pub(in crate::app) request_id: Uuid,
    pub(in crate::app) selection: PermissionProfileSelection,
}

impl App {
    pub(in crate::app) fn owns_pending_permission_profile(
        &self,
        thread_id: ThreadId,
        request_id: Uuid,
    ) -> bool {
        self.pending_server_profiles
            .get(&thread_id)
            .is_some_and(|pending| pending.request_id == request_id)
    }

    pub(in crate::app) fn show_permission_receipt(&mut self, label: &str) {
        let message = if self.chat_widget.is_user_turn_pending_or_running() {
            format!("{label} applies from the next model step. Pending approvals stay open.")
        } else {
            format!("Permission selection requested: {label}")
        };
        self.chat_widget
            .add_to_history(crate::history_cell::new_info_event(message, None).into_receipt());
    }
}
