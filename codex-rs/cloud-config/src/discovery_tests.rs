use super::resolve_config_server;
use codex_config::ConfigServer;
use codex_login::OAuthSessionConfig;
use codex_login::test_support::transport_default_auth_route_config;
use pretty_assertions::assert_eq;
use std::io;
use std::net::TcpListener;

#[tokio::test]
async fn preserves_explicit_oauth_and_flag_off_without_discovery() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let routes = transport_default_auth_route_config();
    let explicit_oauth = OAuthSessionConfig {
        authorization_url: String::from("https://login.example/authorize"),
        token_url: String::from("https://login.example/token"),
        device_authorization_url: None,
        client_id: String::from("existing-client"),
        resource: Some(String::from("existing-resource")),
        scopes: vec![String::from("existing-scope")],
        redirect_port: Some(1455),
        credentials_store: Default::default(),
    };

    let protected = ConfigServer {
        base_url: format!("https://{address}"),
        oauth: Some(Box::new(explicit_oauth.clone())),
    };
    let home = tempfile::tempdir().unwrap();
    crate::anonymous_config_server_bundle_loader(&protected, home.path().into(), &routes)
        .await
        .expect_err("Git must refuse explicit OAuth without fetching anonymous policy");

    for oauth in [None, Some(Box::new(explicit_oauth))] {
        let config = ConfigServer {
            base_url: format!("https://{address}"),
            oauth,
        };
        assert_eq!(
            resolve_config_server(&config, &routes, /*previous*/ None)
                .await
                .unwrap()
                .resolved,
            config,
        );
    }
    assert_eq!(
        listener
            .accept()
            .expect_err("OAuth discovery should be skipped")
            .kind(),
        io::ErrorKind::WouldBlock
    );
}
