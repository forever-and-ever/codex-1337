use super::*;
use codex_app_server_protocol::JSONRPCRequest;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::path::Path;
use std::time::Duration;

#[tokio::test]
async fn worker_replacement_preserves_both_broker_routes() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), async {
        let directory = crate::test_support::temp_runtime_dir()?;
        let mut servers = JoinSet::new();
        let local_endpoint = upstream(directory.path().join("local"), "laptop", &mut servers)?;
        let home_endpoint = upstream(directory.path().join("home"), "home", &mut servers)?;
        let mut routes = JoinSet::new();
        let shutdown = CancellationToken::new();
        let local_socket = directory.path().join(Socket::Primary.name());
        let local = spawn_route(
            &mut routes,
            RouteKey::Primary,
            Socket::Primary,
            UnixListener::bind(&local_socket)?,
            shutdown.clone(),
        );
        let home_socket = directory.path().join(Socket::Ssh(1).name());
        let home = spawn_route(
            &mut routes,
            RouteKey::Ssh("home".parse()?),
            Socket::Ssh(1),
            UnixListener::bind(&home_socket)?,
            shutdown.clone(),
        );
        assert!(matches!(
            open(&local, local_endpoint.clone()).await,
            control::Response::Ok
        ));
        assert!(matches!(
            open(&home, home_endpoint.clone()).await,
            control::Response::Connected(1)
        ));
        assert!(matches!(
            open(&local, home_endpoint.clone()).await,
            control::Response::Error(_)
        ));
        let laptop = connect_worker(&local_socket).await?;
        let remote = connect_worker(&home_socket).await?;
        // Both ends may generate the same request IDs. Distinct routes must keep
        // replies scoped even when two workers share the host and submit at once.
        let (laptop_reply, home_reply) = tokio::try_join!(read(&laptop), read(&remote))?;
        assert_eq!(laptop_reply, json!("laptop"));
        assert_eq!(home_reply, json!("home"));
        remote.shutdown().await?;
        // The fake upstreams each accept exactly once. A new UI must reuse the
        // surviving backend connection rather than snapping back to the primary.
        assert!(matches!(
            open(&home, home_endpoint.clone()).await,
            control::Response::Connected(1)
        ));
        let mut replacement = connect_worker(&home_socket).await?;
        // The upstream signed in before this worker existed; replay the selected route's login.
        let Some(AppServerEvent::ServerNotification(event)) = replacement.next_event().await else {
            anyhow::bail!("missing account snapshot on reattach");
        };
        assert!(matches!(*event, ServerNotification::AccountUpdated(update)
            if update.auth_mode == Some(codex_app_server_protocol::AuthMode::Chatgpt) && update.reason.is_none()));
        assert_eq!(replacement.server_version(), Some("1.2.3"));
        assert_eq!(replacement.server_build_revision(), Some(42));
        assert_eq!(laptop.server_build_revision(), None);
        assert_eq!(read(&replacement).await?, json!("home"));
        assert_eq!(read(&laptop).await?, json!("laptop"));
        shutdown.cancel();
        while let Some(result) = routes.join_next().await {
            assert!(result?.1.is_none());
        }
        Ok(())
    })
    .await?
}

async fn open(
    commands: &mpsc::Sender<Command>,
    endpoint: RemoteAppServerEndpoint,
) -> control::Response {
    let (reply, result) = oneshot::channel();
    assert!(
        commands
            .send(Command::Connect(Connect { endpoint, reply }))
            .await
            .is_ok()
    );
    result.await.expect("route must answer a connect request")
}

fn upstream(
    socket: PathBuf,
    backend: &'static str,
    servers: &mut JoinSet<anyhow::Result<()>>,
) -> io::Result<RemoteAppServerEndpoint> {
    let listener = UnixListener::bind(&socket)?;
    servers.spawn(async move {
        let (stream, _) = listener.accept().await?;
        let mut websocket = tokio_tungstenite::accept_async(stream).await?;
        while let Some(Ok(Message::Text(text))) = websocket.next().await {
            let JSONRPCMessage::Request(request) = serde_json::from_str(&text)? else {
                continue;
            };
            let initializing = request.method == "initialize";
            let result = match request.method.as_str() {
                "initialize" if backend == "home" => {
                    json!({"userAgent": "server/1.2.3", "serverBuildRevision": 42})
                }
                "initialize" => json!({"userAgent": "server/1.2.3"}),
                "thread/read" => json!(backend),
                _ => anyhow::bail!("unexpected request {}", request.method),
            };
            let reply = JSONRPCResponse {
                id: request.id,
                result,
            };
            websocket
                .send(Message::Text(serde_json::to_string(&reply)?.into()))
                .await?;
            if initializing {
                websocket.send(Message::Text(json!({
                    "method": "account/updated",
                    "params": {"authMode": if backend == "home" { "chatgpt" } else { "apikey" },
                               "planType": null, "reason": "workspaceRoutingReady"}
                }).to_string().into())).await?;
            }
        }
        Ok(())
    });
    Ok(RemoteAppServerEndpoint::UnixSocket {
        socket_path: AbsolutePathBuf::from_absolute_path(socket)?,
    })
}

async fn connect_worker(socket: &Path) -> io::Result<RemoteAppServerClient> {
    RemoteAppServerClient::connect(RemoteAppServerConnectArgs {
        endpoint: RemoteAppServerEndpoint::UnixSocket {
            socket_path: AbsolutePathBuf::from_absolute_path(socket)?,
        },
        client_name: "test".into(),
        client_version: "0".into(),
        experimental_api: true,
        mcp_server_openai_form_elicitation: false,
        required_human_approval: true,
        opt_out_notification_methods: Vec::new(),
        channel_capacity: MAILBOX,
    })
    .await
}

async fn read(worker: &RemoteAppServerClient) -> anyhow::Result<Value> {
    let result = worker
        .request_handle()
        .request_json_rpc(JSONRPCRequest {
            id: RequestId::String("same-request-id".into()),
            method: "thread/read".into(),
            params: Some(json!({"threadId": "00000000-0000-0000-0000-000000000001"})),
            trace: None,
        })
        .await?
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    Ok(result)
}
