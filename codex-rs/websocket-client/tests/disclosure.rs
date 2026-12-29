//! A separate process so that a process-lifetime policy really is permanent.

use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientBuilder;
use codex_http_client::HttpClientFactory;
use codex_http_client::HttpError;
use codex_http_client::NetworkPolicy;
use codex_http_client::NetworkPolicyDenied;
use codex_http_client::OutboundProxyPolicy;
use codex_http_client::OutboundProxyRoute;
use codex_http_client::disclosure;
use codex_http_client::disclosure::Upgrade;
use codex_websocket_client::WebSocketConnector;
use std::io::ErrorKind;
use std::net::TcpListener;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Error;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

#[tokio::test]
async fn fallback_without_a_policy_check_cannot_contact_a_second_recipient() {
    let denied = TcpListener::bind("127.0.0.1:0").unwrap();
    denied.set_nonblocking(true).unwrap();
    let address = denied.local_addr().unwrap();
    let url = format!("http://{address}/v1/responses");
    // Even a client cached before enrollment, with no policy owner, must refuse.
    let fixed = HttpClientBuilder::new().build_direct().unwrap();
    disclosure::install_offline().unwrap();
    assert!(disclosure::install_offline().is_err());
    let factory = HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault);
    let routed = factory.build_client(&url, ClientRouteClass::Api).unwrap();
    let connector = WebSocketConnector::new(&factory).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        for client in [fixed, routed] {
            let result = client.post(&url).body("private fixture").send().await;
            assert!(matches!(result, Err(HttpError::Policy(_))));
        }
        for _ in 0..2 {
            let request = format!("ws://{address}/v1/responses")
                .into_client_request()
                .unwrap();
            let result = connector.connect(request, WebSocketConfig::default()).await;
            assert!(matches!(result, Err(Error::Io(e)) if e.kind() == ErrorKind::PermissionDenied));
        }
    })
    .await
    .expect("denial must not wait for a provider");
    assert_eq!(denied.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    assert!(
        factory
            .network_policy()
            .acquire_for_unsupported_sdk()
            .is_err()
    );

    // Stop before dialing the positive route. The land trial exercises it on
    // its own loopback interface; this test must never contact a local service.
    let endpoint = "ws://127.0.0.1:16328/v1/responses";
    let url = endpoint.parse().unwrap();
    let login = NetworkPolicy::unmanaged()
        .independent_account_scope()
        .unwrap();
    let account = login.clone().for_current_account();
    let permit = account.acquire(&url).unwrap();
    let fixture = || {
        let mut request = endpoint.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("authorization", "Bearer synthetic-key".parse().unwrap());
        request
    };
    assert!(Upgrade::prepare(endpoint.into_client_request().unwrap(), &permit).is_err());
    let prepare = || Upgrade::prepare(fixture(), &permit).unwrap();
    assert!(
        prepare()
            .commit(OutboundProxyRoute::TransportDefault)
            .is_err()
    );
    let (_, lease) = prepare().commit(OutboundProxyRoute::Direct).unwrap();
    let mut changed = fixture();
    changed
        .headers_mut()
        .insert("host", "other.invalid".parse().unwrap());
    assert!(Upgrade::prepare(changed, &permit).is_err());
    let pending = prepare();
    login.invalidate();
    assert!(matches!(
        pending.commit(OutboundProxyRoute::Direct),
        Err(NetworkPolicyDenied::Revoked)
    ));
    assert!(lease.release_frame("stale").is_err());
    assert!(account.acquire(&url).is_err());
    let fresh = login.for_current_account().acquire(&url).unwrap();
    let (_, renewed) = Upgrade::prepare(fixture(), &fresh)
        .unwrap()
        .commit(OutboundProxyRoute::Direct)
        .unwrap();
    assert_eq!(renewed.release_frame("fresh").unwrap(), "fresh");
}
