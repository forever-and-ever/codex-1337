//! One automatic name claim, armed only by the fresh thread's creator.
//! Listener replacement keeps the arm; resume, replay and fork do not create it.

use super::ThreadRequestProcessor;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadNameMode;
use codex_app_server_protocol::ThreadSetNameParams;
use codex_app_server_protocol::ThreadSource;
use codex_app_server_protocol::ThreadStartParams;
use codex_protocol::ThreadId;
use std::sync::Arc;
use std::sync::Weak;
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct AutoTitle(Weak<ThreadRequestProcessor>);

impl AutoTitle {
    pub(crate) fn for_start(
        owner: &Arc<ThreadRequestProcessor>,
        params: &ThreadStartParams,
    ) -> Option<Self> {
        (params.auto_title
            && params.ephemeral != Some(true)
            && matches!(params.thread_source, None | Some(ThreadSource::User)))
        .then(|| Self(Arc::downgrade(owner)))
    }

    pub(super) fn enroll(&self, id: ThreadId, init: &mut codex_extension_api::ExtensionDataInit) {
        let host = self.0.clone();
        init.insert(codex_core::first_prompt_title::FirstPromptTitle::new(
            id,
            move |source| {
                if let Some(owner) = host.upgrade() {
                    tokio::spawn(Self::generate(owner, id, source));
                }
            },
        ));
    }

    async fn generate(owner: Arc<ThreadRequestProcessor>, id: ThreadId, source: String) {
        let Some(db) = &owner.state_db else { return };
        match db.get_thread(id).await {
            Ok(Some(row)) if row.name.is_some() || row.archived_at.is_some() => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%id, %error, "could not check automatic naming eligibility");
                return;
            }
        }
        let generated = match owner.thread_manager.get_thread(id).await {
            Ok(thread) => tokio::time::timeout(
                Duration::from_secs(30),
                thread.generate_automatic_title(&source),
            )
            .await
            .ok()
            .flatten(),
            Err(_) => None,
        };
        let Some(name) =
            generated.or_else(|| codex_core::thread_title::fallback_thread_title(&source))
        else {
            return;
        };
        match owner
            .thread_set_name_response_inner(ThreadSetNameParams {
                thread_id: id.to_string(),
                name,
                naming_mode: Some(ThreadNameMode::Generated),
                conflict_thread_ids: None,
            })
            .await
        {
            Ok((_, Some(notification))) => {
                owner
                    .outgoing
                    .send_server_notification(ServerNotification::ThreadNameUpdated(notification))
                    .await
            }
            Ok((_, None)) => {}
            Err(error) => {
                tracing::debug!(%id, message = %error.message, "automatic thread name was not saved")
            }
        }
    }
}
