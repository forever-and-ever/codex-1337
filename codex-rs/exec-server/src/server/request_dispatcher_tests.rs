use super::ConcurrentRequestLimit;
use super::RequestDispatchMode;
use super::RequestDispatcher;
use super::RequestTaskResult;
use crate::ExecServerRuntimeOptions;
use crate::discover_v2::capability_manager::CapabilityManager;
use crate::protocol::EXEC_WRITE_METHOD;
use crate::protocol::FS_OPEN_METHOD;
use crate::protocol::FS_WRITE_BLOCK_METHOD;
use crate::protocol::FS_WRITE_FILE_METHOD;
use crate::protocol::FsOpenMode;
use crate::protocol::WireFsOpenParams;
use crate::protocol::WriteParams;
use crate::rpc::RpcNotificationSender;
use crate::rpc::RpcRouter;
use crate::rpc::RpcServerOutboundMessage;
use crate::server::ExecServerHandler;
use crate::server::session_registry::SessionRegistry;
use crate::telemetry::ExecServerTelemetry;
use codex_exec_server_protocol::JSONRPCRequest;
use codex_exec_server_protocol::RequestId;
use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::Notify;
use tokio::sync::Semaphore;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio::time::timeout;

#[test]
fn concurrent_request_limit_rejects_invalid_values() {
    assert_eq!(
        ConcurrentRequestLimit::new(/*max_concurrent_requests*/ 0),
        None
    );
    assert_eq!(
        ConcurrentRequestLimit::new(/*max_concurrent_requests*/ 1),
        None
    );
    assert_eq!(
        ConcurrentRequestLimit::new(Semaphore::MAX_PERMITS.saturating_add(1)),
        None
    );
    assert_eq!(
        ConcurrentRequestLimit::new(/*max_concurrent_requests*/ 2).map(ConcurrentRequestLimit::get),
        Some(2)
    );
}

/// CLI parsing keeps one request inline and bounds larger positive concurrency limits.
#[test]
fn request_dispatch_mode_parses_bounded_concurrency() {
    assert!(matches!("1".parse(), Ok(RequestDispatchMode::Inline)));
    assert!("0".parse::<RequestDispatchMode>().is_err());

    let oversized_limit = Semaphore::MAX_PERMITS.saturating_add(1).to_string();
    let mode = oversized_limit
        .parse::<RequestDispatchMode>()
        .expect("parse oversized concurrent request limit");
    let RequestDispatchMode::Concurrent {
        max_concurrent_requests,
    } = mode
    else {
        panic!("expected concurrent request dispatch");
    };
    assert_eq!(max_concurrent_requests.get(), Semaphore::MAX_PERMITS);
}

struct DispatcherFixture {
    dispatcher: RequestDispatcher,
    outgoing_rx: mpsc::Receiver<RpcServerOutboundMessage>,
    _disconnected_tx: watch::Sender<bool>,
}

fn dispatcher_fixture(
    router: RpcRouter<ExecServerHandler>,
    mode: RequestDispatchMode,
) -> DispatcherFixture {
    let telemetry = ExecServerTelemetry::default();
    let (outgoing_tx, outgoing_rx) = mpsc::channel(/*buffer*/ 1);
    let notifications = RpcNotificationSender::new(outgoing_tx.clone());
    let requests = notifications.request_sender();
    let handler = Arc::new(ExecServerHandler::new(
        SessionRegistry::new(telemetry.clone()),
        CapabilityManager::new(crate::LocalFileSystem::default()),
        notifications,
        ExecServerRuntimeOptions::new(
            std::env::current_exe().expect("current executable"),
            /*codex_linux_sandbox_exe*/ None,
        )
        .expect("runtime paths"),
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    ));
    let (disconnected_tx, disconnected_rx) = watch::channel(/*init*/ false);
    let dispatcher = RequestDispatcher::new(
        Arc::new(router),
        handler,
        outgoing_tx,
        disconnected_rx,
        requests,
        telemetry,
        mode,
    );
    DispatcherFixture {
        dispatcher,
        outgoing_rx,
        _disconnected_tx: disconnected_tx,
    }
}

