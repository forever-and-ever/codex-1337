// Notification publication belongs to model boundaries, never attribution lookups.
use super::ToolInfo;
use crate::McpServerKey;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use tracing::Instrument;

use super::AnnotationSource;
use super::BindingCatalogRevision;
use super::ClientToolCatalogRevision;
use super::McpBinding;
use super::McpBindingCatalog;
use super::McpConnectionSet;
use super::McpStartupReadiness;
use super::NotificationRefresh;
use super::Ordering;
use super::PendingCallToolInfo;
use super::PreparedToolInfo;
use super::instrument;
use super::join_all;
use super::normalize_tools_for_model_with_prefix;
use super::trace;
use super::withhold_read_only_hint;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CatalogReadMode {
    Boundary,
    Current,
}

/// Inspect only. Capture owns the single list refresh per model boundary:
/// a notification during that refresh belongs to the next request.
#[instrument(name = "mcp.binding.catalog_revision_wait", skip_all)]
pub(crate) async fn catalog_revisions(
    connections: &McpConnectionSet,
    required_servers: &[McpServerKey],
    required_plugins: &HashSet<String>,
) -> Option<HashMap<McpServerKey, BindingCatalogRevision>> {
    let mut revisions = HashMap::new();
    let mut notifications = Vec::new();
    for (server_name, view) in &connections.servers {
        let startup_complete = view
            .connection
            .client
            .startup_complete
            .load(Ordering::Acquire);
        if !startup_complete
            || (view.startup_readiness == McpStartupReadiness::Catalog
                && view.connection.client.ready_client().is_none())
        {
            // Explicit requirements still wait for a live connection during capture.
            if !view.allows_cached_startup()
                || view.connection.client.cancel_token.is_cancelled()
                || required_servers
                    .iter()
                    .any(|required| required == server_name)
                || (connections.is_selected_plugin_server(server_name)
                    && connections
                        .plugin_id_for_server(server_name)
                        .is_some_and(|plugin_id| required_plugins.contains(plugin_id)))
            {
                return None;
            }
            let revision = view
                .connection
                .client
                .tool_catalog_cache_context
                .as_ref()?
                .current_revision_if(|tools| view.accepts_cached_tools(tools))?;
            revisions.insert(
                server_name.clone(),
                BindingCatalogRevision::Cached(revision),
            );
            continue;
        }
        let Some(client) = view.connection.client.ready_client() else {
            if !view.connection.client.is_codex_apps_mcp_server
                && connections
                    .required_servers
                    .binary_search(server_name)
                    .is_err()
                && matches!(view.connection.client.client.peek(), Some(Err(_)))
            {
                continue;
            }
            return None;
        };
        if client.client.is_closed().await {
            return None;
        }
        let notifications_for_client = client.client.tool_list_revision();
        let epoch = notifications_for_client.current();
        if !view.connection.client.is_codex_apps_mcp_server
            && !client
                .tool_catalog
                .notifications_current(&client.client.tool_list_revision())
                .await
        {
            return None;
        }
        if !view.connection.client.is_codex_apps_mcp_server {
            notifications.push((notifications_for_client, epoch));
        }
        let revision = client.tool_catalog.read(|catalog| catalog.revision).await;
        revisions.insert(
            server_name.clone(),
            BindingCatalogRevision::Ready(ClientToolCatalogRevision {
                catalog: Arc::clone(&client.tool_catalog),
                revision,
            }),
        );
    }
    notifications
        .into_iter()
        .all(|(changes, epoch)| epoch == changes.current())
        .then_some(revisions)
}

#[cfg(test)]
pub(crate) async fn capture_binding_with_mode(
    connections: &Arc<McpConnectionSet>,
    config: Arc<crate::McpConfig>,
    plugins_available: bool,
    required_servers: &[McpServerKey],
    required_plugins: &HashSet<String>,
    mode: CatalogReadMode,
) -> McpBinding {
    capture_for_model(
        connections,
        mode,
        None,
        config,
        plugins_available,
        required_servers,
        required_plugins,
    )
    .await
    .0
}

