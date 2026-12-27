//! Release one saved chat without navigating to it or stopping its family.

use super::AgentsOverviewThread;
use super::App;
use super::AppEvent;
use super::AppServerSession;
use super::Completion;
use super::HistoryAction;
use super::REQUEST_TIMEOUT;
use super::Source;
use super::Tui;
use super::TypedRequestError;
use crate::app::ThreadEventStore;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ThreadUnloadParams;
use codex_app_server_protocol::ThreadUnloadResponse;
use codex_protocol::ThreadId;
use color_eyre::Result;
use std::sync::Arc;
use std::sync::Weak;
use tokio::sync::Mutex;
use tokio::time::timeout;
use uuid::Uuid;

pub(super) struct UnloadJob {
    id: Uuid,
    pub(super) key: AgentsOverviewThread,
    epoch: u64,
    origin: Option<Weak<Mutex<ThreadEventStore>>>,
}

impl UnloadJob {
    fn origin(&self, app: &App, server: &AppServerSession) -> Option<Arc<Mutex<ThreadEventStore>>> {
        if self.key.backend != server.backend_id() || self.epoch != app.server_operations.epoch() {
            return None;
        }
        let store = self.origin.as_ref()?.upgrade()?;
        let channel = app.thread_event_channels.get(&self.key.thread_id)?;
        Arc::ptr_eq(&store, &channel.store).then_some(store)
    }
}

impl App {
    pub(in crate::app) fn awaiting_unload(
        &self,
        server: &AppServerSession,
        thread_id: ThreadId,
    ) -> bool {
        self.agents_overview
            .browser_actions
            .unload
            .as_ref()
            .is_some_and(|job| job.key.thread_id == thread_id && job.origin(self, server).is_some())
    }

    pub(in crate::app) fn unload_browser_thread(
        &mut self,
        server: &AppServerSession,
        key: AgentsOverviewThread,
    ) {
        let actions = &self.agents_overview.browser_actions;
        if actions.unload.is_some() || actions.restore.is_some() {
            self.add_agents_overview_error("A chat operation is still pending.".into());
            return;
        }
        let source = match self.browser_action_source(server, key) {
            Ok(source) => source,
            Err(error) => {
                self.add_agents_overview_error(format!("Unload not sent: {error:#}"));
                return;
            }
        };
        let id = Uuid::new_v4();
        let origin = self
            .thread_event_channels
            .get(&key.thread_id)
            .filter(|channel| {
                key.backend == server.backend_id()
                    && channel.backend_id.is_none_or(|owner| owner == key.backend)
            })
            .map(|channel| Arc::downgrade(&channel.store));
        self.agents_overview.browser_actions.preview = None;
        self.agents_overview.browser_actions.unload = Some(UnloadJob {
            key,
            id,
            origin,
            epoch: self.server_operations.epoch(),
        });
        self.publish_browser_thread_action();
        let tx = self.app_event_tx.clone();
        tokio::spawn(async move {
            let result = release(source, key).await;
            tx.send(AppEvent::BrowserThreadActionFinished(Completion::Unload {
                id,
                result,
            }));
        });
    }

    pub(super) async fn finish_browser_unload(
        &mut self,
        tui: &mut Tui,
        server: &AppServerSession,
        id: Uuid,
        result: Result<(), String>,
    ) -> Result<()> {
        let Some(job) = self
            .agents_overview
            .browser_actions
            .unload
            .take_if(|job| job.id == id)
        else {
            return Ok(());
        };
        self.publish_browser_thread_action();
        let thread_id = job.key.thread_id;
        if let Err(message) = result {
            self.add_agents_overview_error(message);
        } else if let Some(store) = job.origin(self, server) {
            self.finish_conversation_detach(thread_id, &store).await;
            if self.current_displayed_thread_id() == Some(thread_id) {
                self.leave_overview_origin(server, Some(thread_id)).await;
                Box::pin(self.enter_new_chat(
                    tui,
                    server,
                    self.config.clone(),
                    self.local_settings.clone(),
                    crate::chatwidget::DraftContext::default(),
                    None,
                ))
                .await?;
                self.open_thread_browser(server, HistoryAction::Resume);
                return Ok(());
            }
            self.agents_overview.dispatched_requests.remove(&thread_id);
            self.agents_overview.blank_sessions.remove(&thread_id);
        }
        if job.key.backend != server.backend_id() {
            self.refresh_agents_overview_observer(job.key.backend);
        } else if self.agents_overview_present() {
            self.refresh_agents_overview_threads(server);
        }
        Ok(())
    }
}

async fn release(source: Source, key: AgentsOverviewThread) -> Result<(), String> {
    let mut server = match timeout(REQUEST_TIMEOUT, source.connect(key)).await {
        Ok(Ok(server)) => server,
        Ok(Err(error)) => return Err(format!("Unload not sent: {error:#}")),
        Err(_) => return Err("Unload not sent: the server did not respond.".into()),
    };
    let request = ClientRequest::ThreadUnload {
        request_id: server.next_request_id(),
        params: ThreadUnloadParams {
            thread_id: key.thread_id.to_string(),
        },
    };
    match timeout(
        REQUEST_TIMEOUT,
        server
            .request_handle()
            .request_typed::<ThreadUnloadResponse>(request),
    )
    .await
    {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(TypedRequestError::Server { source, .. })) => Err(source.message),
        _ => Err("Unload not confirmed. Check Agents before trying again.".into()),
    }
}
