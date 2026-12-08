//! Resolves explicit configuration-server authentication without network discovery.

use codex_config::ConfigServer;
use codex_config::ConfigServerResolution;
use codex_login::AuthRouteConfig;
use std::io;

pub(crate) async fn resolve_config_server(
    config: &ConfigServer,
    routes: &AuthRouteConfig,
    previous: Option<&ConfigServerResolution>,
) -> io::Result<ConfigServerResolution> {
    config.validated_base_url().map_err(io::Error::other)?;
    let factory = routes.bootstrap_http_client_factory();
    let outbound_proxy_policy = factory.outbound_proxy_policy();
    let system_proxy_fallback = factory.allows_system_proxy_fallback();
    if let Some(previous) = previous
        && previous.configured == *config
        && previous.resolved == *config
        && previous.outbound_proxy_policy == outbound_proxy_policy
        && previous.system_proxy_fallback == system_proxy_fallback
    {
        previous
            .resolved
            .validated_base_url()
            .map_err(io::Error::other)?;
        return Ok(previous.clone());
    }
    Ok(ConfigServerResolution {
        outbound_proxy_policy,
        system_proxy_fallback,
        configured: config.clone(),
        resolved: config.clone(),
    })
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
