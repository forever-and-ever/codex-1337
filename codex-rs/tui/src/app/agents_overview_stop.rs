//! An explicit Stop uses a connected host's request handle without attaching or changing custody.

use super::AgentsOverviewThread;
use super::TIMEOUT;
use super::inventory_disconnected;
use crate::app::App;
use crate::app::agents_overview_details::preview_text;
use crate::app::turn_submissions::read_active_turn;
use crate::app_event::AppEvent;
use crate::app_server_session::typed_requests::SessionRpc;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::RemoteAppServerClient;
use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ThreadStatus;
use codex_app_server_protocol::TurnInterruptParams;
use tokio::time::timeout;
use uuid::Uuid;

#[derive(Debug)]
pub(crate) enum InventoryStopResult {
    Settled,
    NotSent(String),
    Rejected(String),
    Uncertain(String),
}

impl App {
    pub(in crate::app) fn stop_agents_overview_observer(&mut self, key: AgentsOverviewThread) {
        let backends = &mut self.agents_overview.backends;
        if backends.stopping.contains(&key) {
            return;
        }
        let client = backends
            .observers
            .get(&key.backend)
            .filter(|observer| !observer.stale() && !observer.hidden.contains(&key.thread_id))
            .filter(|observer| {
                observer
                    .recent
                    .rows
                    .get(&key.thread_id)
                    .or_else(|| observer.search.as_ref()?.1.rows.get(&key.thread_id))
                    .is_some_and(|(thread, _)| matches!(thread.status, ThreadStatus::Active { .. }))
            })
            .and_then(|observer| observer.client.clone());
        let Some(client) = client else {
            self.report_observer_stop_error(
                key,
                "Stop not sent",
                "Task is not running or its host is unavailable",
            );
            return;
        };
        let Some(mut lease) = client.try_lease() else {
            self.report_observer_stop_error(
                key,
                "Stop not sent",
                "The host is busy refreshing its tasks; try again",
            );
            return;
        };
        if lease.client.is_none() {
            self.report_observer_stop_error(key, "Stop not sent", "The host is disconnected");
            return;
        }
        backends.stopping.insert(key);
        let tx = self.agents_overview_observer_events();
        tokio::spawn(async move {
            let result = match lease.client.as_mut() {
                Some(client) => stop_turn(client, key).await,
                None => InventoryStopResult::NotSent("The host is disconnected".to_owned()),
            };
            drop(lease);
            tx.send(AppEvent::AgentsOverviewInventoryStopped { key, result });
        });
        self.repaint_agents_overview();
    }

    pub(in crate::app) fn finish_agents_overview_observer_stop(
        &mut self,
        key: AgentsOverviewThread,
        result: InventoryStopResult,
    ) {
        if !self.agents_overview.backends.stopping.remove(&key) {
            return;
        }
        self.repaint_agents_overview();
        match result {
            InventoryStopResult::Settled => self.refresh_agents_overview_observer(key.backend),
            InventoryStopResult::NotSent(error) => {
                self.report_observer_stop_error(key, "Stop not sent", &error);
            }
            InventoryStopResult::Rejected(error) => {
                self.refresh_agents_overview_observer(key.backend);
                self.report_observer_stop_error(key, "Stop rejected", &error);
            }
            InventoryStopResult::Uncertain(error) => {
                self.refresh_agents_overview_observer(key.backend);
                self.report_observer_stop_error(
                    key,
                    "Stop outcome unknown; no retry was sent",
                    &error,
                );
            }
        }
    }

    fn report_observer_stop_error(
        &mut self,
        key: AgentsOverviewThread,
        message: &str,
        error: &str,
    ) {
        let label = self
            .ssh_backends
            .name(key.backend)
            .map_or_else(|| "Local".to_owned(), |alias| format!("@{alias}"));
        self.add_agents_overview_error(format!("{label}: {message}. {}", preview_text(error)));
    }
}

async fn stop_turn(
    client: &mut RemoteAppServerClient,
    key: AgentsOverviewThread,
) -> InventoryStopResult {
    let handle = AppServerRequestHandle::Remote(client.request_handle());
    let id = Uuid::new_v4();
    let lookup = tokio::select! {
        response = timeout(TIMEOUT, read_active_turn(&handle, key.thread_id, id, /*paginated_history*/ true)) => response,
        error = inventory_disconnected(client) => return InventoryStopResult::NotSent(error.diagnostic().to_owned()),
    };
    let turn_id = match lookup {
        Ok(Ok(Some(turn))) => turn,
        Ok(Ok(None)) => return InventoryStopResult::NotSent("No running turn to stop".to_owned()),
        Ok(Err(error)) => return InventoryStopResult::NotSent(error.to_string()),
        Err(_) => {
            return InventoryStopResult::NotSent("Timed out reading the active turn".to_owned());
        }
    };
    // A successful response follows the target turn's terminal event. A lost response
    // does not prove the interrupt failed, and a subsequent turn is not this target.
    tokio::select! {
        response = timeout(TIMEOUT, handle.turn_interrupt(
            RequestId::String(format!("tui-operation-{id}-interrupt")),
            TurnInterruptParams { thread_id: key.thread_id.to_string(), turn_id },
        )) => match response {
            Ok(Ok(_)) => InventoryStopResult::Settled,
            Ok(Err(error @ TypedRequestError::Server { .. })) => InventoryStopResult::Rejected(error.to_string()),
            Ok(Err(error)) => InventoryStopResult::Uncertain(error.to_string()),
            Err(_) => InventoryStopResult::Uncertain("Timed out waiting for the server to acknowledge the stop".to_owned()),
        },
        error = inventory_disconnected(client) => InventoryStopResult::Uncertain(error.diagnostic().to_owned()),
    }
}
