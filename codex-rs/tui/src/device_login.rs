//! Selects device authorization for the config server.
use codex_app_server_protocol::GatewayOAuthReadResponse;
use codex_app_server_protocol::GatewayOAuthStatus;
use codex_cloud_config::ConfigServerLoginMethod;
pub(crate) use codex_login::prefer_device_login;

#[allow(clippy::print_stdout)]
pub(crate) async fn config_server_login_method(
    supports_device_auth: bool,
) -> ConfigServerLoginMethod {
    if should_use_device_auth(supports_device_auth, prefer_device_login()).await {
        ConfigServerLoginMethod::DeviceCode {
            browser_fallback: Some(|url| {
                println!("{}", codex_cloud_config::config_server_sign_in_message(url));
                let _ = crate::controller::open_browser(url);
            }),
            present: |prompt| {
                println!(
                    "{}",
                    codex_cloud_config::config_server_device_code_message(prompt)
                )
            },
        }
    } else {
        ConfigServerLoginMethod::Browser
    }
}

async fn should_use_device_auth(
    supports_device_auth: bool,
    prefer_device: impl Future<Output = bool>,
) -> bool {
    supports_device_auth && prefer_device.await
}

pub(crate) async fn needs_device_login(
    state: &GatewayOAuthReadResponse,
    prefer_device: impl Future<Output = bool>,
) -> bool {
    state.required
        && matches!(
            state.status,
            Some(GatewayOAuthStatus::NotReady | GatewayOAuthStatus::Failed)
        )
        && should_use_device_auth(state.supports_device_auth, prefer_device).await
}