/// With two slots, queued writes must leave the second slot available for a read.
#[test_case::test_case(false; "named")]
#[test_case::test_case(true; "positional")]
#[tokio::test]
async fn concurrent_dispatch_orders_file_mutations_without_blocking_reads(positional: bool) {
    let mut router = RpcRouter::new();
    let release = Arc::new(Notify::new());
    let gate = Arc::clone(&release);
    router.request(FS_WRITE_BLOCK_METHOD, move |_, _: ()| {
        let gate = Arc::clone(&gate);
        async move {
            gate.notified().await;
            Ok(())
        }
    });
    router.request(FS_OPEN_METHOD, |_, _: WireFsOpenParams| async { Ok(()) });
    router.request(FS_WRITE_FILE_METHOD, |_, _: ()| async { Ok(()) });
    let open = |mode: FsOpenMode| {
        Some(if positional {
            serde_json::json!(["h", "file:///tmp/file", mode, null])
        } else {
            serde_json::json!({"handleId": "h", "path": "file:///tmp/file", "mode": mode})
        })
    };
    let requests = [
        (1, FS_WRITE_BLOCK_METHOD, None),
        (2, FS_OPEN_METHOD, open(FsOpenMode::Replace)),
        (3, FS_WRITE_FILE_METHOD, None),
        (4, FS_OPEN_METHOD, open(FsOpenMode::Read)),
    ];
    assert_write_order(router, release, requests).await;
}

/// A full stdin pipe must hold back later chunks for that process only.
#[tokio::test]
async fn concurrent_dispatch_orders_stdin_writes_per_process() {
    let mut router = RpcRouter::new();
    let release = Arc::new(Notify::new());
    let gate = Arc::clone(&release);
    router.request(EXEC_WRITE_METHOD, move |_, params: WriteParams| {
        let gate = Arc::clone(&gate);
        async move {
            if params.write_id == "first" {
                gate.notified().await;
            }
            Ok(())
        }
    });
    let requests = [
        (
            1,
            serde_json::json!({"processId": "a", "chunk": "YQ==", "writeId": "first"}),
        ),
        (2, serde_json::json!(["a", "Yg==", "second"])),
        (3, serde_json::json!(["a", "Yw==", "third"])),
        (4, serde_json::json!(["b", "ZA==", "independent"])),
    ]
    .map(|(id, params)| (id, EXEC_WRITE_METHOD, Some(params)));
    assert_write_order(router, release, requests).await;
}

// With two slots, the independent fourth request must pass three ordered writes.
async fn assert_write_order(
    router: RpcRouter<ExecServerHandler>,
    release: Arc<Notify>,
    requests: [(i64, &str, Option<serde_json::Value>); 4],
) {
    let mut fixture = dispatcher_fixture(router, "2".parse().expect("concurrent mode"));
    fixture.dispatcher.initialized = true;
    for (id, method, params) in requests {
        let request = JSONRPCRequest {
            id: RequestId::Integer(id),
            method: method.to_string(),
            params,
            trace: None,
        };
        fixture
            .dispatcher
            .dispatch_request(request, tracing::Span::none(), Instant::now())
            .await;
    }

    for id in [4, 1, 2, 3] {
        let response = timeout(Duration::from_secs(1), fixture.outgoing_rx.recv())
            .await
            .expect("request should make progress");
        assert_eq!(
            response,
            Some(RpcServerOutboundMessage::Response {
                request_id: RequestId::Integer(id),
                result: serde_json::Value::Null,
            })
        );
        if id == 4 {
            release.notify_one();
        }
    }

    while fixture.dispatcher.has_tasks() {
        assert!(matches!(
            fixture.dispatcher.join_next().await,
            RequestTaskResult::Completed
        ));
    }
    let lanes = fixture.dispatcher.lanes.expect("concurrent lanes");
    assert!(lanes.last_write.is_empty());
}
