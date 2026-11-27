use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use codex_app_server_client::AppServerClient;
use codex_app_server_client::RemoteAppServerClient;
use codex_app_server_client::RemoteAppServerConnectArgs;
use codex_app_server_client::RemoteAppServerEndpoint;
use codex_app_server_protocol::FuzzyFileSearchMatchType;
use codex_app_server_protocol::FuzzyFileSearchResponse;
use codex_app_server_protocol::FuzzyFileSearchResult;
use codex_protocol::ThreadId;
use futures::SinkExt;
use futures::StreamExt;
use serde_json::Value;
use serde_json::json;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::ThreadParamsMode;
use crate::backend_id::BackendId;
use crate::file_search::FileSearchManager;

#[tokio::test]
async fn remote_file_search_replaces_same_query_without_cancelling_its_successor() -> Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let websocket_url = format!("ws://{}", listener.local_addr()?);
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let rpc = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        let mut socket = tokio_tungstenite::accept_async(stream).await?;
        let mut started_tx = Some(started_tx);
        let mut first = None::<Value>;
        let mut saw_cancellation = false;
        let mut saw_successor = false;
        while let Some(message) = socket.next().await {
            let Message::Text(text) = message? else {
                continue;
            };
            let request: Value = serde_json::from_str(text.as_str())?;
            let result = match request["method"].as_str() {
                Some("initialize") => json!({"userAgent":"test","codexHome":"/remote"}),
                Some("fuzzyFileSearch") => {
                    let params = &request["params"];
                    let token = &params["cancellationToken"];
                    if params["query"] == "" {
                        let predecessor = first.as_ref().context("no search to cancel")?;
                        assert_eq!(token, &predecessor["params"]["cancellationToken"]);
                        assert_eq!(params["roots"], json!([]));
                        saw_cancellation = true;
                        json!({"files":[]})
                    } else {
                        assert_eq!(params["query"], "main");
                        assert_eq!(params["roots"], json!(["/remote/project"]));
                        if let Some(predecessor) = &first {
                            assert_ne!(token, &predecessor["params"]["cancellationToken"]);
                            saw_successor = true;
                            serde_json::to_value(FuzzyFileSearchResponse {
                                files: vec![FuzzyFileSearchResult {
                                    path: "main.rs".into(),
                                    root: "/remote/project".into(),
                                    match_type: FuzzyFileSearchMatchType::File,
                                    file_name: "main.rs".into(),
                                    score: 9,
                                    indices: Some(vec![0, 1, 2, 3]),
                                }],
                            })?
                        } else {
                            first = Some(request);
                            started_tx
                                .take()
                                .context("first search started twice")?
                                .send(())
                                .map_err(|()| anyhow::anyhow!("client stopped"))?;
                            continue;
                        }
                    }
                }
                _ => continue,
            };
            socket
                .send(Message::Text(
                    json!({"jsonrpc":"2.0","id":request["id"],"result":result})
                        .to_string()
                        .into(),
                ))
                .await?;
            if saw_cancellation && saw_successor {
                return Ok(());
            }
        }
        bail!("connection closed before observing both requests");
    });
    let remote = RemoteAppServerClient::connect(RemoteAppServerConnectArgs {
        endpoint: RemoteAppServerEndpoint::WebSocket {
            websocket_url,
            auth_token: None,
        },
        client_name: "file-search-test".into(),
        client_version: "test".into(),
        experimental_api: true,
        mcp_server_openai_form_elicitation: false,
        opt_out_notification_methods: Vec::new(),
        channel_capacity: 8,
        required_human_approval: false,
    })
    .await?;
    let backend_id = BackendId::new();
    let server = AppServerSession::new(
        backend_id,
        AppServerClient::Remote(remote),
        ThreadParamsMode::Remote,
    );
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let mut search =
        FileSearchManager::new(PathBuf::from("/local"), AppEventSender::new(events_tx));
    let thread = ThreadId::new();
    let root = PathBuf::from("/remote/project");
    search.start_remote_query(&server, thread, root.clone(), "main".into());
    let superseded = search
        .remote
        .as_ref()
        .context("no pending search")?
        .generation;
    let deadline = Duration::from_secs(5);
    timeout(deadline, started_rx).await??;
    search.start_remote_query(&server, thread, root, "main".into());
    assert!(!search.accept_remote_result(superseded));
    let Some(AppEvent::RemoteFileSearchResult {
        backend,
        thread_id,
        generation,
        query,
        matches,
    }) = timeout(deadline, events.recv()).await?
    else {
        bail!("no remote file results");
    };
    assert_eq!(backend, backend_id);
    assert_eq!(thread_id, thread);
    assert_eq!(query, "main");
    assert!(search.accept_remote_result(generation));
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].path, PathBuf::from("main.rs"));
    timeout(deadline, rpc).await???;
    Ok(())
}