#[instrument(level = "trace", skip_all)]
pub(crate) async fn capture_for_model(
    connections: &Arc<McpConnectionSet>,
    mode: CatalogReadMode,
    model: Option<&str>,
    config: Arc<crate::McpConfig>,
    plugins_available: bool,
    required_servers: &[McpServerKey],
    required_plugins: &HashSet<String>,
) -> (McpBinding, bool) {
    let mut listed_tools = Vec::new();
    let mut clients = HashMap::new();
    let optional_mcp_startup_grace = config.optional_mcp_startup_grace;
    let exposure = config.mcp_server_catalog.exposure();
    let server_snapshots = join_all(connections.servers.iter().map(
        |(server_name, view)| async move {
            let cached_tools = match mode {
                CatalogReadMode::Current => None,
                CatalogReadMode::Boundary => {
                    connections
                        .wait_for_binding_startup(
                            server_name,
                            view,
                            required_servers,
                            required_plugins,
                            optional_mcp_startup_grace,
                        )
                        .await
                }
            };
            (server_name, view, cached_tools)
        },
    ))
    .instrument(tracing::info_span!("mcp.binding.startup_wait"))
    .await;
    let server_results = join_all(server_snapshots.into_iter().map(|(server_name, view, cached_tools)| async move {
        let startup_pending = !view
            .connection
            .client
            .startup_complete
            .load(Ordering::Acquire);
        // A transient Apps startup failure must not remove functions already discovered
        // by the model. Keep retrying even when the cached catalog supplies this step.
        if mode == CatalogReadMode::Boundary {
            view.connection.client.reconnect_failed_startup().await;
        }
        let accepts_cached_catalog = view.startup_readiness == McpStartupReadiness::Catalog
            || (view.connection.client.is_codex_apps_mcp_server
                && !view.connection.client.cancel_token.is_cancelled());
        let cached_tools = if startup_pending
            || (accepts_cached_catalog && view.connection.client.ready_client().is_none())
        {
            match mode {
                CatalogReadMode::Boundary => view.cached_startup_tools(cached_tools).await,
                CatalogReadMode::Current => {
                    // Attribution may inspect ordinary resident snapshots but may not
                    // wait for Apps persistence or publish any catalog changes.
                    view.connection.client.tool_catalog_cache_context.as_ref()
                        .and_then(|cache| cache.current_tools_or(/*fallback*/ None))
                        .filter(|tools| view.accepts_cached_tools(tools))
                }
            }
        } else {
            None
        };
        let (client, mut server_tools, _catalog_source) = if let Some(cached_tools) = cached_tools {
            (None, cached_tools, "cached")
        } else {
            // A server may opt out of caching after the first pass. Required catalog
            // readiness must then wait for discovery rather than silently omit its tools.
            if startup_pending
                && !view.connection.client.is_codex_apps_mcp_server
                && !(accepts_cached_catalog
                    && connections.required_servers.binary_search(server_name).is_ok())
            {
                if mode == CatalogReadMode::Boundary
                    && let Some(warning_emitted) = &view.connection.client.startup_warning_emitted
                    && !warning_emitted.swap(true, Ordering::Relaxed)
                {
                    tracing::warn!(
                        target: "codex_mcp_startup",
                        server_name = ?server_name.name(),
                        reason = "startup still pending; omitted from this turn",
                        "MCP server unavailable"
                    );
                }
                return None;
            }
            let client = match mode {
                CatalogReadMode::Boundary => view.connection.client().await.ok(),
                CatalogReadMode::Current => view.connection.client.ready_client(),
            };
            let Some(mut client) = client else {
                trace!(server_name = %server_name, "omitting MCP server without an exact ready client");
                return None;
            };
            client.tool_timeout = view.tool_timeout;
            if mode == CatalogReadMode::Boundary {
                let _ = view.refresh_regular_tool_catalog(server_name.name(), &client, NotificationRefresh::Boundary).await;
            }
            let snapshot = client.tool_catalog.read(Arc::new).await;
            let server_tools = snapshot.tools.to_vec();
            (
                Some((Arc::new(client), snapshot)),
                server_tools,
                "live",
            )
        };
        let mut cacheable = true;
        if let Some(model) = model
            && view.connection.client.is_codex_apps_mcp_server
            && let Err(error) = view.select_search_tools(model, &mut server_tools).await
        {
            tracing::warn!("keeping current Search tools after discovery failure: {error:#}");
            cacheable = false;
        }
        let server_tools = view.prepare_tools_for_model(server_tools, &connections.tool_plugin_context, exposure);
        let server_tools = server_tools
            .into_iter()
            .map(|mut tool| {
                if client.is_none() {
                    withhold_read_only_hint(&mut tool.tool);
                    tool.annotation_source = AnnotationSource::Withheld;
                }
                tool
            })
            .collect::<Vec<_>>();
        Some((
            server_name.clone(),
            client,
            server_tools,
            cacheable,
        ))
    }))
    .instrument(tracing::info_span!("mcp.binding.catalog_capture"))
    .await;
    let mut cacheable = true;
    for (server_name, client, server_tools, listing_complete) in
        server_results.into_iter().flatten()
    {
        cacheable &= listing_complete;
        if let Some((client, snapshot)) = client {
            clients.insert(server_name, (client, snapshot));
        }
        listed_tools.extend(server_tools);
    }
    let listed_tools = normalize_tools_for_model_with_prefix(
        listed_tools,
        connections.prefix_mcp_tool_names,
        &connections.non_prefixed_mcp_tool_servers,
        &connections.reserved_native_tool_namespaces,
        exposure,
    );
    let mut tools = Vec::with_capacity(listed_tools.len());
    let mut pending_calls = Vec::with_capacity(listed_tools.len());
    for tool_info in listed_tools {
        let model_visible = crate::tool_is_model_visible(&tool_info);
        if !clients.contains_key(tool_info.server_key()) {
            if model_visible {
                tools.push(tool_info);
            }
            continue;
        }
        if config
            .permission_profile_for_server(tool_info.server_key())
            .is_none()
        {
            trace!(
                server_name = %tool_info.server_key(),
                tool_name = %tool_info.tool.name,
                "omitting MCP tool without an exact ready client"
            );
            continue;
        }
        let pending_tool_info = if model_visible {
            let tool_index = tools.len();
            tools.push(tool_info);
            PendingCallToolInfo::BindingCatalog(tool_index)
        } else {
            PendingCallToolInfo::Owned(tool_info.into())
        };
        pending_calls.push(pending_tool_info);
    }
    let tools: Arc<[ToolInfo]> = tools.into();
    let mut calls = HashMap::<_, HashMap<_, _>>::with_capacity(clients.len());
    for pending_tool_info in pending_calls {
        let tool_info = match pending_tool_info {
            PendingCallToolInfo::BindingCatalog(tool_index) => {
                PreparedToolInfo::from_binding_catalog(Arc::clone(&tools), tool_index)
            }
            PendingCallToolInfo::Owned(tool_info) => tool_info,
        };
        let key = tool_info.get().server_key();
        if config.permission_source_for_server(key).is_some() {
            calls
                .entry(key.clone())
                .or_default()
                .insert(tool_info.get().tool.name.to_string(), tool_info);
        }
    }
    let catalog = Arc::new(McpBindingCatalog { tools, calls });
    (
        connections.bind_catalog(catalog, clients, config, plugins_available),
        cacheable,
    )
}
