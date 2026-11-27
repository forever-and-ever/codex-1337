use std::path::PathBuf;
use std::time::Duration;

use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::FuzzyFileSearchMatchType;
use codex_app_server_protocol::FuzzyFileSearchParams;
use codex_app_server_protocol::FuzzyFileSearchResponse;
use codex_app_server_protocol::RequestId;
use codex_file_search::FileMatch;
use codex_file_search::MatchType;
use codex_protocol::ThreadId;
use tokio::time::sleep;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;
use uuid::Uuid;

use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;

use super::FileSearchManager;

const DEBOUNCE: Duration = Duration::from_millis(100);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(5);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(1);

pub(super) struct Pending {
    generation: Uuid,
    _on_drop: DropGuard,
}

impl FileSearchManager {
    pub(crate) fn cancel_remote_query(&mut self) {
        self.remote = None;
    }

    pub(crate) fn accept_remote_result(&mut self, generation: Uuid) -> bool {
        if self
            .remote
            .as_ref()
            .is_some_and(|pending| pending.generation == generation)
        {
            self.remote = None;
            true
        } else {
            false
        }
    }

    pub(crate) fn start_remote_query(
        &mut self,
        server: &AppServerSession,
        thread_id: ThreadId,
        root: PathBuf,
        query: String,
    ) {
        let Ok(root) = root.into_os_string().into_string() else {
            return;
        };
        let generation = Uuid::new_v4();
        let cancellation = CancellationToken::new();
        self.remote = Some(Pending {
            generation,
            _on_drop: cancellation.clone().drop_guard(),
        });
        let backend = server.backend_id();
        let handle = server.request_handle();
        let events = self.app_tx.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => return,
                () = sleep(DEBOUNCE) => {}
            }
            let token = generation.to_string();
            let response = tokio::select! {
                biased;
                () = cancellation.cancelled() => None,
                result = timeout(SEARCH_TIMEOUT, request(&handle, query.clone(), vec![root], &token)) => result.ok(),
            };
            if let Some(result) = response {
                let matches = result
                    .map(|response| {
                        response
                            .files
                            .into_iter()
                            .map(|file| FileMatch {
                                score: file.score,
                                path: file.path.into(),
                                root: file.root.into(),
                                match_type: match file.match_type {
                                    FuzzyFileSearchMatchType::File => MatchType::File,
                                    FuzzyFileSearchMatchType::Directory => MatchType::Directory,
                                },
                                indices: file.indices,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                events.send(AppEvent::RemoteFileSearchResult {
                    backend,
                    thread_id,
                    generation,
                    query,
                    matches,
                });
            } else {
                // An empty search with the same token cancels only this request's server scan.
                let _ = timeout(
                    CANCEL_TIMEOUT,
                    request(&handle, String::new(), Vec::new(), &token),
                )
                .await;
            }
        });
    }
}

async fn request(
    handle: &AppServerRequestHandle,
    query: String,
    roots: Vec<String>,
    token: &str,
) -> Result<FuzzyFileSearchResponse, TypedRequestError> {
    handle
        .request_typed(ClientRequest::FuzzyFileSearch {
            request_id: RequestId::String(Uuid::new_v4().to_string()),
            params: FuzzyFileSearchParams {
                query,
                roots,
                cancellation_token: Some(token.to_owned()),
            },
        })
        .await
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
