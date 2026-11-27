use super::App;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use codex_app_server_protocol::AccountProvider;
use codex_app_server_protocol::AccountQuotaReadParams;
use codex_app_server_protocol::AccountQuotaReadResponse;
use codex_app_server_protocol::ClientRequest;

impl App {
    pub(super) fn refresh_claude_quota(
        &mut self,
        app_server: &mut AppServerSession,
        request_id: u64,
        account: String,
    ) {
        if self.reconnect.offline {
            self.app_event_tx.send(AppEvent::ClaudeQuotaLoaded {
                request_id,
                result: Err("app-server disconnected".to_owned()),
            });
            return;
        }
        let handle = app_server.request_handle();
        let rpc_request_id = app_server.next_request_id();
        let tx = self.app_event_tx.clone();
        tokio::spawn(async move {
            let read =
                handle.request_typed::<AccountQuotaReadResponse>(ClientRequest::AccountQuotaRead {
                    request_id: rpc_request_id,
                    params: AccountQuotaReadParams {
                        provider: AccountProvider::ClaudeSubscription,
                        account: Some(account.clone()),
                    },
                });
            let result = match tokio::time::timeout(std::time::Duration::from_secs(15), read).await
            {
                Ok(result) => result
                    .map(|response| {
                        response
                            .accounts
                            .into_iter()
                            .find(|quota| quota.id == account)
                    })
                    .map_err(|error| error.to_string()),
                Err(_) => Err("Claude quota read timed out".to_owned()),
            };
            tx.send(AppEvent::ClaudeQuotaLoaded { request_id, result });
        });
    }
}
